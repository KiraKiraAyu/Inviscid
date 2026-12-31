use crate::app::SidebarView;
use crate::app::actions::{
    RunPluginCommand, ToggleOutlineSidebar, TogglePluginsSidebar, ToggleSearchSidebar,
    ToggleSidebar,
};
use crate::app::message_history::level_visuals;
use crate::config::AppConfig;
use crate::editor::{EditorStatusMeta, ExternalChangeState};
use crate::i18n::{ActiveLocale, PluralKeys, TextKey};
use crate::notifications::ticker::{TickSchedule, ToastRenderFrame, ToastTickerState};
use crate::notifications::{self, NotificationStore, ToastLevelSetting, single_line_preview};
use crate::plugins::{PluginManager, PluginStatusItemState, StatusItemAlignment};
use crate::theme::{DEFAULT_THEME, Theme, ThemeManager};

const WORD_PLURALS: PluralKeys = PluralKeys {
    one: TextKey::StatusWordsOne,
    few: TextKey::StatusWordsFew,
    many: TextKey::StatusWordsMany,
    other: TextKey::StatusWordsOther,
};

const CHAR_PLURALS: PluralKeys = PluralKeys {
    one: TextKey::StatusCharsOne,
    few: TextKey::StatusCharsFew,
    many: TextKey::StatusCharsMany,
    other: TextKey::StatusCharsOther,
};
use crate::ui::tokens::{ControlHeight, FontSize, Radius, Spacing};
use crate::ui::{Icon, IconName, IconSize, Tooltip};
use gpui::prelude::*;
use gpui::*;

const TOAST_VIEWPORT_HEIGHT: Pixels = ControlHeight::MD;

pub struct StatusBar {
    meta: Option<EditorStatusMeta>,
    /// The sidebar panel on screen; `None` while the sidebar is hidden.
    active_sidebar: Option<SidebarView>,
    outline_visible: bool,
    fps_frame_scheduled: bool,
    fps_meter: FpsMeter,
    notification_store: &'static NotificationStore,
    toast_cursor: u64,
    toast_ticker: ToastTickerState,
    toast_subscription_attached: bool,
    toast_frame_scheduled: bool,
    _toast_sub_task: Option<Task<()>>,
    _config_subscription: Option<Subscription>,
    toast_timer_task: Option<Task<()>>,
    subscribed_plugins: bool,
    _plugin_sub_task: Option<Task<()>>,
}

const FPS_SAMPLE_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);
const FPS_DISPLAY_REFRESH: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Default)]
struct FpsMeter {
    timestamps: std::collections::VecDeque<std::time::Instant>,
    last_display_refresh: Option<std::time::Instant>,
    displayed_fps: Option<u32>,
    displayed_frame_ms: Option<f32>,
}

impl FpsMeter {
    fn reset(&mut self) {
        self.timestamps.clear();
        self.last_display_refresh = None;
        self.displayed_fps = None;
        self.displayed_frame_ms = None;
    }

