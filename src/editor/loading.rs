use super::{Editor, EditorEvent, ExternalChangeState, Position};
use crate::theme::ActiveTheme;
use gpui::Context;
use std::{io, path::PathBuf, sync::Arc};
mod session;
pub(crate) use session::{CancelSession, DocumentSession, PreparedSnapshot};
#[cfg(test)]
pub(crate) use session::{Publication, source_window};

const LOADING_INDICATOR_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

fn publication_ready_for_initial_viewport(
    windows: &std::collections::VecDeque<super::window_cache::WindowEntry>,
    target_line: usize,
    will_be_loading: bool,
    line_count: usize,
) -> bool {
    if line_count == 0 {
        return !will_be_loading;
    }
    let line = target_line.min(line_count - 1);
    if let Some(win) = windows.iter().find(|win| win.range.contains(&line)) {
        win.quality != super::window_cache::WindowQuality::SourceStub
    } else {
        !will_be_loading
    }
}

impl Editor {
    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    pub(crate) fn is_waiting_for_initial_viewport(&self) -> bool {
        self.load_error.is_none()
            && ((self.is_loading && self.buffer.is_empty())
                || (self.render_mode == super::RenderMode::LivePreview
                    && !self.initial_viewport_ready))
    }

    #[cfg(test)]
    pub(crate) fn prepared_snapshot_is_dark(&self) -> Option<bool> {
        self.prepared_document.as_ref().map(|s| s.is_dark_theme)
    }

    pub(crate) fn new_loading(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut editor = Self::new(cx);
        editor.begin_loading(path, cx);
        editor
    }

