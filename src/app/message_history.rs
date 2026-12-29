//! Standalone read-only terminal-style window displaying bounded message history.
//!
//! Renders one monospace log line per message with click-and-drag text selection,
//! double/triple-click selection, `Ctrl+A` / `Cmd+A` select-all, and `Ctrl+C` / `Cmd+C`
//! copy to clipboard.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::*;

use crate::config::AppConfig;
use crate::i18n::{ActiveLocale, TextKey};
use crate::notifications::{
    self, MessageLevel, NotificationEntry, NotificationStore, single_line_preview,
};
use crate::theme::{DEFAULT_THEME, Theme, ThemeManager};
use crate::ui::{
    ControlHeight, FontSize, Icon, IconName, IconSize, LineHeight, OptionPill, Radius, Spacing,
    TextContextMenuAction, TextContextMenuConfig, TextContextMenuState, WindowTitleBar,
    render_text_context_menu,
};

const TERMINAL_LINE_HEIGHT_PX: f32 = 20.0;
const TERMINAL_PAD_X_PX: f32 = 12.0;
const TERMINAL_PAD_Y_PX: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LogPos {
    line: usize,
    offset: usize,
}

#[derive(Clone, Debug)]
struct TerminalLine {
    text: SharedString,
    runs: Vec<(usize, Hsla)>,
}

impl TerminalLine {
    fn from_entry(entry: &NotificationEntry, theme: &Theme) -> Self {
        let ts = format!("{} ", entry.local_hms.format_hms());
        let level_tag = match entry.level {
            MessageLevel::Info => "[INFO] ",
            MessageLevel::Warn => "[WARN] ",
            MessageLevel::Error => "[ERR]  ",
        };
        let source_tag = format!("[{}] ", entry.source);
        let body = single_line_preview(&entry.message);
        let repeat = if entry.repeat_count > 1 {
            format!(" (×{})", entry.repeat_count)
        } else {
            String::new()
        };

        let (_, level_color) = level_visuals(entry.level, theme);

        let mut text = String::with_capacity(
            ts.len() + level_tag.len() + source_tag.len() + body.len() + repeat.len(),
        );
        let mut runs = Vec::with_capacity(5);

        text.push_str(&ts);
        runs.push((ts.len(), theme.text_muted));

        text.push_str(level_tag);
        runs.push((level_tag.len(), level_color));

        text.push_str(&source_tag);
        runs.push((source_tag.len(), theme.text_secondary));

        text.push_str(&body);
        runs.push((body.len(), theme.text_primary));

        if !repeat.is_empty() {
            text.push_str(&repeat);
            runs.push((repeat.len(), level_color));
        }

        Self {
            text: text.into(),
            runs,
        }
    }
}

/// Independent child window showing recorded application logs like a read-only terminal.
pub struct MessageHistoryWindow {
    focus_handle: FocusHandle,
    store: &'static NotificationStore,
    filter: Option<MessageLevel>,
    scroll_handle: ScrollHandle,
    content_scroll: crate::ui::SmoothScrollController,
    selection: Option<(LogPos, LogPos)>,
    is_dragging: bool,
    last_lines: Vec<TerminalLine>,
    shaped_lines: Rc<RefCell<Vec<ShapedLine>>>,
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    context_menu: Option<TextContextMenuState>,
    _store_task: Task<()>,
    _activation_subscription: Option<Subscription>,
}