    fn record_frame(&mut self, now: std::time::Instant) {
        while let Some(&front) = self.timestamps.front() {
            if now.saturating_duration_since(front) > FPS_SAMPLE_WINDOW {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
        self.timestamps.push_back(now);

        let should_refresh = self
            .last_display_refresh
            .is_none_or(|last| now.saturating_duration_since(last) >= FPS_DISPLAY_REFRESH)
            || self.displayed_fps.is_none();

        if should_refresh && self.timestamps.len() >= 2 {
            let span = now.saturating_duration_since(*self.timestamps.front().unwrap());
            if !span.is_zero() {
                let intervals = (self.timestamps.len() - 1) as f64;
                let secs = span.as_secs_f64();
                self.displayed_fps = Some((intervals / secs).round() as u32);
                self.displayed_frame_ms = Some((secs * 1000.0 / intervals) as f32);
                self.last_display_refresh = Some(now);
            }
        }
    }

    fn format_label(&self) -> String {
        match (self.displayed_fps, self.displayed_frame_ms) {
            (Some(fps), Some(ms)) => format!("{fps:>3} FPS {ms:>4.1}ms"),
            _ => " -- FPS".to_string(),
        }
    }
}

impl StatusBar {
    pub const HEIGHT: Pixels = ControlHeight::XL;

    pub fn new(meta: Option<EditorStatusMeta>, active_sidebar: Option<SidebarView>) -> Self {
        Self::with_notification_store(meta, active_sidebar, notifications::global_store())
    }

    pub(crate) fn with_notification_store(
        meta: Option<EditorStatusMeta>,
        active_sidebar: Option<SidebarView>,
        store: &'static NotificationStore,
    ) -> Self {
        let toast_cursor = store.claim_initial_cursor();
        Self {
            meta,
            active_sidebar,
            outline_visible: false,
            fps_frame_scheduled: false,
            fps_meter: FpsMeter::default(),
            notification_store: store,
            toast_cursor,
            toast_ticker: ToastTickerState::new(),
            toast_subscription_attached: false,
            toast_frame_scheduled: false,
            _toast_sub_task: None,
            _config_subscription: None,
            toast_timer_task: None,
            subscribed_plugins: false,
            _plugin_sub_task: None,
        }
    }

    fn ensure_plugin_subscription(&mut self, cx: &mut Context<Self>) {
        if self.subscribed_plugins {
            return;
        }
        let Some(pm) = cx.try_global::<PluginManager>() else {
            return;
        };
        self.subscribed_plugins = true;
        let mut rx = pm.subscribe();
        if cx.is_test() {
            rx = rx.bind_to_current_thread();
        }
        self._plugin_sub_task = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                let alive = this.update(cx, |_sb, cx| cx.notify()).is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    fn current_toast_level(cx: &App) -> ToastLevelSetting {
        cx.try_global::<AppConfig>()
            .map(|cfg| cfg.toast_level)
            .unwrap_or_default()
    }

    fn ensure_notification_subscription(&mut self, cx: &mut Context<Self>) {
        if self.toast_subscription_attached {
            return;
        }
        self.toast_subscription_attached = true;
        self.drain_new_notifications(cx);

        self._config_subscription = Some(cx.observe_global::<AppConfig>(|sb, cx| {
            let level = Self::current_toast_level(cx);
            if sb.toast_ticker.apply_setting(level) {
                sb.toast_timer_task = None;
            }
            cx.notify();
        }));

        let mut rx = self.notification_store.subscribe();
        if cx.is_test() {
            rx = rx.bind_to_current_thread();
        }
        self._toast_sub_task = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                let alive = this
                    .update(cx, |sb, cx| {
                        sb.drain_new_notifications(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    fn drain_new_notifications(&mut self, cx: &mut Context<Self>) {
        let level_setting = Self::current_toast_level(cx);
        let entries = self.notification_store.entries_since(self.toast_cursor);
        if entries.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let mut changed = false;
        for entry in entries {
            self.toast_cursor = self.toast_cursor.max(entry.id);
            changed |= self.toast_ticker.enqueue(entry, level_setting, now);
        }
        if changed {
            // Reset any pending hold timer so a shorter queued dwell cap takes effect cleanly.
            self.toast_timer_task = None;
        }
    }

    fn set_toast_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self
            .toast_ticker
            .set_hovered(hovered, std::time::Instant::now())
        {
            self.toast_timer_task = None;
            cx.notify();
        }
    }

    fn render_center_toast_slot(
        &self,
        frame: &ToastRenderFrame,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut slot_container = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .px(Spacing::SM)
            .flex()
            .items_center()
            .justify_center();

        if frame.is_idle() {
            return slot_container;
        }

        let history_tooltip = cx.t(TextKey::MessageHistoryTooltip).to_string();
        let viewport_h = f32::from(TOAST_VIEWPORT_HEIGHT);
        let queued_count = frame.queued_count;

        slot_container = slot_container.child(
            div()
                .id("status_bar_toast_container")
                .debug_selector(|| "status_bar_toast_container".to_string())
                .relative()
                .w_full()
                .max_w(px(520.0))
                .h(TOAST_VIEWPORT_HEIGHT)
                .overflow_hidden()
                .cursor_pointer()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.set_toast_hovered(*hovered, cx);
                }))
                .tooltip(Tooltip::text(history_tooltip))
                .on_click(|_, _, cx| {
                    crate::app::commands::open_message_history_window(cx);
                })
                .children(frame.slots.iter().map(|slot| {
                    let (icon_name, level_color) = level_visuals(slot.entry.level, theme);
                    let top_offset = px(slot.y_fraction * viewport_h);
                    let preview = single_line_preview(&slot.entry.message);

                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(top_offset)
                        .h(TOAST_VIEWPORT_HEIGHT)
                        .opacity(slot.opacity)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .max_w_full()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(Spacing::XS)
                                .child(
                                    Icon::new(icon_name)
                                        .size(IconSize::XSmall)
                                        .color(level_color),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(FontSize::CAPTION)
                                        .text_color(theme.text_primary)
                                        .child(preview),
                                )
                                .when(slot.entry.repeat_count > 1, |this| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .text_size(FontSize::CAPTION)
                                            .text_color(level_color)
                                            .child(format!("×{}", slot.entry.repeat_count)),
                                    )
                                })
                                .when(queued_count > 0, |this| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .text_size(FontSize::CAPTION)
                                            .text_color(theme.text_muted)
                                            .child(format!("+{queued_count}")),
                                    )
                                }),
                        )
                })),
        );

        slot_container
    }

    pub fn active_sidebar(&self) -> Option<SidebarView> {
        self.active_sidebar
    }

    pub fn outline_visible(&self) -> bool {
        self.outline_visible
    }

    pub fn set_outline_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.outline_visible != visible {
            self.outline_visible = visible;
            cx.notify();
        }
    }

    pub fn meta(&self) -> Option<&EditorStatusMeta> {
        self.meta.as_ref()
    }

    pub fn set_active_sidebar(&mut self, active: Option<SidebarView>, cx: &mut Context<Self>) {
        if self.active_sidebar != active {
            self.active_sidebar = active;
            cx.notify();
        }
    }

    pub fn set_meta(&mut self, meta: Option<EditorStatusMeta>, cx: &mut Context<Self>) {
        if self.meta != meta {
            self.meta = meta;
            cx.notify();
        }
    }

    pub fn set_dirty(&mut self, is_dirty: bool, cx: &mut Context<Self>) {
        if let Some(meta) = self.meta.as_mut()
            && meta.is_dirty != is_dirty
        {
            meta.is_dirty = is_dirty;
            cx.notify();
        }
    }

    pub fn set_cursor_pos(&mut self, pos: crate::buffer::Position, cx: &mut Context<Self>) {
        if let Some(meta) = self.meta.as_mut()
            && meta.cursor_pos != pos
        {
            meta.cursor_pos = pos;
            cx.notify();
        }
    }
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_notification_subscription(cx);
        self.ensure_plugin_subscription(cx);
        let (has_plugin_panels, plugin_left_items, plugin_right_items) = cx
            .try_global::<PluginManager>()
            .map(|pm| {
                let has_panels = !pm.ui_panels().is_empty();
                let mut left = Vec::new();
                let mut right = Vec::new();
                for item in pm.status_items().into_iter().take(6) {
                    match item.alignment {
                        StatusItemAlignment::Left => left.push(item),
                        StatusItemAlignment::Right => right.push(item),
                    }
                }
                (has_panels, left, right)
            })
            .unwrap_or_default();
        let toast_level = Self::current_toast_level(cx);
        if self.toast_ticker.apply_setting(toast_level) {
            self.toast_timer_task = None;
        }
        let now = std::time::Instant::now();
        match self.toast_ticker.tick(now) {
            TickSchedule::AnimateNextFrame => {
                self.toast_timer_task = None;
                if !self.toast_frame_scheduled {
                    self.toast_frame_scheduled = true;
                    let status_bar = cx.entity().downgrade();
                    window.on_next_frame(move |_, cx| {
                        let _ = status_bar.update(cx, |sb, cx| {
                            sb.toast_frame_scheduled = false;
                            cx.notify();
                        });
                    });
                }
            }
            TickSchedule::WaitTimer(delay) => {
                if self.toast_timer_task.is_none() {
                    self.toast_timer_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update(cx, |sb, cx| {
                            sb.toast_timer_task = None;
                            cx.notify();
                        });
                    }));
                }
            }
            TickSchedule::Idle => {
                self.toast_timer_task = None;
            }
        }
        let toast_frame = self.toast_ticker.render_frame(now);

        let show_fps = cx.try_global::<AppConfig>().is_some_and(|cfg| cfg.show_fps);
        let fps_label = if show_fps {
            self.fps_meter.record_frame(std::time::Instant::now());
            if !self.fps_frame_scheduled {
                self.fps_frame_scheduled = true;
                let status_bar = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = status_bar.update(cx, |sb, cx| {
                        sb.fps_frame_scheduled = false;
                        if cx.try_global::<AppConfig>().is_some_and(|cfg| cfg.show_fps) {
                            cx.notify();
                        }
                    });
                });
            }
            Some(self.fps_meter.format_label())
        } else {
            self.fps_frame_scheduled = false;
            self.fps_meter.reset();
            None
        };

        let theme = cx
            .try_global::<ThemeManager>()
            .map(|m| m.theme())
            .unwrap_or(&DEFAULT_THEME)
            .clone();
        let active_sidebar = self.active_sidebar;
        let outline_visible = self.outline_visible;

        let right_group = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(Spacing::LG)
            .when_some(self.meta.as_ref(), |this, meta| {
                let is_dirty = meta.is_dirty;
                let status_label = if meta.is_loading {
                    cx.t(TextKey::CommonLoading).to_string()
                } else if is_dirty {
                    cx.t(TextKey::StatusUnsaved).to_string()
                } else {
                    cx.t(TextKey::StatusSaved).to_string()
                };
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(Spacing::XS)
                        .child(if is_dirty {
                            div()
                                .w(Spacing::SMD)
                                .h(Spacing::SMD)
                                .rounded_full()
                                .bg(theme.text_accent)
                                .into_any_element()
                        } else {
                            Icon::new(IconName::Check)
                                .size(IconSize::Indicator)
                                .color(theme.text_accent)
                                .into_any_element()
                        })
                        .child(status_label),
                )
                .when_some(meta.load_error.as_ref(), |this, error| {
                    this.child(div().child(error.clone()))
                })
                .when(meta.external_change != ExternalChangeState::None, |this| {
                    let message = match meta.external_change {
                        ExternalChangeState::Deleted => {
                            cx.t(TextKey::StatusFileDeleted).to_string()
                        }
                        ExternalChangeState::Pending => {
                            cx.t(TextKey::StatusChangedOnDisk).to_string()
                        }
                        ExternalChangeState::None => String::new(),
                    };
                    let reload_label = cx.t(TextKey::StatusReload).to_string();
                    let keep_local_label = cx.t(TextKey::StatusKeepLocal).to_string();
                    this.child(div().child(message))
                        .when(
                            meta.external_change == ExternalChangeState::Pending,
                            |this| {
                                this.child(external_change_button(
                                    "reload_external_file",
                                    reload_label,
                                    crate::app::actions::ReloadFile.boxed_clone(),
                                    &theme,
                                ))
                            },
                        )
                        .child(external_change_button(
                            "keep_local_external_file",
                            keep_local_label,
                            crate::app::actions::KeepLocalChanges.boxed_clone(),
                            &theme,
                        ))
                })
            });

        let right_group = right_group.when_some(fps_label, |this, label| {
            this.child(
                div()
                    .debug_selector(|| "status_bar_fps".to_string())
                    .id("status_bar_fps")
                    .font_family(crate::platform::platform_monospace_font())
                    .text_color(theme.text_muted)
                    .child(label),
            )
        });

        let right_group = right_group.children(
            plugin_right_items
                .into_iter()
                .map(|item| render_plugin_status_item(item, &theme)),
        );

        let right_group = right_group
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Spacing::XS)
                    .child(Icon::new(IconName::Palette).size(IconSize::XSmall))
                    .child(theme.name.clone()),
            )
            .child(render_sidebar_switch(
                "outline_panel_btn",
                IconName::PanelRight,
                outline_visible,
                Box::new(ToggleOutlineSidebar),
                &theme,
            ));

        let center_group = self.render_center_toast_slot(&toast_frame, &theme, cx);

        div()
            .w_full()
            .h(Self::HEIGHT)
            .flex_none()
            .bg(theme.bg_app)
            .px(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_size(FontSize::SM)
            .text_color(theme.text_muted)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(Spacing::MD)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(Spacing::XS)
                            .child(render_sidebar_switch(
                                "sidebar_files_btn",
                                IconName::FileText,
                                active_sidebar == Some(SidebarView::Files),
                                Box::new(ToggleSidebar),
                                &theme,
                            ))
                            .child(render_sidebar_switch(
                                "sidebar_search_btn",
                                IconName::Search,
                                active_sidebar == Some(SidebarView::Search),
                                Box::new(ToggleSearchSidebar),
                                &theme,
                            ))
                            .when(has_plugin_panels, |this| {
                                this.child(render_sidebar_switch(
                                    "sidebar_plugins_btn",
                                    IconName::Puzzle,
                                    active_sidebar == Some(SidebarView::Plugins),
                                    Box::new(TogglePluginsSidebar),
                                    &theme,
                                ))
                            }),
                    )
                    .children(
                        plugin_left_items
                            .into_iter()
                            .map(|item| render_plugin_status_item(item, &theme)),
                    )
                    .when_some(self.meta.as_ref(), |this, meta| {
                        let line_str = (meta.cursor_pos.line + 1).to_string();
                        let col_str = (meta.cursor_pos.col + 1).to_string();
                        let line_col = cx.tf(
                            TextKey::StatusLineCol,
                            &[("line", &line_str), ("col", &col_str)],
                        );
                        let words = cx.t_plural(WORD_PLURALS, meta.word_count);
                        let chars = cx.t_plural(CHAR_PLURALS, meta.char_count);
                        this.child(line_col).child(words).child(chars)
                    }),
            )
            .child(center_group)
            .child(right_group)
    }
}

