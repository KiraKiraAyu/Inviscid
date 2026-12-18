use gpui::prelude::*;
use gpui::*;

use crate::theme::Theme;
use crate::ui::tokens::{FontSize, Radius, Spacing};

/// Inset applied evenly on all four sides of a docked panel's content.
pub const PANEL_PADDING: Pixels = Spacing::SM;

/// Fixed height of a standard row inside a docked sidebar list.
pub const ROW_HEIGHT: Pixels = px(26.0);

/// Section title. Expects to sit inside a panel padded by [`PANEL_PADDING`]; the extra
/// horizontal inset keeps the title text at `Spacing::MD` from the panel edge.
pub fn section_header(title: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
    div()
        .w_full()
        .flex_none()
        .px(Spacing::MD - PANEL_PADDING)
        .pb(Spacing::XS)
        .text_size(FontSize::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text_muted)
        .child(title.into())
}

pub fn row(indent: Pixels, theme: &Theme) -> Div {
    div()
        .h(ROW_HEIGHT)
        .w_full()
        .pl(indent)
        .pr(Spacing::SM)
        .rounded(Radius::LG)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .overflow_hidden()
        .cursor_pointer()
        .hover(|this| this.bg(theme.btn_hover.opacity(0.55)))
}

pub fn empty_state(message: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
    div()
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(message.into()),
        )
}

pub fn loading_state(id: impl Into<ElementId>, theme: &Theme) -> impl IntoElement {
    div()
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(crate::ui::render_loading_metaball_animation(
            id,
            theme.text_accent,
            px(32.0),
        ))
}
