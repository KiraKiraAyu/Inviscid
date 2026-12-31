//! Native GPUI renderer for declarative plugin [`UiNode`] trees.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::*;

use crate::plugins::{TextTone, UiNode};
use crate::theme::Theme;
use crate::ui::{ControlHeight, FontSize, LineHeight, Radius, Spacing, render_markdown_blocks};

/// Action dispatched when a user clicks an interactive plugin [`UiNode`] (`Button` or `ListItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct UiActionEvent {
    pub action_id: String,
    pub payload: Option<serde_json::Value>,
}

fn tone_color(tone: TextTone, theme: &Theme) -> Hsla {
    match tone {
        TextTone::Default => theme.text_primary,
        TextTone::Muted => theme.text_muted,
        TextTone::Accent => theme.text_accent,
        TextTone::Success => theme.text_success,
        TextTone::Warning => theme.text_warning,
        TextTone::Danger => theme.text_danger,
    }
}

/// Shared click handler invoked by interactive plugin [`UiNode`] elements.
pub type UiActionHandler = Rc<dyn Fn(UiActionEvent, &mut Window, &mut App)>;

/// Renders a validated [`UiNode`] tree into native GPUI elements styled with `theme`.
pub fn render_ui_node(
    node: &UiNode,
    id_prefix: &str,
    theme: &Theme,
    on_action: UiActionHandler,
) -> AnyElement {
    render_node_inner(node, id_prefix, theme, &on_action)
}

fn render_node_inner(
    node: &UiNode,
    path: &str,
    theme: &Theme,
    on_action: &UiActionHandler,
) -> AnyElement {
    match node {
        UiNode::Column { children, gap } => {
            let gap_px = px(gap.unwrap_or(8).min(48) as f32);
            let els: Vec<AnyElement> = children
                .iter()
                .enumerate()
                .map(|(i, child)| {
                    render_node_inner(child, &format!("{path}_c{i}"), theme, on_action)
                })
                .collect();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(gap_px)
                .children(els)
                .into_any_element()
        }
        UiNode::Row { children, gap } => {
            let gap_px = px(gap.unwrap_or(8).min(48) as f32);
            let els: Vec<AnyElement> = children
                .iter()
                .enumerate()
                .map(|(i, child)| {
                    render_node_inner(child, &format!("{path}_r{i}"), theme, on_action)
                })
                .collect();
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(gap_px)
                .children(els)
                .into_any_element()
        }
        UiNode::Heading { text, level } => {
            let (size, weight) = match level.unwrap_or(2) {
                1 => (FontSize::TITLE, FontWeight::BOLD),
                2 => (FontSize::BODY, FontWeight::SEMIBOLD),
                _ => (FontSize::SM, FontWeight::SEMIBOLD),
            };
            div()
                .w_full()
                .text_size(size)
                .font_weight(weight)
                .text_color(theme.text_primary)
                .child(text.clone())
                .into_any_element()
        }
        UiNode::Text { text, tone } => div()
            .w_full()
            .text_size(FontSize::SM)
            .line_height(LineHeight::SM)
            .text_color(tone_color(*tone, theme))
            .child(text.clone())
            .into_any_element(),
        UiNode::Badge { text, tone } => div()
            .px(Spacing::XS)
            .py(px(1.0))
            .rounded(Radius::SM)
            .bg(theme.bg_surface)
            .border_1()
            .border_color(theme.border_subtle)
            .text_size(FontSize::CAPTION)
            .font_weight(FontWeight::MEDIUM)
            .text_color(tone_color(*tone, theme))
            .child(text.clone())
            .into_any_element(),
        UiNode::Divider => div()
            .w_full()
            .h(px(1.0))
            .my(Spacing::XXS)
            .bg(theme.border)
            .into_any_element(),
        UiNode::Markdown { content } => div()
            .w_full()
            .flex()
            .flex_col()
            .gap(Spacing::XS)
            .children(render_markdown_blocks(content, theme))
            .into_any_element(),
        UiNode::KeyValue { key, value } => div()
            .w_full()
            .flex()
            .flex_row()
            .items_baseline()
            .justify_between()
            .gap(Spacing::SM)
            .child(
                div()
                    .flex_none()
                    .text_size(FontSize::CAPTION)
                    .text_color(theme.text_muted)
                    .child(key.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_right()
                    .text_size(FontSize::SM)
                    .text_color(theme.text_primary)
                    .child(value.clone()),
            )
            .into_any_element(),
        UiNode::Button {
            id,
            label,
            primary,
            action_id,
            payload,
        } => {
            let bg = if *primary {
                theme.btn_primary_bg
            } else {
                theme.btn_bg
            };
            let hover = if *primary {
                theme.btn_primary_hover
            } else {
                theme.btn_hover
            };
            let active = if *primary {
                theme.btn_primary_active
            } else {
                theme.btn_active
            };
            let fg = if *primary {
                theme.btn_primary_text
            } else {
                theme.btn_text
            };
            let el_id = SharedString::from(format!("{path}_btn_{id}"));
            let selector = format!("plugin_ui_btn_{id}");
            let action_name = action_id.clone().unwrap_or_else(|| id.clone());
            let action_payload = payload.clone();
            let cb = Rc::clone(on_action);

            div()
                .id(ElementId::Name(el_id))
                .debug_selector(move || selector)
                .h(ControlHeight::MD)
                .px(Spacing::MD)
                .rounded(Radius::MD)
                .bg(bg)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .text_color(fg)
                .text_size(FontSize::SM)
                .font_weight(FontWeight::MEDIUM)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cb(
                        UiActionEvent {
                            action_id: action_name.clone(),
                            payload: action_payload.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(label.clone())
                .into_any_element()
        }
        UiNode::ListItem {
            id,
            title,
            subtitle,
            badge,
            action_id,
            payload,
        } => {
            let el_id = SharedString::from(format!("{path}_item_{id}"));
            let selector = format!("plugin_ui_item_{id}");
            let action_name = action_id.clone().unwrap_or_else(|| id.clone());
            let action_payload = payload.clone();
            let cb = Rc::clone(on_action);
            let hover_bg = theme.btn_hover;
            let active_bg = theme.btn_active;

            div()
                .id(ElementId::Name(el_id))
                .debug_selector(move || selector)
                .w_full()
                .px(Spacing::SM)
                .py(Spacing::XS)
                .rounded(Radius::MD)
                .bg(theme.bg_surface)
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .on_click(move |_, window, cx| {
                    cb(
                        UiActionEvent {
                            action_id: action_name.clone(),
                            payload: action_payload.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(Spacing::SM)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(FontSize::SM)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .child(title.clone()),
                        )
                        .when_some(badge.as_ref(), |this, b| {
                            this.child(
                                div()
                                    .flex_none()
                                    .px(Spacing::XS)
                                    .py(px(1.0))
                                    .rounded(Radius::SM)
                                    .bg(theme.bg_elevated)
                                    .text_size(FontSize::CAPTION)
                                    .text_color(theme.text_accent)
                                    .child(b.clone()),
                            )
                        }),
                )
                .when_some(subtitle.as_ref(), |this, sub| {
                    this.child(
                        div()
                            .w_full()
                            .text_size(FontSize::CAPTION)
                            .text_color(theme.text_muted)
                            .child(sub.clone()),
                    )
                })
                .into_any_element()
        }
    }
}