fn external_change_button(
    id: &'static str,
    label: impl Into<SharedString>,
    action: Box<dyn Action>,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .px(Spacing::XS)
        .cursor_pointer()
        .text_color(theme.text_accent)
        .hover(|style| style.text_color(theme.text_primary))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        .child(label.into())
}

fn render_plugin_status_item(item: PluginStatusItemState, theme: &Theme) -> AnyElement {
    let display = if item.text.is_empty() {
        item.label.clone()
    } else {
        item.text.clone()
    };
    let selector = format!("plugin_status_item_{}", item.full_id);
    let el_id = SharedString::from(format!("status_item_{}", item.full_id));
    let cmd_action = item
        .command_id
        .map(|cid| RunPluginCommand(format!("plugin:{}:{cid}", item.plugin_id)));
    let tooltip_text = item.tooltip;
    let is_clickable = cmd_action.is_some();

    let mut el = div()
        .id(ElementId::Name(el_id))
        .debug_selector(move || selector)
        .px(Spacing::XS)
        .rounded(Radius::SM)
        .text_size(FontSize::SM)
        .text_color(theme.text_secondary)
        .when(is_clickable, |this| {
            this.cursor_pointer().hover(|s| s.bg(theme.btn_hover))
        })
        .when_some(cmd_action, |this, action| {
            this.on_click(move |_, window, cx| {
                window.dispatch_action(action.boxed_clone(), cx);
            })
        })
        .child(display);
    if let Some(tt) = tooltip_text {
        el = el.tooltip(Tooltip::text(tt));
    }
    el.into_any_element()
}

