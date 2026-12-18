use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use gpui::prelude::*;
use gpui::*;

use crate::buffer::{LineSource, SourceLine, SourceSnapshot, StructureIndex};
use crate::i18n::{ActiveLocale, TextKey};
use crate::markdown::{OutlineItem, collect_outline_from_source, parse_heading_line};
use crate::theme::ThemeManager;
use crate::ui::dock_panel;
use crate::ui::tokens::FontSize;

const LOADING_INDICATOR_DELAY: Duration = Duration::from_millis(150);
const MAX_CACHED_VISIBLE_ROWS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutlinePanelEvent {
    Select(SourceLine),
}

impl EventEmitter<OutlinePanelEvent> for OutlinePanel {}

struct VirtualOutline {
    source: SourceSnapshot,
    index: StructureIndex,
    heading_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedHeadingRow {
    level: u8,
    title: String,
    source_line: SourceLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadingIndicatorState {
    Idle,
    Pending,
    Visible,
}

pub struct OutlinePanel {
    focus_handle: FocusHandle,
    document: Option<VirtualOutline>,
    row_cache: RefCell<HashMap<usize, CachedHeadingRow>>,
    loading_state: LoadingIndicatorState,
    loading_delay_task: Option<Task<()>>,
    active_line: Option<SourceLine>,
    scroll_handle: UniformListScrollHandle,
    outline_scroll: crate::ui::SmoothScrollController,
}

impl Focusable for OutlinePanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl OutlinePanel {
    pub const ROW_HEIGHT: Pixels = dock_panel::ROW_HEIGHT;

    pub fn new(focus_handle: FocusHandle) -> Self {
        Self {
            focus_handle,
            document: None,
            row_cache: RefCell::new(HashMap::new()),
            loading_state: LoadingIndicatorState::Idle,
            loading_delay_task: None,
            active_line: None,
            scroll_handle: UniformListScrollHandle::default(),
            outline_scroll: crate::ui::SmoothScrollController::vertical(),
        }
    }

    #[inline]
    fn scroll_access(&mut self) -> (&mut crate::ui::SmoothScrollController, ScrollHandle) {
        let handle = self.scroll_handle.0.borrow().base_handle.clone();
        (&mut self.outline_scroll, handle)
    }

    pub fn heading_count(&self) -> usize {
        self.document.as_ref().map_or(0, |doc| doc.heading_count)
    }

    pub fn entries(&self) -> Vec<OutlineItem> {
        self.document
            .as_ref()
            .map(|doc| collect_outline_from_source(&doc.source))
            .unwrap_or_default()
    }

    pub fn active_line(&self) -> Option<SourceLine> {
        self.active_line
    }

    pub fn scroll_offset_y(&self) -> Pixels {
        let base_handle = self.scroll_handle.0.borrow().base_handle.clone();
        -base_handle.offset().y
    }

    pub fn scroll_viewport_height(&self) -> Pixels {
        self.scroll_handle
            .0
            .borrow()
            .base_handle
            .bounds()
            .size
            .height
    }

    pub fn row_y_range(&self, ordinal: usize) -> (Pixels, Pixels) {
        let top = Self::ROW_HEIGHT * (ordinal as f32);
        (top, top + Self::ROW_HEIGHT)
    }

    pub fn is_scroll_animating(&self) -> bool {
        self.outline_scroll.physics.is_animating()
    }

    pub fn scroll_anim_duration(&self) -> Duration {
        self.outline_scroll.physics.anim_duration
    }

    pub fn step_scroll_animation(&mut self, elapsed: Duration) -> bool {
        let base_handle = self.scroll_handle.0.borrow().base_handle.clone();
        self.outline_scroll.step_with_elapsed(&base_handle, elapsed)
    }

    pub fn is_loading(&self) -> bool {
        self.loading_state == LoadingIndicatorState::Visible
    }

    fn clear_loading(&mut self) {
        self.loading_state = LoadingIndicatorState::Idle;
        self.loading_delay_task = None;
    }

    fn begin_deferred_loading(&mut self, cx: &mut Context<Self>) {
        if self.loading_state != LoadingIndicatorState::Idle {
            return;
        }
        self.loading_state = LoadingIndicatorState::Pending;
        self.loading_delay_task = Some(cx.spawn(async move |panel, cx| {
            cx.background_executor()
                .timer(LOADING_INDICATOR_DELAY)
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if panel.loading_state == LoadingIndicatorState::Pending {
                    panel.loading_state = LoadingIndicatorState::Visible;
                    panel.loading_delay_task = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn set_loading_pending(&mut self, cx: &mut Context<Self>) {
        if self.document.is_none()
            && self.loading_state != LoadingIndicatorState::Idle
            && self.active_line.is_none()
        {
            return;
        }
        self.document = None;
        self.row_cache.borrow_mut().clear();
        self.active_line = None;
        self.reset_scroll_position();
        self.begin_deferred_loading(cx);
        cx.notify();
    }

    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        if self.document.is_none()
            && self.loading_state == LoadingIndicatorState::Idle
            && self.active_line.is_none()
        {
            return;
        }
        self.document = None;
        self.row_cache.borrow_mut().clear();
        self.active_line = None;
        self.reset_scroll_position();
        self.clear_loading();
        cx.notify();
    }

    pub(crate) fn reset_scroll_position(&mut self) {
        self.outline_scroll.reset();
        self.scroll_handle
            .0
            .borrow()
            .base_handle
            .set_offset(Point::default());
    }

    fn ensure_ordinal_visible(&mut self, ordinal: usize, cx: &mut Context<Self>) {
        let base_handle = self.scroll_handle.0.borrow().base_handle.clone();
        let viewport_h = base_handle.bounds().size.height;
        let max_scroll = base_handle.max_offset().y;
        let content_h = dock_panel::ROW_HEIGHT * (self.heading_count() as f32);
        let expected_max_scroll = (content_h - viewport_h).max(px(0.0));
        if viewport_h <= px(0.0)
            || expected_max_scroll <= px(0.0)
            || (max_scroll - expected_max_scroll).abs() > px(1.0)
        {
            self.scroll_handle
                .scroll_to_item(ordinal, ScrollStrategy::Nearest);
            return;
        }
        let item_top = dock_panel::ROW_HEIGHT * (ordinal as f32);
        let item_bottom = item_top + dock_panel::ROW_HEIGHT;
        let current_target = if self.outline_scroll.physics.is_animating() {
            self.outline_scroll.physics.target_scroll_top
        } else {
            (-base_handle.offset().y).clamp(px(0.0), max_scroll)
        };
        let margin =
            dock_panel::ROW_HEIGHT.min((viewport_h - dock_panel::ROW_HEIGHT).max(px(0.0)) / 2.0);
        if item_top < current_target {
            let target = (item_top - margin).clamp(px(0.0), max_scroll);
            crate::ui::SmoothScrollController::scroll_to_offset(
                self,
                target,
                cx,
                Self::scroll_access,
            );
        } else if item_bottom > current_target + viewport_h {
            let target = (item_bottom + margin - viewport_h).clamp(px(0.0), max_scroll);
            crate::ui::SmoothScrollController::scroll_to_offset(
                self,
                target,
                cx,
                Self::scroll_access,
            );
        }
    }

    pub fn set_document(
        &mut self,
        lines: &[String],
        active_line: Option<SourceLine>,
        cx: &mut Context<Self>,
    ) {
        self.set_snapshot(lines.source_snapshot(), false, active_line, cx);
    }

    pub(crate) fn set_snapshot(
        &mut self,
        source: SourceSnapshot,
        is_document_loading: bool,
        active_line: Option<SourceLine>,
        cx: &mut Context<Self>,
    ) {
        let had_document = self.document.is_some();
        let prev_active = self.active_line;
        let index = source.structure_index();
        let heading_count = index.heading_count();
        let active_entry = active_line.and_then(|line| index.heading_entry_at_or_before(line));
        let active_heading = active_entry.map(|(_, line)| line);
        self.document = Some(VirtualOutline {
            source,
            index,
            heading_count,
        });
        self.row_cache.borrow_mut().clear();
        self.active_line = active_heading;
        if heading_count == 0 && is_document_loading {
            self.begin_deferred_loading(cx);
        } else {
            self.clear_loading();
        }
        if let Some((ordinal, _)) = active_entry
            && (!had_document || prev_active != active_heading)
        {
            self.ensure_ordinal_visible(ordinal, cx);
        }
        cx.notify();
    }

    pub fn set_active_line(&mut self, line: Option<SourceLine>, cx: &mut Context<Self>) {
        let active_entry = line.and_then(|line| {
            self.document
                .as_ref()?
                .index
                .heading_entry_at_or_before(line)
        });
        let active_heading = active_entry.map(|(_, line)| line);
        if self.active_line != active_heading {
            self.active_line = active_heading;
            if let Some((ordinal, _)) = active_entry {
                self.ensure_ordinal_visible(ordinal, cx);
            }
            cx.notify();
        }
    }

    fn rows_for_range(&self, range: std::ops::Range<usize>) -> Vec<(usize, CachedHeadingRow)> {
        let Some(doc) = self.document.as_ref() else {
            return Vec::new();
        };
        let start = range.start.min(doc.heading_count);
        let end = range.end.min(doc.heading_count);
        if start >= end {
            return Vec::new();
        }

        let needs_populate = {
            let cache = self.row_cache.borrow();
            (start..end).any(|ordinal| !cache.contains_key(&ordinal))
        };
        if needs_populate {
            let mut cache = self.row_cache.borrow_mut();
            if cache.len() + (end - start) > MAX_CACHED_VISIBLE_ROWS {
                cache.clear();
            }
            for (offset, (source_line, quote_prefix)) in doc
                .index
                .heading_entries_in_range(start..end)
                .into_iter()
                .enumerate()
            {
                let ordinal = start + offset;
                if cache.contains_key(&ordinal) {
                    continue;
                }
                let raw_line = doc.source.source_line(source_line);
                let (level, title) =
                    parse_heading_line(&raw_line, quote_prefix).unwrap_or_else(|| {
                        let fallback = raw_line
                            .get(quote_prefix..)
                            .unwrap_or(raw_line.as_ref())
                            .trim()
                            .to_string();
                        (1, fallback)
                    });
                cache.insert(
                    ordinal,
                    CachedHeadingRow {
                        level,
                        title,
                        source_line,
                    },
                );
            }
        }

        let cache = self.row_cache.borrow();
        (start..end)
            .filter_map(|ordinal| cache.get(&ordinal).cloned().map(|row| (ordinal, row)))
            .collect()
    }

    fn select(&mut self, line: SourceLine, cx: &mut Context<Self>) {
        cx.emit(OutlinePanelEvent::Select(line));
    }

    fn render_entries(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.entity().downgrade();
        crate::ui::SmoothScrollController::wrap(
            uniform_list(
                "outline_entries",
                self.heading_count(),
                move |range, _window, cx| {
                    let Some(panel) = panel.upgrade() else {
                        return Vec::new();
                    };
                    let theme = cx.global::<ThemeManager>().theme();
                    let this = panel.read(cx);
                    let active_line = this.active_line;
                    this.rows_for_range(range)
                        .into_iter()
                        .map(|(index, entry)| {
                            let selected =
                                active_line.is_some_and(|line| line == entry.source_line);
                            let indent = px(10.0 + (entry.level.saturating_sub(1) as f32 * 14.0));
                            let panel_click = panel.downgrade();
                            let label = if entry.title.is_empty() {
                                cx.t(TextKey::OutlineUntitledHeading).to_string()
                            } else {
                                entry.title
                            };
                            dock_panel::row(indent, theme)
                                .id(("outline_entry", index))
                                .on_click(move |_, window, cx| {
                                    if let Some(panel) = panel_click.upgrade() {
                                        panel.update(cx, |this, cx| {
                                            window.focus(&this.focus_handle, cx);
                                            this.select(entry.source_line, cx);
                                        });
                                    }
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(FontSize::SM)
                                        .text_color(if selected {
                                            theme.text_accent
                                        } else {
                                            theme.text_secondary
                                        })
                                        .flex_1()
                                        .child(label),
                                )
                                .into_any_element()
                        })
                        .collect()
                },
            )
            .track_scroll(&self.scroll_handle)
            .flex_1()
            .w_full(),
            cx,
            Self::scroll_access,
        )
    }
}

impl Render for OutlinePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::SmoothScrollController::continue_on_window(
            self,
            window,
            cx,
            Self::scroll_access,
        );
        let theme = cx.global::<ThemeManager>().theme().clone();
        let entries = if self.heading_count() > 0 {
            self.render_entries(cx).into_any_element()
        } else {
            match self.loading_state {
                LoadingIndicatorState::Visible => {
                    dock_panel::loading_state("outline_loading_metaball", &theme).into_any_element()
                }
                LoadingIndicatorState::Pending => div().w_full().h_full().into_any_element(),
                LoadingIndicatorState::Idle => {
                    dock_panel::empty_state(cx.t(TextKey::OutlineNoHeadings).to_string(), &theme)
                        .into_any_element()
                }
            }
        };

        div()
            .id("outline_panel")
            .key_context(crate::ui::key_context::WORKSPACE)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                }),
            )
            .size_full()
            .p(dock_panel::PANEL_PADDING)
            .bg(theme.bg_app)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(dock_panel::section_header(
                cx.t(TextKey::OutlineHeader).to_string(),
                &theme,
            ))
            .child(entries)
    }
}