impl Focusable for MessageHistoryWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MessageHistoryWindow {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_store(notifications::global_store(), cx)
    }

    pub fn with_store(store: &'static NotificationStore, cx: &mut Context<Self>) -> Self {
        let mut rx = store.subscribe();
        if cx.is_test() {
            rx = rx.bind_to_current_thread();
        }
        let store_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                let updated = this
                    .update(cx, |this, cx| {
                        this.selection = None;
                        this.is_dragging = false;
                        this.context_menu = None;
                        cx.notify();
                    })
                    .is_ok();
                if !updated {
                    break;
                }
            }
        });

        Self {
            focus_handle: cx.focus_handle(),
            store,
            filter: None,
            scroll_handle: ScrollHandle::new(),
            content_scroll: crate::ui::SmoothScrollController::vertical(),
            selection: None,
            is_dragging: false,
            last_lines: Vec::new(),
            shaped_lines: Rc::new(RefCell::new(Vec::new())),
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            context_menu: None,
            _store_task: store_task,
            _activation_subscription: None,
        }
    }

    fn attach_window_observers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._activation_subscription.is_some() {
            return;
        }
        self._activation_subscription =
            Some(cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    crate::app::sync_native_menus_with_window_state(Default::default(), cx);
                }
            }));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    #[inline]
    fn scroll_access(&mut self) -> (&mut crate::ui::SmoothScrollController, ScrollHandle) {
        let handle = self.scroll_handle.clone();
        (&mut self.content_scroll, handle)
    }

    pub fn set_filter(&mut self, filter: Option<MessageLevel>, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            self.selection = None;
            self.is_dragging = false;
            self.context_menu = None;
            self.scroll_handle.set_offset(Point::default());
            self.content_scroll.reset();
            cx.notify();
        }
    }

    fn ordered_selection(&self) -> Option<(LogPos, LogPos)> {
        let (a, b) = self.selection?;
        if a == b {
            None
        } else if a <= b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let (start, end) = self.ordered_selection()?;
        if self.last_lines.is_empty() || start.line >= self.last_lines.len() {
            return None;
        }
        let end_line = end.line.min(self.last_lines.len() - 1);
        let mut out = String::new();
        for idx in start.line..=end_line {
            let line = self.last_lines[idx].text.as_ref();
            let lo = if idx == start.line {
                clamp_char_boundary(line, start.offset)
            } else {
                0
            };
            let hi = if idx == end_line {
                clamp_char_boundary(line, end.offset)
            } else {
                line.len()
            };
            if idx > start.line {
                out.push('\n');
            }
            if lo <= hi {
                out.push_str(&line[lo..hi]);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.last_lines.is_empty() {
            return;
        }
        let last_idx = self.last_lines.len() - 1;
        let last_len = self.last_lines[last_idx].text.len();
        self.selection = Some((
            LogPos { line: 0, offset: 0 },
            LogPos {
                line: last_idx,
                offset: last_len,
            },
        ));
        cx.notify();
    }

    fn copy_selection(&self, cx: &mut App) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.context_menu = Some(TextContextMenuState { position });
        cx.notify();
    }

    fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn execute_context_menu_action(
        &mut self,
        action: TextContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        window.focus(&self.focus_handle, cx);
        match action {
            TextContextMenuAction::Copy => self.copy_selection(cx),
            TextContextMenuAction::SelectAll => self.select_all(cx),
            TextContextMenuAction::Clear => self.store.clear(),
            TextContextMenuAction::Cut
            | TextContextMenuAction::Paste
            | TextContextMenuAction::OpenContainingFolderAsWorkspace => {}
        }
        cx.notify();
    }

    fn hit_test(&self, pos: Point<Pixels>) -> Option<LogPos> {
        if self.last_lines.is_empty() {
            return None;
        }
        let bounds = self.canvas_bounds.get();
        let rel_y = f32::from(pos.y - bounds.origin.y) - TERMINAL_PAD_Y_PX;
        let line_idx = if rel_y < 0.0 {
            0
        } else {
            ((rel_y / TERMINAL_LINE_HEIGHT_PX).floor() as usize).min(self.last_lines.len() - 1)
        };
        let rel_x = (pos.x - bounds.origin.x - px(TERMINAL_PAD_X_PX)).max(px(0.0));
        let shaped = self.shaped_lines.borrow();
        let offset = shaped
            .get(line_idx)
            .map(|line| line.closest_index_for_x(rel_x))
            .unwrap_or_else(|| self.last_lines[line_idx].text.len());
        Some(LogPos {
            line: line_idx,
            offset: clamp_char_boundary(self.last_lines[line_idx].text.as_ref(), offset),
        })
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        window.focus(&self.focus_handle, cx);
        let Some(pos) = self.hit_test(event.position) else {
            self.selection = None;
            self.is_dragging = false;
            cx.notify();
            return;
        };

        if event.click_count >= 3 {
            let len = self.last_lines[pos.line].text.len();
            self.selection = Some((
                LogPos {
                    line: pos.line,
                    offset: 0,
                },
                LogPos {
                    line: pos.line,
                    offset: len,
                },
            ));
            self.is_dragging = false;
        } else if event.click_count == 2 {
            let line = self.last_lines[pos.line].text.as_ref();
            let (lo, hi) = word_bounds_at(line, pos.offset);
            self.selection = Some((
                LogPos {
                    line: pos.line,
                    offset: lo,
                },
                LogPos {
                    line: pos.line,
                    offset: hi,
                },
            ));
            self.is_dragging = false;
        } else if event.modifiers.shift
            && let Some((anchor, _)) = self.selection
        {
            self.selection = Some((anchor, pos));
            self.is_dragging = true;
        } else {
            self.selection = Some((pos, pos));
            self.is_dragging = true;
        }
        cx.notify();
    }

    fn handle_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.is_dragging {
            return;
        }
        let Some(head) = self.hit_test(event.position) else {
            return;
        };
        if let Some((anchor, prev_head)) = self.selection
            && prev_head != head
        {
            self.selection = Some((anchor, head));
            cx.notify();
        }
    }

    fn handle_mouse_up(&mut self) {
        self.is_dragging = false;
    }

    fn render_titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx
            .try_global::<ThemeManager>()
            .map(|m| m.theme())
            .unwrap_or(&DEFAULT_THEME);
        let title = cx.t(TextKey::MessageHistoryTitle).to_string();

        WindowTitleBar::new().left(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(Spacing::SM)
                .px(Spacing::SM)
                .child(
                    Icon::new(IconName::Bell)
                        .size(IconSize::Small)
                        .color(theme.text_accent),
                )
                .child(
                    div()
                        .text_size(FontSize::BODY)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                ),
        )
    }

    fn render_toolbar(
        &self,
        has_any_entries: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_filter = self.filter;
        let filter_options = [
            (
                "history_filter_all",
                cx.t(TextKey::MessageHistoryFilterAll).to_string(),
                None,
            ),
            (
                "history_filter_info",
                cx.t(TextKey::SettingsToastLevelInfo).to_string(),
                Some(MessageLevel::Info),
            ),
            (
                "history_filter_warn",
                cx.t(TextKey::SettingsToastLevelWarn).to_string(),
                Some(MessageLevel::Warn),
            ),
            (
                "history_filter_error",
                cx.t(TextKey::SettingsToastLevelError).to_string(),
                Some(MessageLevel::Error),
            ),
        ];

        let clear_label = cx.t(TextKey::MessageHistoryClear).to_string();
        let store = self.store;

        div()
            .w_full()
            .flex_none()
            .px(Spacing::MD)
            .py(Spacing::SM)
            .border_b_1()
            .border_color(theme.border_subtle)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(Spacing::SM)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Spacing::XS)
                    .children(filter_options.into_iter().map(|(id, label, level)| {
                        OptionPill::new(id, label, active_filter == level).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.set_filter(level, cx);
                            },
                        ))
                    })),
            )
            .child(
                div()
                    .id("message_history_clear_btn")
                    .debug_selector(|| "message_history_clear_btn".to_string())
                    .h(ControlHeight::SM)
                    .px(Spacing::SM)
                    .rounded(Radius::SM)
                    .bg(if has_any_entries {
                        theme.btn_bg
                    } else {
                        theme.bg_surface
                    })
                    .when(has_any_entries, |s| {
                        s.hover(|h| h.bg(theme.btn_hover))
                            .active(|a| a.bg(theme.btn_active))
                            .cursor_pointer()
                    })
                    .text_size(FontSize::CAPTION)
                    .text_color(if has_any_entries {
                        theme.text_danger
                    } else {
                        theme.text_muted
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Spacing::XS)
                    .child(Icon::new(IconName::Trash).size(IconSize::XSmall).color(
                        if has_any_entries {
                            theme.text_danger
                        } else {
                            theme.text_muted
                        },
                    ))
                    .child(clear_label)
                    .on_click(move |_, _, _| {
                        if has_any_entries {
                            store.clear();
                        }
                    }),
            )
    }

    fn render_terminal_canvas(
        &self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lines = self.last_lines.clone();
        let selection = self.ordered_selection();
        let selection_color = theme.selection;
        let shaped_out = self.shaped_lines.clone();
        let bounds_out = self.canvas_bounds.clone();

        let font_size = FontSize::SM.to_pixels(window.rem_size());
        let mono_font = font(crate::platform::platform_monospace_font());

        let mut max_line_width = px(0.0);
        let mut shaped_vec = Vec::with_capacity(lines.len());
        for line in &lines {
            let runs: Vec<TextRun> = line
                .runs
                .iter()
                .map(|&(len, color)| TextRun {
                    len,
                    font: mono_font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                })
                .collect();
            let shaped = window
                .text_system()
                .shape_line(line.text.clone(), font_size, &runs, None);
            if shaped.width > max_line_width {
                max_line_width = shaped.width;
            }
            shaped_vec.push(shaped);
        }
        *shaped_out.borrow_mut() = shaped_vec.clone();

        let content_height =
            px((lines.len() as f32 * TERMINAL_LINE_HEIGHT_PX + TERMINAL_PAD_Y_PX * 2.0).max(160.0));
        let content_width = max_line_width + px(TERMINAL_PAD_X_PX * 2.0);

        div()
            .id("message_history_terminal_surface")
            .debug_selector(|| "message_history_terminal_surface".to_string())
            .min_w_full()
            .w(content_width)
            .h(content_height)
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.handle_mouse_down(event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.handle_mouse_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.handle_mouse_up();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.handle_mouse_up();
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| {
                        bounds_out.set(bounds);
                    },
                    move |bounds, _, window, cx| {
                        let line_h = px(TERMINAL_LINE_HEIGHT_PX);
                        let origin_x = bounds.origin.x + px(TERMINAL_PAD_X_PX);
                        let origin_y = bounds.origin.y + px(TERMINAL_PAD_Y_PX);

                        for (idx, shaped) in shaped_vec.iter().enumerate() {
                            let y = origin_y + px(idx as f32 * TERMINAL_LINE_HEIGHT_PX);

                            if let Some((start, end)) = selection
                                && idx >= start.line
                                && idx <= end.line
                            {
                                let sel_start_x = if idx == start.line {
                                    shaped.x_for_index(start.offset)
                                } else {
                                    px(0.0)
                                };
                                let sel_end_x = if idx == end.line {
                                    shaped.x_for_index(end.offset)
                                } else {
                                    shaped.width + px(6.0)
                                };
                                if sel_end_x > sel_start_x {
                                    let rect = Bounds::from_corners(
                                        point(origin_x + sel_start_x, y),
                                        point(origin_x + sel_end_x, y + line_h),
                                    );
                                    window.paint_quad(fill(rect, selection_color));
                                }
                            }

                            let _ = shaped.paint(
                                point(origin_x, y),
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    },
                )
                .size_full(),
            )
    }
}