/// One panel toggle; highlighted while its panel is on screen.
fn render_sidebar_switch(
    id: &'static str,
    icon: IconName,
    is_active: bool,
    action: Box<dyn Action>,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .size(ControlHeight::MD)
        .flex()
        .items_center()
        .justify_center()
        .rounded(Radius::LG)
        .cursor_pointer()
        .when(is_active, |this| this.bg(theme.btn_active))
        .hover(|s| s.bg(theme.btn_hover))
        .active(|s| s.bg(theme.btn_active))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        .child(Icon::new(icon).size(IconSize::Small).color(if is_active {
            theme.text_accent
        } else {
            theme.text_muted
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::TitleBar;
    // Load-bearing: the parent module's glob also brings in `gpui::test`, so this explicit
    // import shadows it and keeps bare `#[test]` resolving to the built-in test attribute.
    use core::prelude::v1::test;

    #[test]
    fn test_status_bar_height_matches_title_bar() {
        // Design invariant: the status bar must align with the title bar.
        assert_eq!(StatusBar::HEIGHT, TitleBar::HEIGHT);
    }

    #[test]
    fn test_status_bar_initial_state() {
        let bar = StatusBar::new(None, Some(SidebarView::Files));
        assert_eq!(bar.active_sidebar(), Some(SidebarView::Files));
        assert!(bar.meta().is_none());

        let bar_hidden = StatusBar::new(None, None);
        assert_eq!(bar_hidden.active_sidebar(), None);
    }

    #[gpui::test]
    fn test_status_bar_state_updates(cx: &mut gpui::TestAppContext) {
        let status_bar = cx.new(|_cx| StatusBar::new(None, Some(SidebarView::Files)));

        // Test set_active_sidebar
        status_bar.update(cx, |sb, cx| {
            sb.set_active_sidebar(Some(SidebarView::Search), cx);
            assert_eq!(sb.active_sidebar(), Some(SidebarView::Search));
            sb.set_active_sidebar(None, cx);
            assert_eq!(sb.active_sidebar(), None);
        });

        // Test set_meta
        let meta = EditorStatusMeta {
            is_loading: false,
            load_error: None,
            is_dirty: false,
            external_change: ExternalChangeState::None,
            cursor_pos: crate::buffer::Position {
                line: crate::buffer::SourceLine::new(10),
                col: 5,
            },
            word_count: 100,
            char_count: 500,
            render_mode: crate::editor::RenderMode::Source,
        };
        status_bar.update(cx, |sb, cx| {
            sb.set_meta(Some(meta), cx);
            assert_eq!(sb.meta().map(|m| m.word_count), Some(100));
        });

        // Test set_dirty
        status_bar.update(cx, |sb, cx| {
            sb.set_dirty(true, cx);
            assert_eq!(sb.meta().map(|m| m.is_dirty), Some(true));
        });

        // Test set_cursor_pos
        status_bar.update(cx, |sb, cx| {
            sb.set_cursor_pos(
                crate::buffer::Position {
                    line: crate::buffer::SourceLine::new(20),
                    col: 1,
                },
                cx,
            );
            assert_eq!(
                sb.meta().map(|m| m.cursor_pos.line),
                Some(crate::buffer::SourceLine::new(20))
            );
        });
    }

    #[test]
    fn test_fps_meter_rolling_window_and_reset() {
        use std::time::{Duration, Instant};

        let mut meter = FpsMeter::default();
        assert_eq!(meter.format_label(), " -- FPS");

        let t0 = Instant::now();
        // Simulate 60Hz frames over 1.2s (16.6667ms per frame).
        for i in 0..=72 {
            let now = t0 + Duration::from_secs_f64(i as f64 / 60.0);
            meter.record_frame(now);
        }
        assert_eq!(meter.displayed_fps, Some(60));
        let ms = meter.displayed_frame_ms.unwrap();
        assert!((ms - 16.6667).abs() < 0.2, "unexpected frame ms: {ms}");
        assert_eq!(meter.format_label(), " 60 FPS 16.7ms");

        meter.reset();
        assert_eq!(meter.format_label(), " -- FPS");
    }

    #[gpui::test]
    fn test_status_bar_follows_app_config_show_fps(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(AppConfig::default());
        });
        let (status_bar, cx) = cx.add_window_view(|_, _| StatusBar::new(None, None));
        cx.run_until_parked();
        assert!(cx.debug_bounds("status_bar_fps").is_none());

        cx.update(|_window, cx| {
            let mut cfg = cx.global::<AppConfig>().clone();
            cfg.show_fps = true;
            cx.set_global(cfg);
            cx.refresh_windows();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("status_bar_fps").is_some());

        cx.update(|_window, cx| {
            let mut cfg = cx.global::<AppConfig>().clone();
            cfg.show_fps = false;
            cx.set_global(cfg);
            cx.refresh_windows();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("status_bar_fps").is_none());
        let _ = status_bar;
    }

    #[gpui::test]
    fn test_status_bar_toast_filtering_and_click_opens_history(cx: &mut gpui::TestAppContext) {
        use crate::notifications::MessageLevel;

        let store: &'static NotificationStore =
            Box::leak(Box::new(NotificationStore::with_capacity(20)));
        cx.update(|cx| {
            let mut cfg = AppConfig::default();
            assert_eq!(cfg.toast_level, ToastLevelSetting::Info);
            cfg.toast_level = ToastLevelSetting::Warn;
            cx.set_global(ThemeManager::from_config(&cfg));
            cx.set_global(cfg);
        });

        let (status_bar, cx) =
            cx.add_window_view(|_, _| StatusBar::with_notification_store(None, None, store));
        cx.run_until_parked();

        // Initially idle: center slot stays completely clean (history opens from View menu).
        assert!(cx.debug_bounds("status_bar_toast_container").is_none());

        // Info message under configured Warn threshold is recorded in history but does not pop a toast.
        store.push(MessageLevel::Info, "editor", "Saved draft.md");
        cx.run_until_parked();
        assert!(cx.debug_bounds("status_bar_toast_container").is_none());
        assert_eq!(store.snapshot().len(), 1);

        // Warn message triggers the centered rolling toast container.
        store.push(MessageLevel::Warn, "syntax", "Fallback grammar");
        cx.run_until_parked();
        let toast_bounds = cx
            .debug_bounds("status_bar_toast_container")
            .expect("warn toast should appear");

        // Clicking the toast opens the singleton MessageHistoryWindow.
        let windows_before = cx.windows().len();
        cx.simulate_click(toast_bounds.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), windows_before + 1);

        // Switching toast_level to Disabled clears active toast playback immediately.
        cx.update(|_window, cx| {
            let mut cfg = cx.global::<AppConfig>().clone();
            cfg.toast_level = ToastLevelSetting::Disabled;
            cx.set_global(cfg);
            cx.refresh_windows();
        });
        cx.run_until_parked();
        assert!(status_bar.read_with(cx, |sb, _| {
            sb.toast_ticker
                .render_frame(std::time::Instant::now())
                .is_idle()
        }));
    }
}