    pub(crate) fn begin_loading(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.display_map = super::DisplayMap::new();
        if let Some(session) = self.background_session.take() {
            session.cancel();
        }
        if let Some(snapshot) = self.prepared_document.take() {
            snapshot.session.cancel();
        }
        self.load_task = None;
        self.auto_save_task = None;
        self.file_watch_task = None;
        self.external_check_task = None;
        self.fingerprint_task = None;
        self.reset_find_search();
        self.external_change = ExternalChangeState::None;
        self.external_baseline_overridden = false;
        self.baseline_generation = self.baseline_generation.wrapping_add(1);
        self.buffer.set_file_path(Some(path));
        self.load_error = None;
        self.is_loading = true;
        self.initial_viewport_ready = false;
        self.show_loading_indicator = false;
        self.pending_open_position = None;
        self.loading_indicator_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(LOADING_INDICATOR_DELAY)
                .await;
            let _ = this.update(cx, |editor, cx| {
                if editor.is_waiting_for_initial_viewport() && !editor.show_loading_indicator {
                    editor.show_loading_indicator = true;
                    editor.loading_indicator_task = None;
                    cx.notify();
                }
            });
        }));
        self.invalidate_layout_cache();
    }

    pub(crate) fn open_at_position(&mut self, position: Position, cx: &mut Context<Self>) {
        if self.is_loading {
            self.pending_open_position = Some(position);
        } else {
            self.buffer.set_cursor(position);
            self.scroll_to_cursor();
            self.start_scroll_animation_if_needed(cx);
            self.reset_cursor_blink(cx);
        }
    }

    pub(crate) fn install_publication(
        &mut self,
        session: &Arc<DocumentSession>,
        result: io::Result<session::Publication>,
        cx: &mut Context<Self>,
    ) {
        let was_loading = self.is_loading;
        let prev_cursor = self.buffer.cursor_pos();
        let mut emit_streamed = false;
        let mut emit_finished = false;
        let mut emit_cursor_moved = false;
        let mut emit_error = false;
        match result {
            Ok(file) => {
                if !self.is_loading && file.buffer.is_some() {
                    if self.buffer.revision() != file.revision {
                        session.cancel();
                    }
                    return;
                }
                if !self.is_loading
                    && (file.revision != self.buffer.revision()
                        || file.structure_epoch != self.buffer.structure_epoch())
                {
                    return;
                }
                let target_line_count = if self.is_loading {
                    file.buffer
                        .as_ref()
                        .map_or_else(|| self.buffer.line_count(), |b| b.line_count())
                } else {
                    self.buffer.line_count()
                };
                if file
                    .windows
                    .iter()
                    .any(|win| win.range.end > target_line_count)
                {
                    return;
                }
                let has_disk_buffer = file.buffer.is_some();
                let finishing = self.is_loading && file.complete;
                let will_be_loading = self.is_loading && !finishing;
                if self.is_loading
                    && let Some(buffer) = file.buffer
                {
                    let cursor = self.buffer.cursor_pos();
                    self.buffer = buffer;
                    self.buffer.set_cursor(cursor);
                }
                let previous_windows = self
                    .prepared_document
                    .as_ref()
                    .filter(|prev| {
                        prev.revision == self.buffer.revision()
                            && prev.structure_epoch == self.buffer.structure_epoch()
                    })
                    .map(|prev| prev.windows.clone())
                    .unwrap_or_else(|| {
                        let cache = self.layout_cache.borrow();
                        if cache.buffer_revision == self.buffer.revision()
                            && cache.buffer_structure_epoch == self.buffer.structure_epoch()
                        {
                            cache.parsed_lines.snapshot_windows()
                        } else {
                            Default::default()
                        }
                    });
                let mut changed_ranges: Vec<_> = file
                    .windows
                    .iter()
                    .filter(|new_win| {
                        !previous_windows.iter().any(|old_win| {
                            old_win.range == new_win.range
                                && Arc::ptr_eq(&old_win.rows, &new_win.rows)
                        })
                    })
                    .map(|win| win.range.clone())
                    .collect();
                for old_win in &previous_windows {
                    if !file
                        .windows
                        .iter()
                        .any(|new_win| new_win.range == old_win.range)
                    {
                        changed_ranges.push(old_win.range.clone());
                    }
                }
                self.background_session = Some(session.clone());
                self.prepared_document = Some(Arc::new(PreparedSnapshot {
                    revision: self.buffer.revision(),
                    structure_epoch: self.buffer.structure_epoch(),
                    session: session.clone(),
                    windows: file.windows,
                    optimistic: will_be_loading,
                    is_dark_theme: file.is_dark_theme,
                }));
                if !will_be_loading && file.is_dark_theme != self.is_dark_theme {
                    session.submit_target(&self.buffer, None, self.is_dark_theme, true);
                }
                {
                    let mut cache = self.layout_cache.borrow_mut();
                    // Multiple publications can arrive before a frame catches layout up.
                    // Only invalidate geometry that belongs to this source snapshot.
                    if cache.buffer_revision == self.buffer.revision()
                        && cache.buffer_structure_epoch == self.buffer.structure_epoch()
                        && cache.lines_len == self.buffer.line_count()
                        && cache.metrics.len() == self.buffer.line_count()
                        && cache.parsed_lines.is_windowed()
                        && (will_be_loading || file.is_dark_theme == self.is_dark_theme)
                    {
                        let cache = Arc::make_mut(&mut cache);
                        cache.from_loading = will_be_loading;
                        cache.parsed_lines =
                            super::parsed_line_store::ParsedLineStore::windowed(&self.buffer)
                                .with_theme(self.is_dark_theme)
                                .with_prepared(self.prepared_document.clone());
                        let max_len = cache.metrics.len();
                        if finishing && self.buffer.line_index().structure().has_unclosed_blocks() {
                            cache.metrics.invalidate_measured(0..max_len);
                            self.shaped_rows.borrow_mut().clear();
                        } else {
                            let mut shaped_rows = self.shaped_rows.borrow_mut();
                            for range in &changed_ranges {
                                let start = range.start.min(max_len);
                                let end = range.end.min(max_len);
                                if start < end {
                                    cache.metrics.invalidate_measured(start..end);
                                    shaped_rows.invalidate_range(start..end);
                                }
                            }
                        }
                    }
                }
                if finishing {
                    self.is_loading = false;
                    self.external_disk_hash = Some(file.disk_hash);
                    self.external_change = ExternalChangeState::None;
                    self.external_baseline_overridden = false;
                    self.baseline_generation = self.baseline_generation.wrapping_add(1);
                    self.schedule_fingerprints(cx);
                    self.start_file_watcher(cx);
                    self.refresh_find_matches(cx);
                    self.sync_find_bar(cx);
                    self.last_cursor_action = std::time::Instant::now();
                    if let Some(position) = self.pending_open_position.take() {
                        self.open_at_position(position, cx);
                    }
                }
                if was_loading {
                    if has_disk_buffer {
                        emit_streamed = true;
                    }
                    if finishing {
                        emit_finished = true;
                        emit_cursor_moved = self.buffer.cursor_pos() != prev_cursor;
                    }
                }
                let target_line = if self.is_loading {
                    0
                } else {
                    self.buffer.cursor_pos().line.index()
                };
                let became_viewport_ready = !self.initial_viewport_ready
                    && self.prepared_document.as_ref().is_some_and(|snapshot| {
                        publication_ready_for_initial_viewport(
                            &snapshot.windows,
                            target_line,
                            self.is_loading,
                            self.buffer.line_count(),
                        )
                    });
                if became_viewport_ready {
                    self.initial_viewport_ready = true;
                    self.show_loading_indicator = false;
                    self.loading_indicator_task = None;
                }
                if !emit_streamed && !emit_finished {
                    if !changed_ranges.is_empty() || became_viewport_ready {
                        cx.notify();
                    }
                    return;
                }
            }
            Err(error) => {
                emit_error = true;
                crate::notifications::error(
                    "editor",
                    format!("Failed to load file {:?}: {error}", self.buffer.file_path()),
                );
                self.is_loading = false;
                self.initial_viewport_ready = true;
                self.show_loading_indicator = false;
                self.loading_indicator_task = None;
                let err_str = error.to_string();
                self.load_error = Some({
                    use crate::i18n::{ActiveLocale, TextKey};
                    cx.tf(TextKey::EditorLoadError, &[("error", &err_str)])
                });
                session.cancel();
            }
        }
        if emit_error {
            cx.emit(EditorEvent::TitleChanged);
            cx.emit(EditorEvent::DirtyChanged(self.is_dirty()));
            cx.emit(EditorEvent::ExternalChangeChanged(
                ExternalChangeState::None,
            ));
            cx.emit(EditorEvent::CursorMoved);
        } else {
            if emit_finished {
                cx.emit(EditorEvent::DirtyChanged(self.is_dirty()));
                cx.emit(EditorEvent::ExternalChangeChanged(
                    ExternalChangeState::None,
                ));
            }
            if emit_streamed || emit_finished {
                cx.emit(EditorEvent::DocumentStreamed);
            }
            if emit_cursor_moved {
                cx.emit(EditorEvent::CursorMoved);
            }
        }
        cx.notify();
    }

    pub(crate) fn on_session_closed(
        &mut self,
        session: &Arc<DocumentSession>,
        cx: &mut Context<Self>,
    ) {
        if !self
            .background_session
            .as_ref()
            .is_none_or(|active| Arc::ptr_eq(active, session))
        {
            return;
        }
        if !self.initial_viewport_ready {
            if let Some(snapshot) = &mut self.prepared_document
                && snapshot
                    .windows
                    .iter()
                    .any(|w| w.quality == super::window_cache::WindowQuality::SourceStub)
            {
                let mut next = (**snapshot).clone();
                next.windows
                    .retain(|w| w.quality != super::window_cache::WindowQuality::SourceStub);
                self.prepared_document = Some(Arc::new(next));
                self.invalidate_layout_cache();
            }
            self.initial_viewport_ready = true;
            self.show_loading_indicator = false;
            self.loading_indicator_task = None;
            cx.notify();
        }
    }
}

