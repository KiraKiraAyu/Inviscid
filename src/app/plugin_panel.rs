//! Sidebar view hosting declarative UI panels contributed by `protocol_v1` plugins.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::*;

use crate::app::plugin_ui::{UiActionEvent, UiActionHandler, render_ui_node};
use crate::i18n::{ActiveLocale, TextKey};
use crate::plugins::{PluginManager, PluginPanelEntry, PluginPanelResponse, UiNode};
use crate::theme::ThemeManager;
use crate::ui::{FontSize, IconButton, IconName, OptionPill, Spacing};

#[derive(Clone, Debug)]
pub enum PluginSidebarPanelEvent {
    RequestRender {
        panel_id: String,
        action: Option<UiActionEvent>,
    },
    JumpLine(usize),
    ReplaceDocument(String),
    ReplaceSelection(String),
}

pub struct PluginSidebarPanel {
    selected_panel_id: Option<String>,
    rendered_ui: Option<UiNode>,
    loading: bool,
    error: Option<String>,
    subscribed_plugins: bool,
    _plugin_sub_task: Option<Task<()>>,
}

impl EventEmitter<PluginSidebarPanelEvent> for PluginSidebarPanel {}

impl Default for PluginSidebarPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginSidebarPanel {
    pub fn new() -> Self {
        Self {
            selected_panel_id: None,
            rendered_ui: None,
            loading: false,
            error: None,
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
                let alive = this
                    .update(cx, |panel, cx| {
                        panel.sync_selection(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    fn available_panels(cx: &App) -> Vec<PluginPanelEntry> {
        cx.try_global::<PluginManager>()
            .map(|pm| pm.ui_panels())
            .unwrap_or_default()
    }

    fn sync_selection(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let panels = Self::available_panels(cx);
        if let Some(cur) = &self.selected_panel_id
            && panels.iter().any(|p| &p.full_id == cur)
        {
            return Some(cur.clone());
        }
        self.selected_panel_id = panels.first().map(|p| p.full_id.clone());
        if self.selected_panel_id.is_none() {
            self.rendered_ui = None;
            self.error = None;
            self.loading = false;
        }
        self.selected_panel_id.clone()
    }

    pub fn select_panel(&mut self, full_id: String, cx: &mut Context<Self>) {
        self.selected_panel_id = Some(full_id.clone());
        self.rendered_ui = None;
        self.error = None;
        self.request_render(full_id, None, cx);
    }

    pub fn request_active_refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.sync_selection(cx) {
            self.request_render(id, None, cx);
        }
    }

    pub fn request_render(
        &mut self,
        panel_id: String,
        action: Option<UiActionEvent>,
        cx: &mut Context<Self>,
    ) {
        self.loading = true;
        self.error = None;
        cx.emit(PluginSidebarPanelEvent::RequestRender { panel_id, action });
        cx.notify();
    }

    pub fn apply_render_result(
        &mut self,
        panel_id: &str,
        result: anyhow::Result<PluginPanelResponse>,
        cx: &mut Context<Self>,
    ) {
        if self.selected_panel_id.as_deref() != Some(panel_id) {
            return;
        }
        self.loading = false;
        match result {
            Ok(resp) => {
                self.error = None;
                self.rendered_ui = Some(resp.root);
                if let Some(msg) = resp.message {
                    crate::notifications::info("plugins", msg);
                }
                if let Some(doc) = resp.replace_document {
                    cx.emit(PluginSidebarPanelEvent::ReplaceDocument(doc));
                } else if let Some(sel) = resp.replace_selection {
                    cx.emit(PluginSidebarPanelEvent::ReplaceSelection(sel));
                }
                if let Some(line) = resp.jump_line {
                    cx.emit(PluginSidebarPanelEvent::JumpLine(line));
                }
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
            }
        }
        cx.notify();
    }
}

impl Render for PluginSidebarPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_plugin_subscription(cx);
        let theme = cx.global::<ThemeManager>().theme().clone();
        let panels = Self::available_panels(cx);
        let active_id = self.sync_selection(cx);

        let title = cx.t(TextKey::PluginPanelTitle).to_string();
        let refresh_tooltip = cx.t(TextKey::PluginPanelRefresh).to_string();
        let empty_text = cx.t(TextKey::PluginPanelEmpty).to_string();

        let header = div()
            .w_full()
            .px(Spacing::SM)
            .py(Spacing::XS)
            .border_b_1()
            .border_color(theme.border_subtle)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(FontSize::SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .child(title),
            )
            .when_some(active_id.clone(), |this, pid| {
                this.child(
                    IconButton::new("plugin_panel_refresh", IconName::RotateCw)
                        .tooltip(refresh_tooltip)
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.request_render(pid.clone(), None, cx);
                        })),
                )
            });

        let selector_bar = (panels.len() > 1).then(|| {
            let pills: Vec<AnyElement> = panels
                .iter()
                .map(|p| {
                    let pid = p.full_id.clone();
                    let is_active = active_id.as_deref() == Some(p.full_id.as_str());
                    OptionPill::new(
                        SharedString::from(format!("plugin_panel_tab_{}", p.full_id)),
                        p.title.clone(),
                        is_active,
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.select_panel(pid.clone(), cx);
                    }))
                    .into_any_element()
                })
                .collect();
            div()
                .w_full()
                .px(Spacing::SM)
                .py(Spacing::XS)
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(Spacing::XS)
                .children(pills)
        });

        let body = if panels.is_empty() {
            div()
                .p(Spacing::MD)
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(empty_text)
                .into_any_element()
        } else if let Some(err) = &self.error {
            div()
                .p(Spacing::MD)
                .text_size(FontSize::SM)
                .text_color(theme.text_danger)
                .child(err.clone())
                .into_any_element()
        } else if let Some(root) = &self.rendered_ui {
            let panel_entity = cx.entity().downgrade();
            let pid = active_id.clone().unwrap_or_default();
            let on_action: UiActionHandler = Rc::new(move |ev, _window, cx| {
                let _ = panel_entity.update(cx, |panel, cx| {
                    panel.request_render(pid.clone(), Some(ev), cx);
                });
            });
            render_ui_node(root, "plugin_panel", &theme, on_action)
        } else if self.loading {
            div()
                .p(Spacing::MD)
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(cx.t(TextKey::CommonLoading).to_string())
                .into_any_element()
        } else {
            div().into_any_element()
        };

        div()
            .id("plugin_sidebar_panel")
            .debug_selector(|| "plugin_sidebar_panel".to_string())
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .children(selector_bar)
            .child(
                div()
                    .id("plugin_sidebar_panel_scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .p(Spacing::SM)
                    .child(body),
            )
    }
}