pub(crate) fn level_visuals(level: MessageLevel, theme: &Theme) -> (IconName, Hsla) {
    match level {
        MessageLevel::Info => (IconName::Info, theme.text_accent),
        MessageLevel::Warn => (IconName::AlertTriangle, theme.text_warning),
        MessageLevel::Error => (IconName::AlertCircle, theme.text_danger),
    }
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut clamped = idx.min(s.len());
    while clamped > 0 && !s.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}

fn word_bounds_at(s: &str, offset: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let idx = clamp_char_boundary(s, offset).min(s.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';

    let pivot = if idx < s.len() {
        idx
    } else {
        s.char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    };
    let target_word = s[pivot..].chars().next().is_some_and(is_word);

    let mut lo = pivot;
    for (i, ch) in s[..pivot].char_indices().rev() {
        if is_word(ch) == target_word {
            lo = i;
        } else {
            break;
        }
    }

    let mut hi = pivot;
    for (i, ch) in s[pivot..].char_indices() {
        if is_word(ch) == target_word {
            hi = pivot + i + ch.len_utf8();
        } else {
            break;
        }
    }
    (lo, hi)
}

impl Render for MessageHistoryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.attach_window_observers(window, cx);
        crate::ui::SmoothScrollController::continue_on_window(
            self,
            window,
            cx,
            Self::scroll_access,
        );
        let theme = cx
            .try_global::<ThemeManager>()
            .map(|m| m.theme())
            .unwrap_or(&DEFAULT_THEME)
            .clone();
        if let Some(config) = cx.try_global::<AppConfig>() {
            window.set_rem_size(px(config.ui_font_size));
        }

        let all_entries = self.store.snapshot();
        let has_any_entries = !all_entries.is_empty();
        let filtered_entries: Vec<NotificationEntry> = match self.filter {
            Some(level) => all_entries
                .into_iter()
                .filter(|entry| entry.level == level)
                .collect(),
            None => all_entries,
        };
        self.last_lines = filtered_entries
            .iter()
            .map(|entry| TerminalLine::from_entry(entry, &theme))
            .collect();

        let empty_text = if !has_any_entries {
            cx.t(TextKey::MessageHistoryEmpty).to_string()
        } else {
            cx.t(TextKey::MessageHistoryEmptyFiltered).to_string()
        };

        let terminal_body = if self.last_lines.is_empty() {
            self.shaped_lines.borrow_mut().clear();
            div()
                .flex_1()
                .w_full()
                .min_h(px(160.0))
                .flex()
                .items_center()
                .justify_center()
                .font_family(crate::platform::platform_monospace_font())
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(empty_text)
                .into_any_element()
        } else {
            self.render_terminal_canvas(&theme, window, cx)
                .into_any_element()
        };

        let scroll_panel = crate::ui::SmoothScrollController::wrap(
            div()
                .id("message_history_scroll_list")
                .flex_1()
                .min_h_0()
                .w_full()
                .track_scroll(&self.scroll_handle)
                .overflow_scroll()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_context_menu(event.position, window, cx);
                    }),
                )
                .child(terminal_body),
            cx,
            Self::scroll_access,
        );

        let context_menu = self.context_menu;
        let context_menu_config = context_menu.map(|_| {
            TextContextMenuConfig::read_only(
                self.ordered_selection().is_some(),
                !self.last_lines.is_empty(),
                true,
                has_any_entries,
            )
        });
        let win_entity = cx.entity().clone();

        crate::app::actions::attach_window_chrome_actions(div())
            .id("message_history_window")
            .debug_selector(|| "message_history_window".to_string())
            .key_context(crate::ui::key_context::MESSAGE_HISTORY_WINDOW)
            .track_focus(&self.focus_handle)
            .on_action(
                cx.listener(|this, _: &crate::editor::actions::CopyAction, _, cx| {
                    this.copy_selection(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::editor::actions::SelectAll, _, cx| {
                    this.select_all(cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let mods = &event.keystroke.modifiers;
                let primary_mod = if cfg!(target_os = "macos") {
                    mods.platform
                } else {
                    mods.control
                };

                if key.eq_ignore_ascii_case("escape") {
                    if this.context_menu.is_some() {
                        cx.stop_propagation();
                        this.close_context_menu(cx);
                    } else {
                        window.remove_window();
                    }
                } else if primary_mod && !mods.alt && key.eq_ignore_ascii_case("c") {
                    this.copy_selection(cx);
                } else if primary_mod && !mods.alt && key.eq_ignore_ascii_case("a") {
                    this.select_all(cx);
                }
            }))
            .size_full()
            .bg(theme.bg_app)
            .text_size(FontSize::BODY)
            .line_height(LineHeight::BODY)
            .flex()
            .flex_col()
            .child(self.render_titlebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .mx(Spacing::SM)
                    .mb(Spacing::SM)
                    .bg(theme.bg_editor)
                    .rounded(Radius::CANVAS)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(self.render_toolbar(has_any_entries, &theme, cx))
                    .child(scroll_panel),
            )
            .when_some(
                context_menu.zip(context_menu_config),
                |this, (menu_state, config)| {
                    let vp = window.viewport_size();
                    let safe_bounds = Bounds {
                        origin: point(px(0.0), WindowTitleBar::HEIGHT),
                        size: size(vp.width, (vp.height - WindowTitleBar::HEIGHT).max(px(0.0))),
                    };
                    let action_entity = win_entity.clone();
                    let close_entity = win_entity.clone();
                    this.child(render_text_context_menu(
                        "message_history_context_menu",
                        menu_state,
                        config,
                        safe_bounds,
                        move |action, window, cx| {
                            action_entity.update(cx, |win, cx| {
                                win.execute_context_menu_action(action, window, cx);
                            });
                        },
                        move |_, cx| {
                            close_entity.update(cx, |win, cx| {
                                win.close_context_menu(cx);
                            });
                        },
                        cx,
                    ))
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[gpui::test]
    fn test_message_history_terminal_select_all_copy_filter_and_clear(cx: &mut TestAppContext) {
        let store: &'static NotificationStore =
            Box::leak(Box::new(NotificationStore::with_capacity(10)));
        store.push(MessageLevel::Info, "editor", "Saved notes.md");
        store.push(MessageLevel::Warn, "syntax", "Grammar fallback");
        store.push(MessageLevel::Error, "export", "PDF write failed");

        cx.update(|cx| {
            let cfg = AppConfig::default();
            cx.set_global(ThemeManager::from_config(&cfg));
            cx.set_global(cfg);
        });

        let (view, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            MessageHistoryWindow::with_store(store, cx)
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("message_history_window").is_some());
        assert!(
            cx.debug_bounds("message_history_terminal_surface")
                .is_some()
        );

        // Select all & copy via keyboard shortcut logic.
        view.update(cx, |win, cx| {
            win.select_all(cx);
            let selected = win.selected_text().expect("all lines selected");
            let lines: Vec<&str> = selected.lines().collect();
            assert_eq!(lines.len(), 3);
            assert!(lines[0].contains("[INFO]") && lines[0].contains("Saved notes.md"));
            assert!(lines[1].contains("[WARN]") && lines[1].contains("Grammar fallback"));
            assert!(lines[2].contains("[ERR]") && lines[2].contains("PDF write failed"));
            win.copy_selection(cx);
        });
        assert!(
            cx.read_from_clipboard()
                .and_then(|c| c.text())
                .is_some_and(|text| text.contains("PDF write failed"))
        );

        // Filter to Error only.
        view.update(cx, |win, cx| {
            win.set_filter(Some(MessageLevel::Error), cx);
        });
        cx.run_until_parked();
        view.update(cx, |win, cx| {
            win.select_all(cx);
            let selected = win.selected_text().expect("filtered error selected");
            assert_eq!(selected.lines().count(), 1);
            assert!(selected.contains("PDF write failed"));
        });

        // Clear removes all entries.
        let clear_pos = cx
            .debug_bounds("message_history_clear_btn")
            .expect("clear button bounds")
            .center();
        cx.simulate_click(clear_pos, Modifiers::default());
        cx.run_until_parked();
        assert!(store.snapshot().is_empty());
    }

    #[gpui::test]
    fn test_message_history_context_menu_select_copy_escape_and_clear(cx: &mut TestAppContext) {
        let store: &'static NotificationStore =
            Box::leak(Box::new(NotificationStore::with_capacity(10)));
        store.push(MessageLevel::Info, "editor", "Saved notes.md");
        store.push(MessageLevel::Error, "export", "PDF write failed");

        cx.update(|cx| {
            let cfg = AppConfig::default();
            cx.set_global(ThemeManager::from_config(&cfg));
            cx.set_global(cfg);
        });

        let (view, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            MessageHistoryWindow::with_store(store, cx)
        });
        cx.run_until_parked();

        let surface_pos = cx
            .debug_bounds("message_history_terminal_surface")
            .expect("terminal surface bounds")
            .center();

        // Right-click opens read-only context menu (no Cut/Paste).
        cx.simulate_mouse_down(surface_pos, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(surface_pos, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("message_history_context_menu").is_some());
        assert!(
            cx.debug_bounds("message_history_context_menu_copy")
                .is_some()
        );
        assert!(
            cx.debug_bounds("message_history_context_menu_select_all")
                .is_some()
        );
        assert!(
            cx.debug_bounds("message_history_context_menu_clear")
                .is_some()
        );
        assert!(
            cx.debug_bounds("message_history_context_menu_cut")
                .is_none()
        );
        assert!(
            cx.debug_bounds("message_history_context_menu_paste")
                .is_none()
        );

        // Select All via context menu.
        let select_all_pos = cx
            .debug_bounds("message_history_context_menu_select_all")
            .unwrap()
            .center();
        cx.simulate_click(select_all_pos, Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |win, _| win.context_menu.is_none()));
        let selected_before = view.read_with(cx, |win, _| win.selected_text());
        assert!(
            selected_before
                .as_deref()
                .is_some_and(|s| s.contains("PDF write failed"))
        );

        // Right-click preserves existing selection; Copy copies it to clipboard.
        cx.simulate_mouse_down(surface_pos, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(surface_pos, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |win, _| win.context_menu.is_some()));
        assert_eq!(
            view.read_with(cx, |win, _| win.selected_text()),
            selected_before
        );

        let copy_pos = cx
            .debug_bounds("message_history_context_menu_copy")
            .unwrap()
            .center();
        cx.simulate_click(copy_pos, Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |win, _| win.context_menu.is_none()));
        assert!(
            cx.read_from_clipboard()
                .and_then(|c| c.text())
                .is_some_and(
                    |text| text.contains("Saved notes.md") && text.contains("PDF write failed")
                )
        );

        // Escape closes context menu without closing the window.
        cx.simulate_mouse_down(surface_pos, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(surface_pos, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |win, _| win.context_menu.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(view.read_with(cx, |win, _| win.context_menu.is_none()));
        assert!(cx.debug_bounds("message_history_window").is_some());

        // Clear via context menu clears the notification store.
        cx.simulate_mouse_down(surface_pos, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(surface_pos, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        let clear_pos = cx
            .debug_bounds("message_history_context_menu_clear")
            .unwrap()
            .center();
        cx.simulate_click(clear_pos, Modifiers::default());
        cx.run_until_parked();
        assert!(store.snapshot().is_empty());
    }
}