pub(crate) fn spawn_session(
    session: &Arc<DocumentSession>,
    path: PathBuf,
    executor: &gpui::BackgroundExecutor,
) -> (gpui::Task<()>, gpui::Task<()>, CancelSession) {
    let reader_session = session.clone();
    let reader_path = path.clone();
    let read_work = executor.spawn(async move { reader_session.run_reader(reader_path) });
    let worker_session = session.clone();
    let bind_to_thread = executor.is_test();
    let prepare_work =
        executor.spawn(async move { worker_session.run_worker(Some(path), bind_to_thread).await });
    (read_work, prepare_work, CancelSession(session.clone()))
}

fn listen_to_session(
    session: Arc<DocumentSession>,
    keep_running_work: impl Send + 'static,
    cx: &mut Context<Editor>,
) -> gpui::Task<()> {
    let mut updates = session.updates.subscribe();
    cx.spawn(async move |this, cx| {
        use futures::StreamExt;
        let _keep_alive = keep_running_work;
        let mut aborted = false;
        while updates.next().await.is_some() {
            let Some(result) = session.take() else {
                continue;
            };
            let keep_running = this
                .update(cx, |editor, cx| {
                    if !editor
                        .background_session
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &session))
                    {
                        return false;
                    }
                    editor.install_publication(&session, result, cx);
                    true
                })
                .unwrap_or(false);
            if !keep_running {
                aborted = true;
                break;
            }
        }
        if !aborted {
            let _ = this.update(cx, |editor, cx| {
                editor.on_session_closed(&session, cx);
            });
        }
    })
}

pub(crate) fn spawn_editor_load(
    path: PathBuf,
    cx: &mut Context<Editor>,
) -> (Arc<DocumentSession>, gpui::Task<()>) {
    let session = DocumentSession::new(cx.theme().is_dark());
    let session_work = spawn_session(&session, path, cx.background_executor());
    let task = listen_to_session(session.clone(), session_work, cx);
    (session, task)
}

pub(crate) fn spawn_editor_worker(
    doc_path: Option<PathBuf>,
    cx: &mut Context<Editor>,
) -> (Arc<DocumentSession>, gpui::Task<()>) {
    let session = DocumentSession::new(cx.theme().is_dark());
    let worker_session = session.clone();
    let bind_to_thread = cx.is_test();
    let prepare_work = cx
        .background_executor()
        .spawn(async move { worker_session.run_worker(doc_path, bind_to_thread).await });
    let task = listen_to_session(
        session.clone(),
        (prepare_work, CancelSession(session.clone())),
        cx,
    );
    (session, task)
}
