use super::super::{
    parsed_line_store::resources::Resource,
    window_cache::{EditWindowPatch, MAX_WINDOWS, WINDOW_ROWS, WindowEntry, WindowQuality},
};
use crate::buffer::{
    LineSource, SourceLine, SourceSnapshot, StreamingBuffer, StructureIndex, TextBuffer,
};
use crate::markdown::{BlockKind, InlineSpan, MarkdownScanner, ParsedLine};
use crate::sync::{Mutex, VersionedNotifier};
use futures::StreamExt;
use std::{
    collections::VecDeque,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const READ_BYTES: usize = 64 * 1024;

pub(crate) type PreparedWindow = WindowEntry;

pub(crate) struct Publication {
    pub buffer: Option<TextBuffer>,
    pub revision: u64,
    pub structure_epoch: u64,
    pub windows: VecDeque<PreparedWindow>,
    pub is_dark_theme: bool,
    pub complete: bool,
    pub disk_hash: u64,
}

#[derive(Clone, Debug)]
struct CachedWindow {
    window: WindowEntry,
    revision: u64,
    structure_epoch: u64,
    is_dark_theme: bool,
    resources: Vec<Resource>,
}

#[derive(Clone, Debug)]
struct WorkTarget {
    source: SourceSnapshot,
    index: StructureIndex,
    revision: u64,
    structure_epoch: u64,
    from_disk: bool,
    complete: bool,
    is_dark_theme: bool,
    disk_hash: u64,
    immutable_before: usize,
}

#[derive(Debug)]
struct SessionState {
    latest: Option<io::Result<Publication>>,
    requested: Range<usize>,
    request_pending: bool,
    target: Option<WorkTarget>,
    windows: VecDeque<CachedWindow>,
    last_published_revision: Option<(u64, u64)>,
    is_dark_theme: bool,
}

/// Decoupled reader mailbox, viewport request target, and background window cache.
#[derive(Debug)]
pub(crate) struct DocumentSession {
    state: Mutex<SessionState>,
    work: VersionedNotifier,
    pub updates: VersionedNotifier,
    cancelled: AtomicBool,
}

impl std::fmt::Debug for Publication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Publication")
            .field("revision", &self.revision)
            .field("has_buffer", &self.buffer.is_some())
            .field("complete", &self.complete)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedSnapshot {
    pub revision: u64,
    pub structure_epoch: u64,
    pub session: Arc<DocumentSession>,
    pub windows: VecDeque<PreparedWindow>,
    pub optimistic: bool,
    pub is_dark_theme: bool,
}

fn clamp_request(requested: &Range<usize>, line_count: usize) -> Range<usize> {
    requested.start.min(line_count)..requested.end.min(line_count)
}

impl DocumentSession {
    pub fn new(is_dark_theme: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SessionState {
                latest: None,
                requested: 0..WINDOW_ROWS,
                request_pending: false,
                target: None,
                windows: VecDeque::new(),
                last_published_revision: None,
                is_dark_theme,
            }),
            work: VersionedNotifier::new(),
            updates: VersionedNotifier::new(),
            cancelled: AtomicBool::new(false),
        })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.work.notify();
        self.updates.close();
    }

    pub fn request(&self, range: Range<usize>) {
        let start = range.start / WINDOW_ROWS * WINDOW_ROWS;
        let end = range.end.div_ceil(WINDOW_ROWS) * WINDOW_ROWS;
        let mut state = self.state.lock();
        if state.requested != (start..end) || !state.request_pending {
            state.requested = start..end;
            state.request_pending = true;
            drop(state);
            self.work.notify();
        }
    }

    pub fn submit_target(
        &self,
        buffer: &TextBuffer,
        incremental: Option<(&EditWindowPatch, VecDeque<WindowEntry>)>,
        is_dark_theme: bool,
        force: bool,
    ) {
        let mut state = self.state.lock();
        let theme_changed = state.is_dark_theme != is_dark_theme
            || state
                .target
                .as_ref()
                .is_some_and(|target| target.is_dark_theme != is_dark_theme);
        state.is_dark_theme = is_dark_theme;
        if !force
            && !theme_changed
            && state.target.as_ref().is_some_and(|target| {
                !target.from_disk
                    && target.revision == buffer.revision()
                    && target.structure_epoch == buffer.structure_epoch()
            })
        {
            return;
        }
        let sequential = !force
            && !theme_changed
            && state.target.as_ref().is_some_and(|target| {
                target.revision.checked_add(1) == Some(buffer.revision())
                    && target.structure_epoch == buffer.structure_epoch()
            });
        let source = buffer.source_snapshot();
        let index = buffer.line_index().structure_snapshot();
        let doc_path = buffer.file_path_buf();
        if theme_changed {
            state.windows.clear();
        } else if sequential && let Some((patch, patched_windows)) = incremental {
            let mut windows: VecDeque<WindowEntry> = state
                .windows
                .drain(..)
                .map(|cached| cached.window)
                .collect();
            patch.shift_or_invalidate(&mut windows);
            let mut next_windows = VecDeque::with_capacity(MAX_WINDOWS);
            for window in windows {
                if !patched_windows.iter().any(|patched| {
                    window.range.start < patched.range.end && patched.range.start < window.range.end
                }) {
                    let resources = Resource::collect(
                        window.range.start,
                        &window.rows,
                        doc_path.as_deref(),
                        Some((&source, &index)),
                    );
                    next_windows.push_back(CachedWindow {
                        window,
                        revision: buffer.revision(),
                        structure_epoch: buffer.structure_epoch(),
                        is_dark_theme,
                        resources,
                    });
                }
            }
            for window in patched_windows {
                let resources = Resource::collect(
                    window.range.start,
                    &window.rows,
                    doc_path.as_deref(),
                    Some((&source, &index)),
                );
                next_windows.push_back(CachedWindow {
                    window,
                    revision: buffer.revision(),
                    structure_epoch: buffer.structure_epoch(),
                    is_dark_theme,
                    resources,
                });
            }
            while next_windows.len() > MAX_WINDOWS {
                next_windows.pop_front();
            }
            state.windows = next_windows;
        } else {
            state.windows.clear();
        }
        let disk_hash = state.target.as_ref().map_or(0, |t| t.disk_hash);
        state.target = Some(WorkTarget {
            source,
            index,
            revision: buffer.revision(),
            structure_epoch: buffer.structure_epoch(),
            from_disk: false,
            complete: true,
            is_dark_theme,
            disk_hash,
            immutable_before: 0,
        });
        drop(state);
        self.work.notify();
    }

    pub fn take(&self) -> Option<io::Result<Publication>> {
        self.state.lock().latest.take()
    }

    fn publish(&self, publication: io::Result<Publication>) {
        if !self.cancelled.load(Ordering::Acquire) {
            self.state.lock().latest = Some(publication);
            self.updates.notify();
        }
    }

    fn publish_stream(
        &self,
        buffer: TextBuffer,
        complete: bool,
        disk_hash: u64,
        previous_line_count: usize,
        content_changed: bool,
    ) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let source = buffer.source_snapshot();
        let paired_index = buffer.line_index().structure_snapshot();
        let reset_optimistic_cache = complete && paired_index.has_unclosed_blocks();
        let index = if complete {
            paired_index
        } else {
            paired_index.optimistic()
        };
        let revision = buffer.revision();
        let line_count = buffer.line_count();
        let mut state = self.state.lock();
        let immutable_before = if reset_optimistic_cache {
            state.windows.clear();
            0
        } else if !content_changed {
            line_count
        } else {
            let previous_tail = previous_line_count.saturating_sub(1);
            state
                .windows
                .retain(|cached| cached.window.range.end < previous_tail);
            previous_tail
        };
        let is_dark_theme = state.is_dark_theme;
        state.target = Some(WorkTarget {
            source: source.clone(),
            index: index.clone(),
            revision,
            structure_epoch: 0,
            from_disk: true,
            complete,
            is_dark_theme,
            disk_hash,
            immutable_before,
        });
        let range = clamp_request(&state.requested, line_count);
        let mut windows: VecDeque<PreparedWindow> = state
            .windows
            .iter()
            .map(|cached| cached.window.clone())
            .collect();
        if !windows
            .iter()
            .any(|window| window.range.start <= range.start && window.range.end >= range.end)
        {
            windows.push_back(source_window(&source, &index, range));
        }
        state.latest = Some(Ok(Publication {
            buffer: Some(buffer),
            revision,
            structure_epoch: 0,
            windows,
            is_dark_theme,
            complete,
            disk_hash,
        }));
        state.last_published_revision = Some((revision, 0));
        drop(state);
        self.updates.notify();
        self.work.notify();
    }

    fn prepare_pending(
        &self,
        path: Option<&Path>,
        (images, syntax, plugin_blocks): (bool, bool, bool),
    ) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let target = {
            let mut state = self.state.lock();
            let Some(target) = state.target.clone() else {
                return;
            };
            let fulfill_request = std::mem::take(&mut state.request_pending);
            let range = clamp_request(&state.requested, target.source.line_count());
            let already_covered = state.windows.iter_mut().any(|cached| {
                let covers = cached.window.range.start <= range.start
                    && cached.window.range.end >= range.end
                    && cached.window.quality == WindowQuality::Full
                    && cached.is_dark_theme == target.is_dark_theme
                    && ((cached.revision == target.revision
                        && cached.structure_epoch == target.structure_epoch)
                        || (target.from_disk
                            && (cached.window.range.end < target.immutable_before
                                || (cached.window.range.end == target.immutable_before
                                    && target.immutable_before == target.source.line_count()))));
                covers
                    && (!(images || syntax || plugin_blocks)
                        || !cached
                            .resources
                            .iter_mut()
                            .any(|res| res.changed(images, syntax, plugin_blocks)))
            });
            if already_covered {
                if fulfill_request
                    || (!target.from_disk
                        && state.last_published_revision
                            != Some((target.revision, target.structure_epoch)))
                {
                    let windows: VecDeque<PreparedWindow> = state
                        .windows
                        .iter()
                        .map(|cached| cached.window.clone())
                        .collect();
                    let (prev_buffer, prev_complete, prev_hash) = match state.latest.take() {
                        Some(Ok(prev)) => (prev.buffer, prev.complete, prev.disk_hash),
                        Some(Err(err)) => {
                            state.latest = Some(Err(err));
                            return;
                        }
                        None => (None, false, 0),
                    };
                    state.latest = Some(Ok(Publication {
                        buffer: prev_buffer,
                        revision: target.revision,
                        structure_epoch: target.structure_epoch,
                        windows,
                        is_dark_theme: target.is_dark_theme,
                        complete: target.complete || prev_complete,
                        disk_hash: target.disk_hash.max(prev_hash),
                    }));
                    state.last_published_revision = Some((target.revision, target.structure_epoch));
                    drop(state);
                    self.updates.notify();
                }
                return;
            }
            (target, range)
        };
        let (target, range) = target;
        let pre_syntax_version = crate::syntax::syntax_cache_version();
        let (scanned_range, rows, _) = MarkdownScanner::scan_snapshot_window_with_options(
            &target.source,
            &target.index,
            range,
            crate::markdown::ScanOptions::full(target.is_dark_theme),
        );
        prepare_resources(&rows, path);
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let mut resources = Resource::collect(
            scanned_range.start,
            &rows,
            path,
            Some((&target.source, &target.index)),
        );
        if crate::syntax::syntax_cache_version() != pre_syntax_version {
            for res in &mut resources {
                res.clear_raced_unhighlighted(scanned_range.start, &rows);
            }
        }
        let rows = Arc::new(rows);
        let mut state = self.state.lock();
        let Some(current) = state.target.clone() else {
            return;
        };
        let optimistic_invalidated = current.from_disk
            && current.complete
            && !target.complete
            && current.index.has_unclosed_blocks();
        let still_valid = current.is_dark_theme == target.is_dark_theme
            && !optimistic_invalidated
            && ((current.revision == target.revision
                && current.structure_epoch == target.structure_epoch)
                || (current.from_disk
                    && (scanned_range.end < current.immutable_before
                        || (scanned_range.end == current.immutable_before
                            && current.immutable_before == current.source.line_count()))));
        if !still_valid {
            return;
        }
        let covered_request = clamp_request(&state.requested, current.source.line_count());
        let satisfies_request = scanned_range.start <= covered_request.start
            && scanned_range.end >= covered_request.end;
        state
            .windows
            .retain(|cached| cached.window.range != scanned_range);
        state.windows.push_back(CachedWindow {
            window: WindowEntry {
                range: scanned_range,
                rows,
                quality: WindowQuality::Full,
            },
            revision: current.revision,
            structure_epoch: current.structure_epoch,
            is_dark_theme: target.is_dark_theme,
            resources,
        });
        if satisfies_request {
            state.request_pending = false;
        }
        while state.windows.len() > MAX_WINDOWS {
            state.windows.pop_front();
        }
        let windows: VecDeque<PreparedWindow> = state
            .windows
            .iter()
            .map(|cached| cached.window.clone())
            .collect();
        let (prev_buffer, prev_complete, prev_hash) = match state.latest.take() {
            Some(Ok(prev)) => (prev.buffer, prev.complete, prev.disk_hash),
            Some(Err(err)) => {
                state.latest = Some(Err(err));
                return;
            }
            None => (None, false, 0),
        };
        state.latest = Some(Ok(Publication {
            buffer: prev_buffer,
            revision: current.revision,
            structure_epoch: current.structure_epoch,
            windows,
            is_dark_theme: current.is_dark_theme,
            complete: current.complete || prev_complete,
            disk_hash: current.disk_hash.max(prev_hash),
        }));
        state.last_published_revision = Some((current.revision, current.structure_epoch));
        drop(state);
        self.updates.notify();
    }

    fn stream_reader(self: &Arc<Self>, mut reader: impl Read, path: &Path) -> io::Result<()> {
        let mut stream = StreamingBuffer::new(Some(path.to_path_buf()));
        let mut bytes = vec![0; READ_BYTES];
        let mut first = true;
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Ok(());
            }
            // The first read is deliberately small so a slow file can publish immediately.
            let capacity = if first { 4096 } else { READ_BYTES };
            let count = match reader.read(&mut bytes[..capacity]) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            let complete = count == 0;
            let previous_line_count = stream.buffer.line_count();
            let content_changed = stream
                .push(&bytes[..count], complete)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if complete {
                stream.buffer.set_last_saved_mtime(
                    std::fs::metadata(path).ok().and_then(|m| m.modified().ok()),
                );
            }
            self.publish_stream(
                stream.buffer.clone(),
                complete,
                stream.disk_hash(),
                previous_line_count,
                content_changed,
            );
            first = false;
            if complete {
                return Ok(());
            }
        }
    }

    pub fn run_reader(self: &Arc<Self>, path: PathBuf) {
        let result = if !crate::editor::is_whitelisted_extension(&path) {
            self.stream_reader(io::empty(), &path)
        } else {
            match std::fs::File::open(&path) {
                Ok(file) => self.stream_reader(file, &path),
                Err(error) => Err(error),
            }
        };
        if let Err(error) = result {
            self.publish(Err(error));
            self.cancel();
        }
    }

    fn wakeup_stream(
        &self,
        bind_global_notifiers_to_thread: bool,
    ) -> impl futures::Stream<Item = (bool, bool, bool)> + Unpin {
        let work_events = self.work.subscribe();
        let mut image_rx = crate::http::subscribe_image_updates();
        let mut syntax_rx = crate::syntax::subscribe_syntax_updates();
        let mut block_rx = crate::plugins::block_render::subscribe_block_render_updates();
        if bind_global_notifiers_to_thread {
            image_rx = image_rx.bind_to_current_thread();
            syntax_rx = syntax_rx.bind_to_current_thread();
            block_rx = block_rx.bind_to_current_thread();
        }
        let resources = futures::stream::select(
            futures::stream::select(
                image_rx.map(|_| (true, false, false)),
                syntax_rx.map(|_| (false, true, false)),
            ),
            block_rx.map(|_| (false, false, true)),
        );
        futures::stream::select(work_events.map(|_| (false, false, false)), resources)
    }

    pub async fn run_worker(
        self: Arc<Self>,
        path: Option<PathBuf>,
        bind_global_notifiers_to_thread: bool,
    ) {
        let mut wakeups = self.wakeup_stream(bind_global_notifiers_to_thread);
        let mut refresh = (false, false, false);
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                break;
            }
            self.prepare_pending(path.as_deref(), refresh);
            if self.cancelled.load(Ordering::Acquire) {
                break;
            }
            match wakeups.next().await {
                Some(next) => refresh = next,
                None => break,
            }
        }
        self.updates.close();
    }

    #[cfg(test)]
    async fn read_and_prepare(
        self: &Arc<Self>,
        reader: impl Read + Send + 'static,
        path: PathBuf,
    ) -> io::Result<()> {
        use futures::{FutureExt, channel::oneshot, select_biased};
        let mut wakeups = self.wakeup_stream(false);

        let (reader_tx, reader_rx) = oneshot::channel::<io::Result<()>>();
        let reader_session = self.clone();
        let reader_path = path.clone();
        let reader_thread = std::thread::spawn(move || {
            let result = reader_session.stream_reader(reader, &reader_path);
            let _ = reader_tx.send(result);
        });

        let mut reader_rx = reader_rx.fuse();
        let mut reader_handle = Some(reader_thread);
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                break;
            }
            let refresh = select_biased! {
                res = reader_rx => {
                    if let Some(handle) = reader_handle.take() {
                        let _ = handle.join();
                    }
                    match res {
                        Ok(Ok(())) | Err(_) => (false, false, false),
                        Ok(Err(error)) => return Err(error),
                    }
                }
                event = wakeups.next().fuse() => {
                    match event {
                        Some(refresh) => refresh,
                        None => break,
                    }
                }
            };
            if self.cancelled.load(Ordering::Acquire) {
                break;
            }
            self.prepare_pending(Some(path.as_path()), refresh);
        }
        if let Some(handle) = reader_handle.take() {
            let _ = handle.join();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[gpui::test]
    fn consecutive_publications_before_layout_use_the_latest_snapshot(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let (editor, cx) = cx.add_window_view(|_, cx| {
            crate::editor::Editor::new_loading("publication-order.md".into(), cx)
        });
        editor.update(cx, |editor, cx| {
            let session = DocumentSession::new(false);
            let mut stream = StreamingBuffer::new(Some("publication-order.md".into()));
            for scenario in 0..3 {
                stream.push(b"# heading\nbody\n", false).unwrap();
                let source_snapshot = stream.buffer.source_snapshot();
                let index = source_snapshot.structure_index();
                let source = source_window(&source_snapshot, &index, 0..stream.buffer.line_count());
                editor.install_publication(
                    &session,
                    Ok(Publication {
                        buffer: Some(stream.buffer.clone()),
                        revision: stream.buffer.revision(),
                        structure_epoch: stream.buffer.structure_epoch(),
                        windows: VecDeque::from([source]),
                        is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                        complete: false,
                        disk_hash: stream.disk_hash(),
                    }),
                    cx,
                );
                if scenario == 2 {
                    editor.layout_snapshot();
                    editor.invalidate_layout_cache();
                }
                // No frame has caught up with the new buffer (or its layout was reset).
                let stale = editor.layout_cache.borrow().clone();
                let stale_len = stale.metrics.len();
                let (range, rows) =
                    MarkdownScanner::scan_window(&stream.buffer, 0..stream.buffer.line_count());
                editor.install_publication(
                    &session,
                    Ok(Publication {
                        buffer: Some(stream.buffer.clone()),
                        revision: stream.buffer.revision(),
                        structure_epoch: stream.buffer.structure_epoch(),
                        windows: VecDeque::from([PreparedWindow {
                            range,
                            rows: Arc::new(rows),
                            quality: WindowQuality::Full,
                        }]),
                        is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                        complete: false,
                        disk_hash: stream.disk_hash(),
                    }),
                    cx,
                );
                assert_eq!(stale.metrics.len(), stale_len);
                let layout = editor.layout_snapshot();
                assert_eq!(layout.metrics.len(), stream.buffer.line_count());
                assert_eq!(layout.buffer_revision, stream.buffer.revision());
                assert!(matches!(
                    layout.parsed_lines.row(0).unwrap().kind,
                    BlockKind::Heading { level: 1 }
                ));
            }
            session.cancel();
        });
    }

    #[gpui::test]
    fn partial_snapshot_is_visible_read_only_and_stale_completion_cannot_replace_edits(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let path = PathBuf::from("progressive.md");
        let session = DocumentSession::new(false);
        let mut stream = StreamingBuffer::new(Some(path.clone()));
        stream.push(b"```rust\n# code\n", false).unwrap();
        let source_snapshot = stream.buffer.source_snapshot();
        let index = source_snapshot.structure_index().optimistic();
        let window = source_window(&source_snapshot, &index, 0..stream.buffer.line_count());
        let (editor, cx) = cx.add_window_view(|_, cx| crate::editor::Editor::new_loading(path, cx));
        editor.update(cx, |editor, cx| {
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::from([window]),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: false,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            assert!(editor.is_loading());
            assert!(!editor.can_edit());
            assert!(editor.save_file_async(cx).is_err());
            assert_eq!(
                editor.layout_snapshot().parsed_lines.row(1).unwrap().kind,
                BlockKind::CodeBlockContent
            );
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::new(),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: true,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            assert!(editor.can_edit());
            editor.buffer.insert_text("edited");
            let content = editor.buffer.to_string_content();
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::new(),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: true,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            assert_eq!(editor.buffer.to_string_content(), content);
            assert!(session.cancelled.load(Ordering::Acquire));
        });
    }

    struct PausedReader {
        second_read: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
        reads: usize,
    }

    #[gpui::test]
    fn ui_renders_first_publication_while_next_read_is_blocked(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let session = DocumentSession::new(false);
        let (entered, entered_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(worker_session.read_and_prepare(
                PausedReader {
                    second_read: entered,
                    resume: resume_rx,
                    reads: 0,
                },
                "blocked.md".into(),
            ))
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let (editor, cx) =
            cx.add_window_view(|_, cx| crate::editor::Editor::new_loading("blocked.md".into(), cx));
        editor.update(cx, |editor, cx| {
            editor.install_publication(&session, session.take().unwrap(), cx)
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            assert!(editor.is_loading());
            assert!(!editor.can_edit());
            assert_eq!(
                editor
                    .layout_snapshot()
                    .parsed_lines
                    .row(1)
                    .unwrap()
                    .raw_text,
                "# code, not a heading"
            );
            assert_eq!(editor.layout_stats.get().lines_scanned, 0);
            editor.on_blur(cx);
        });
        session.cancel();
        resume.send(()).unwrap();
        worker.join().unwrap().unwrap();
    }

    impl Read for PausedReader {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            if self.reads == 1 {
                let text = b"```rust\n# code, not a heading\n";
                bytes[..text.len()].copy_from_slice(text);
                return Ok(text.len());
            }
            self.second_read.send(()).unwrap();
            self.resume.recv().unwrap();
            Ok(0)
        }
    }

    #[test]
    fn publishes_before_second_read_finishes_and_cancels_without_eof() {
        let session = DocumentSession::new(false);
        let (entered, entered_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(worker_session.read_and_prepare(
                PausedReader {
                    second_read: entered,
                    resume: resume_rx,
                    reads: 0,
                },
                PathBuf::from("stream.md"),
            ))
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let publication = session.take().unwrap().unwrap();
        assert!(!publication.complete);
        assert_eq!(publication.buffer.as_ref().unwrap().line_count(), 3);
        assert!(matches!(
            publication.windows[0].rows[1].kind,
            BlockKind::CodeBlockContent
        ));
        session.cancel();
        resume.send(()).unwrap();
        worker.join().unwrap().unwrap();
        assert!(session.take().is_none());
    }

    #[test]
    fn publication_mailbox_retains_only_latest_snapshot() {
        let session = DocumentSession::new(false);
        let mut stream = StreamingBuffer::new(None);
        for _ in 0..100 {
            stream.push(b"line\n", false).unwrap();
            session.publish(Ok(Publication {
                buffer: Some(stream.buffer.clone()),
                revision: stream.buffer.revision(),
                structure_epoch: stream.buffer.structure_epoch(),
                windows: VecDeque::new(),
                is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                complete: false,
                disk_hash: stream.disk_hash(),
            }));
        }
        assert_eq!(
            session
                .take()
                .unwrap()
                .unwrap()
                .buffer
                .as_ref()
                .unwrap()
                .line_count(),
            101
        );
        assert!(session.take().is_none());
    }

    #[test]
    fn completed_session_prepares_requested_windows_and_bounds_retention() {
        let session = DocumentSession::new(false);
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(worker_session.read_and_prepare(
                io::Cursor::new("paragraph\n".repeat(8192)),
                "windows.md".into(),
            ))
        });
        let wait = |range: Range<usize>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if let Some(publication) = session.take() {
                    let publication = publication.unwrap();
                    if publication.complete
                        && publication.windows.iter().any(|window| {
                            window.range.start <= range.start && window.range.end >= range.end
                        })
                    {
                        assert!(publication.windows.len() <= MAX_WINDOWS);
                        return;
                    }
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        wait(0..256);
        for start in (1024..8192).step_by(512) {
            session.request(start..start + 64);
            wait(start..start + 64);
        }
        assert!(session.take().is_none());
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn invalid_final_utf8_is_reported_after_partial_publication() {
        let session = DocumentSession::new(false);
        let bytes = b"hello\n\xf0\x9f";
        let error = futures::executor::block_on(
            session.read_and_prepare(io::Cursor::new(bytes), "invalid.md".into()),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            session
                .take()
                .unwrap()
                .unwrap()
                .buffer
                .as_ref()
                .unwrap()
                .line_text(SourceLine::new(0))
                .as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn streaming_append_past_cached_window_does_not_rescan_prefix() {
        struct ChunkedReader {
            first_done: mpsc::Sender<()>,
            resume: mpsc::Receiver<()>,
            step: usize,
        }
        impl Read for ChunkedReader {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                self.step += 1;
                let chunk = match self.step {
                    1 => {
                        let mut data = String::from("# Title\n");
                        data.push_str(&"paragraph\n".repeat(300));
                        data
                    }
                    2 => {
                        self.first_done.send(()).unwrap();
                        self.resume.recv().unwrap();
                        "paragraph\n".repeat(300)
                    }
                    _ => return Ok(0),
                };
                let len = chunk.len().min(bytes.len());
                bytes[..len].copy_from_slice(&chunk.as_bytes()[..len]);
                Ok(len)
            }
        }

        let session = DocumentSession::new(false);
        session.request(0..256);
        let (first_done, first_done_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(worker_session.read_and_prepare(
                ChunkedReader {
                    first_done,
                    resume: resume_rx,
                    step: 0,
                },
                "chunked.md".into(),
            ))
        });
        first_done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let initial_rows = loop {
            if let Some(Ok(pub_item)) = session.take()
                && let Some(win) = pub_item.windows.iter().find(|w| {
                    w.range == (0..256) && matches!(w.rows[0].kind, BlockKind::Heading { level: 1 })
                })
            {
                break win.rows.clone();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        resume.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let complete_rows = loop {
            if let Some(Ok(pub_item)) = session.take()
                && pub_item.complete
                && let Some(win) = pub_item.windows.iter().find(|w| w.range == (0..256))
            {
                break win.rows.clone();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert!(Arc::ptr_eq(&initial_rows, &complete_rows));
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn background_worker_remains_active_for_edits_after_loading() {
        let session = DocumentSession::new(false);
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(
                worker_session
                    .read_and_prepare(io::Cursor::new("# Title\nBody"), "live-edit.md".into()),
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut buffer = loop {
            if let Some(Ok(pub_item)) = session.take()
                && pub_item.complete
                && let Some(buffer) = pub_item.buffer
            {
                break buffer;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        buffer.record_single_line_edit(SourceLine::new(0), |line, _| *line = "# Edited".into());
        session.submit_target(&buffer, None, crate::theme::DEFAULT_THEME.is_dark(), false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let edited_pub = loop {
            if let Some(Ok(pub_item)) = session.take()
                && pub_item.revision == buffer.revision()
            {
                break pub_item;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert!(edited_pub.buffer.is_none());
        assert_eq!(edited_pub.windows[0].rows[0].raw_text, "# Edited");
        assert!(matches!(
            edited_pub.windows[0].rows[0].kind,
            BlockKind::Heading { level: 1 }
        ));
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[gpui::test]
    fn ui_streams_optimistic_code_and_math_before_closing_fences(cx: &mut gpui::TestAppContext) {
        struct UnclosedOptimisticReader {
            step_done: mpsc::Sender<usize>,
            resume: mpsc::Receiver<()>,
            step: usize,
        }
        impl Read for UnclosedOptimisticReader {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                self.step += 1;
                match self.step {
                    1 => {
                        let text = b"$$\nx^2 + y^2\nstill math\n";
                        bytes[..text.len()].copy_from_slice(text);
                        Ok(text.len())
                    }
                    2 => {
                        self.step_done.send(1).unwrap();
                        self.resume.recv().unwrap();
                        let text = b"$$\n```rust\nlet v = 1;\n";
                        bytes[..text.len()].copy_from_slice(text);
                        Ok(text.len())
                    }
                    _ => {
                        self.step_done.send(2).unwrap();
                        self.resume.recv().unwrap();
                        Ok(0)
                    }
                }
            }
        }

        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let session = DocumentSession::new(false);
        let (step_done, step_done_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(worker_session.read_and_prepare(
                UnclosedOptimisticReader {
                    step_done,
                    resume: resume_rx,
                    step: 0,
                },
                "optimistic.md".into(),
            ))
        });
        assert_eq!(
            step_done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            1
        );
        let (editor, cx) = cx.add_window_view(|_, cx| {
            crate::editor::Editor::new_loading("optimistic.md".into(), cx)
        });
        editor.update(cx, |editor, cx| {
            editor.install_publication(&session, session.take().unwrap(), cx)
        });
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.is_loading());
            let layout = editor.layout_snapshot();
            let row1 = layout.parsed_lines.row(1).unwrap();
            assert_eq!(row1.kind, BlockKind::MathBlockContent);
            assert!(editor.is_math_block_expanded(SourceLine::new(1), &row1, None));
            assert_eq!(layout.parsed_lines.row(2).unwrap().raw_text, "still math");
        });

        resume.send(()).unwrap();
        assert_eq!(
            step_done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            2
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(pub_item) = session.take() {
                let pub_item = pub_item.unwrap();
                editor.update(cx, |editor, cx| {
                    editor.install_publication(&session, Ok(pub_item), cx)
                });
                let ready = editor.read_with(cx, |editor, _| {
                    editor.buffer().line_count() >= 6
                        && editor
                            .layout_snapshot()
                            .parsed_lines
                            .row(5)
                            .is_some_and(|row| row.kind == BlockKind::CodeBlockContent)
                });
                if ready {
                    break;
                }
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        editor.read_with(cx, |editor, _| {
            assert!(editor.is_loading());
            let layout = editor.layout_snapshot();
            assert_eq!(
                layout.parsed_lines.row(1).unwrap().kind,
                BlockKind::MathBlockContent
            );
            assert_eq!(
                layout.parsed_lines.row(4).unwrap().kind,
                BlockKind::CodeBlock {
                    is_fence_start: true
                }
            );
            let row5 = layout.parsed_lines.row(5).unwrap();
            assert_eq!(row5.kind, BlockKind::CodeBlockContent);
            assert_eq!(row5.raw_text, "let v = 1;");
        });

        resume.send(()).unwrap();
        let eof_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(pub_item) = session.take() {
                let pub_item = pub_item.unwrap();
                editor.update(cx, |editor, cx| {
                    editor.install_publication(&session, Ok(pub_item), cx)
                });
            }
            if !editor.read_with(cx, |editor, _| editor.is_loading()) {
                break;
            }
            assert!(std::time::Instant::now() < eof_deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        cx.run_until_parked();
        while let Some(pub_item) = session.take() {
            let pub_item = pub_item.unwrap();
            editor.update(cx, |editor, cx| {
                editor.install_publication(&session, Ok(pub_item), cx)
            });
        }
        editor.read_with(cx, |editor, _| {
            assert!(!editor.is_loading());
            let layout = editor.layout_snapshot();
            assert_eq!(
                layout.parsed_lines.row(1).unwrap().kind,
                BlockKind::MathBlockContent
            );
            assert_eq!(
                layout.parsed_lines.row(4).unwrap().kind,
                BlockKind::Paragraph
            );
            assert_eq!(
                layout.parsed_lines.row(5).unwrap().kind,
                BlockKind::Paragraph
            );
        });
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn incremental_edit_shifts_windows_and_adopts_donated_patch() {
        let mut doc = String::from("# Head\n\nBody\n\n");
        doc.push_str(&"paragraph\n".repeat(1600));
        let session = DocumentSession::new(false);
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(
                worker_session.read_and_prepare(io::Cursor::new(doc), "shift.md".into()),
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut buffer = loop {
            if let Some(Ok(pub_item)) = session.take()
                && pub_item.complete
                && let Some(buffer) = pub_item.buffer
            {
                break buffer;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        session.request(1024..1100);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let shifted_before = loop {
            if let Some(Ok(pub_item)) = session.take()
                && let Some(win) = pub_item.windows.iter().find(|w| w.range == (1024..1280))
            {
                break win.rows.clone();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };

        buffer.set_cursor(crate::buffer::Position::new(SourceLine::new(2), 0));
        buffer.insert_text("Added\n");
        let delta = buffer.last_edit_delta().unwrap();
        let patch = EditWindowPatch {
            delta,
            structural: false,
            local_new_range: 1..5,
            is_code_interior: false,
            code_close: None,
        };
        session.submit_target(
            &buffer,
            Some((&patch, VecDeque::new())),
            crate::theme::DEFAULT_THEME.is_dark(),
            false,
        );
        session.request(1025..1101);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let edited_pub = loop {
            if let Some(Ok(pub_item)) = session.take()
                && pub_item.revision == buffer.revision()
            {
                break pub_item;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        let shifted_after = edited_pub
            .windows
            .iter()
            .find(|w| w.range == (1025..1281))
            .expect("shifted window retained");
        assert!(Arc::ptr_eq(&shifted_before, &shifted_after.rows));
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[gpui::test]
    fn loading_completion_after_source_stub_frame_adopts_full_prepared_snapshot(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let (editor, cx) =
            cx.add_window_view(|_, cx| crate::editor::Editor::new_loading("stuck.md".into(), cx));
        editor.update(cx, |editor, cx| {
            let session = DocumentSession::new(false);
            let mut stream = StreamingBuffer::new(Some("stuck.md".into()));
            stream.push(b"# Title\nbody\n", false).unwrap();
            let source_snapshot = stream.buffer.source_snapshot();
            let index = source_snapshot.structure_index();
            let stub = source_window(&source_snapshot, &index, 0..stream.buffer.line_count());
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::from([stub]),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: false,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            // Frame 1 touches layout_snapshot() while still loading with a SourceStub window.
            let frame1 = editor.layout_snapshot();
            assert_eq!(
                frame1.parsed_lines.row(0).unwrap().kind,
                BlockKind::Paragraph
            );

            // EOF finishes with a trailing byte bump (rev k -> k+1) and a Full prepared window.
            stream.push(b"!", true).unwrap();
            let (range, rows) =
                MarkdownScanner::scan_window(&stream.buffer, 0..stream.buffer.line_count());
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::from([PreparedWindow {
                        range,
                        rows: Arc::new(rows),
                        quality: WindowQuality::Full,
                    }]),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: true,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            let frame2 = editor.layout_snapshot();
            assert_eq!(
                frame2.parsed_lines.row(0).unwrap().kind,
                BlockKind::Heading { level: 1 }
            );
            session.cancel();
        });
    }

    #[test]
    fn eof_preserves_full_window_without_reverting_to_source_stub() {
        struct PausedEofReader {
            first_done: mpsc::Sender<()>,
            resume: mpsc::Receiver<()>,
            step: usize,
        }
        impl Read for PausedEofReader {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                self.step += 1;
                if self.step == 1 {
                    let text = b"# Title\nbody\n";
                    bytes[..text.len()].copy_from_slice(text);
                    Ok(text.len())
                } else {
                    self.first_done.send(()).unwrap();
                    self.resume.recv().unwrap();
                    Ok(0)
                }
            }
        }

        let session = DocumentSession::new(false);
        let (first_done, first_done_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(worker_session.read_and_prepare(
                PausedEofReader {
                    first_done,
                    resume: resume_rx,
                    step: 0,
                },
                "small-eof.md".into(),
            ))
        });
        first_done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let initial_full = loop {
            if let Some(Ok(pub_item)) = session.take()
                && let Some(win) = pub_item.windows.iter().find(|w| {
                    w.quality == WindowQuality::Full
                        && w.range == (0..3)
                        && matches!(w.rows[0].kind, BlockKind::Heading { level: 1 })
                })
            {
                break win.rows.clone();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        resume.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(Ok(pub_item)) = session.take() {
                assert!(
                    pub_item
                        .windows
                        .iter()
                        .all(|w| w.quality != WindowQuality::SourceStub),
                    "EOF must not revert an already-parsed Full window to SourceStub"
                );
                if pub_item.complete {
                    let win = pub_item
                        .windows
                        .iter()
                        .find(|w| w.range == (0..3))
                        .expect("full window preserved across EOF");
                    assert_eq!(win.quality, WindowQuality::Full);
                    assert!(Arc::ptr_eq(&win.rows, &initial_full));
                    break;
                }
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn request_republishes_already_covered_full_window() {
        let session = DocumentSession::new(false);
        let worker_session = session.clone();
        let worker = std::thread::spawn(move || {
            futures::executor::block_on(
                worker_session
                    .read_and_prepare(io::Cursor::new("# Title\nbody\n"), "repub.md".into()),
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(Ok(pub_item)) = session.take()
                && pub_item.complete
                && pub_item
                    .windows
                    .iter()
                    .any(|w| w.quality == WindowQuality::Full && w.range == (0..3))
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        while session.take().is_some() {}
        session.request(0..64);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let republished = loop {
            if let Some(Ok(pub_item)) = session.take() {
                break pub_item;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        let win = republished
            .windows
            .iter()
            .find(|w| w.range == (0..3))
            .expect("republished full window");
        assert_eq!(win.quality, WindowQuality::Full);
        assert_eq!(win.rows[0].kind, BlockKind::Heading { level: 1 });
        session.cancel();
        worker.join().unwrap().unwrap();
    }

    #[gpui::test]
    fn initial_viewport_waits_for_full_window_and_delays_loading_indicator(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let (editor, cx) =
            cx.add_window_view(|_, cx| crate::editor::Editor::new_loading("slow.md".into(), cx));
        editor.read_with(cx, |editor, _| {
            assert!(editor.is_waiting_for_initial_viewport());
            assert!(!editor.show_loading_indicator);
        });
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(160));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.is_waiting_for_initial_viewport());
            assert!(editor.show_loading_indicator);
        });

        let session = DocumentSession::new(false);
        let mut stream = StreamingBuffer::new(Some("slow.md".into()));
        stream.push(b"# Title\nbody\n", false).unwrap();
        let source_snapshot = stream.buffer.source_snapshot();
        let index = source_snapshot.structure_index();
        let stub = source_window(&source_snapshot, &index, 0..stream.buffer.line_count());
        editor.update(cx, |editor, cx| {
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::from([stub]),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: false,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            assert!(editor.is_waiting_for_initial_viewport());
            assert!(editor.show_loading_indicator);

            let (range, rows) =
                MarkdownScanner::scan_window(&stream.buffer, 0..stream.buffer.line_count());
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::from([PreparedWindow {
                        range,
                        rows: Arc::new(rows),
                        quality: WindowQuality::Full,
                    }]),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: true,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            assert!(!editor.is_waiting_for_initial_viewport());
            assert!(!editor.show_loading_indicator);
            session.cancel();
        });
    }

    #[gpui::test]
    fn streaming_append_preserves_measured_heights_and_scroll_position_without_jitter(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let config = crate::config::AppConfig::default();
            cx.set_global(crate::theme::ThemeManager::from_config(&config));
            cx.set_global(config);
        });
        let (editor, cx) = cx.add_window_view(|_, cx| {
            crate::editor::Editor::new_loading("huge-scroll.md".into(), cx)
        });
        editor.update(cx, |editor, cx| {
            use gpui::{Bounds, point, px, size};
            editor.viewport_bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
            let session = DocumentSession::new(false);
            let mut stream = StreamingBuffer::new(Some("huge-scroll.md".into()));
            let mut chunk1 = String::new();
            for i in 0..120 {
                if i % 10 == 0 {
                    chunk1.push_str(&format!("# Heading {i}\n"));
                } else {
                    chunk1.push_str("A moderately long paragraph line that adds real measured height in live preview mode.\n");
                }
            }
            stream.push(chunk1.as_bytes(), false).unwrap();
            let (range, rows) =
                MarkdownScanner::scan_window(&stream.buffer, 0..stream.buffer.line_count());
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::from([PreparedWindow {
                        range,
                        rows: Arc::new(rows),
                        quality: WindowQuality::Full,
                    }]),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: false,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            editor.prepare_viewport_layout();
            let scroll_target = editor.layout_snapshot().metrics.top(45).unwrap();
            let max_scroll = editor.get_max_scroll_top();
            editor.scroll.set_direct(scroll_target, max_scroll);
            editor.prepare_viewport_layout();

            let first_line = editor.first_visible_source_line().unwrap();
            assert!(first_line.index() >= 40);
            let bounds_y = editor
                .line_screen_bounds(first_line, editor.viewport_bounds)
                .origin
                .y;
            let scroll_top = editor.scroll.current_scroll_top;
            let full_rebuilds = editor.layout_stats.get().full_rebuilds;

            // Stream multiple appended chunks, including skipped/coalesced revisions.
            for batch in 0..3 {
                let mut text = String::new();
                for j in 0..1000 {
                    if batch == 1 && j == 380 {
                        text.push_str("# Streamed Heading\n");
                    } else {
                        text.push_str("streamed paragraph content line\n");
                    }
                }
                if batch == 1 {
                    // Simulate coalesced revision jump before UI installs the publication.
                    stream.push(&text.as_bytes()[..text.len() / 2], false).unwrap();
                    stream.push(&text.as_bytes()[text.len() / 2..], false).unwrap();
                } else {
                    stream.push(text.as_bytes(), false).unwrap();
                }
                let source_snapshot = stream.buffer.source_snapshot();
                let index = source_snapshot.structure_index().optimistic();
                let tail_stub = source_window(
                    &source_snapshot,
                    &index,
                    0..WINDOW_ROWS.min(stream.buffer.line_count()),
                );
                editor.install_publication(
                    &session,
                    Ok(Publication {
                        buffer: Some(stream.buffer.clone()),
                        revision: stream.buffer.revision(),
                        structure_epoch: stream.buffer.structure_epoch(),
                        windows: VecDeque::from([tail_stub]),
                        is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                        complete: false,
                        disk_hash: stream.disk_hash(),
                    }),
                    cx,
                );
                editor.prepare_viewport_layout();
                assert_eq!(editor.first_visible_source_line(), Some(first_line));
                assert_eq!(
                    editor
                        .line_screen_bounds(first_line, editor.viewport_bounds)
                        .origin
                        .y,
                    bounds_y
                );
                assert_eq!(editor.scroll.current_scroll_top, scroll_top);
                assert_eq!(editor.layout_stats.get().full_rebuilds, full_rebuilds);
            }

            // Uncached region accessed while still streaming parses via UiDeferred, not SourceStub.
            let uncached_heading = editor.layout_snapshot().parsed_lines.row(1500).unwrap();
            assert_eq!(uncached_heading.raw_text, "# Streamed Heading");
            assert_eq!(uncached_heading.kind, BlockKind::Heading { level: 1 });

            // Final EOF preserves measured heights, scroll position, and full_rebuilds.
            stream.push(b"tail end\n", true).unwrap();
            editor.install_publication(
                &session,
                Ok(Publication {
                    buffer: Some(stream.buffer.clone()),
                    revision: stream.buffer.revision(),
                    structure_epoch: stream.buffer.structure_epoch(),
                    windows: VecDeque::new(),
                    is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
                    complete: true,
                    disk_hash: stream.disk_hash(),
                }),
                cx,
            );
            editor.prepare_viewport_layout();
            assert_eq!(editor.first_visible_source_line(), Some(first_line));
            assert_eq!(
                editor
                    .line_screen_bounds(first_line, editor.viewport_bounds)
                    .origin
                    .y,
                bounds_y
            );
            assert_eq!(editor.scroll.current_scroll_top, scroll_top);
            assert_eq!(editor.layout_stats.get().full_rebuilds, full_rebuilds);
            session.cancel();
        });
    }
}

pub(crate) fn source_window(
    source: &crate::buffer::SourceSnapshot,
    index: &StructureIndex,
    range: Range<usize>,
) -> PreparedWindow {
    let rows = range
        .clone()
        .map(|line| {
            let raw_text = source.source_line(SourceLine::new(line)).into_owned();
            let kind = match index.fence_range(SourceLine::new(line)) {
                Some((start, _)) if line == start.index() => BlockKind::CodeBlock {
                    is_fence_start: true,
                },
                Some((_, Some(end))) if line == end.index() => BlockKind::CodeBlock {
                    is_fence_start: false,
                },
                Some(_) => BlockKind::CodeBlockContent,
                None => match index.math_range(SourceLine::new(line)) {
                    Some((start, _)) if line == start.index() => {
                        BlockKind::MathBlock { is_start: true }
                    }
                    Some((_, Some(end))) if line == end.index() => {
                        BlockKind::MathBlock { is_start: false }
                    }
                    Some(_) => BlockKind::MathBlockContent,
                    None => BlockKind::Paragraph,
                },
            };
            let spans = vec![InlineSpan::plain(
                raw_text.clone(),
                (0, raw_text.chars().count()),
            )];
            ParsedLine {
                raw_text,
                kind,
                spans,
                quote: None,
            }
        })
        .collect();
    PreparedWindow {
        range,
        rows: Arc::new(rows),
        quality: WindowQuality::SourceStub,
    }
}

fn prepare_resources(rows: &[ParsedLine], path: Option<&std::path::Path>) {
    for row in rows {
        for url in row.collect_image_urls() {
            crate::http::get_image_size(url, path);
        }
    }
}

pub(crate) struct CancelSession(pub Arc<DocumentSession>);
impl Drop for CancelSession {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
