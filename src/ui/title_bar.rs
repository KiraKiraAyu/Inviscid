use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point,
    RenderOnce, Styled, Window, WindowControlArea, div, point, px,
};

use crate::platform::{should_render_client_window_controls, titlebar_left_padding};
use crate::theme::ThemeManager;
use crate::ui::tokens::{ControlHeight, Spacing};
use crate::ui::window_controls::WindowControls;

/// Platform-aware window titlebar with left slot, center drag region, optional right slot,
/// and native or client-side window controls.
#[derive(IntoElement)]
pub struct WindowTitleBar {
    left: Option<AnyElement>,
    right: Option<AnyElement>,
    left_padding_override: Option<Pixels>,
}

impl WindowTitleBar {
    pub const HEIGHT: Pixels = ControlHeight::XL;
    /// Horizontal clearance reserved on macOS (windowed mode) for native traffic-light buttons.
    pub const MACOS_TRAFFIC_LIGHT_CLEARANCE: Pixels = px(78.0);
    /// Horizontal inset matching the top inset of a vertically centered `ControlHeight::MD` control.
    pub const LEADING_CONTROL_INSET: Pixels = px(6.0);

    /// Frame height of a native macOS traffic-light button.
    const TRAFFIC_LIGHT_SIZE: Pixels = px(14.0);
    /// Native traffic-light position that vertically centers the buttons within [`Self::HEIGHT`],
    /// so they line up with the controls rendered in the left slot. The close button uses the
    /// same inset from the left edge as from the top edge.
    pub fn traffic_light_position() -> Point<Pixels> {
        let inset = (Self::HEIGHT - Self::TRAFFIC_LIGHT_SIZE) / 2.0;
        point(inset, inset)
    }

    /// Returns the leading padding for the titlebar given the target OS and fullscreen state.
    pub fn left_padding_for(is_macos: bool, is_fullscreen: bool) -> Pixels {
        if is_macos && !is_fullscreen {
            Self::MACOS_TRAFFIC_LIGHT_CLEARANCE
        } else {
            Self::LEADING_CONTROL_INSET
        }
    }

    pub fn new() -> Self {
        Self {
            left: None,
            right: None,
            left_padding_override: None,
        }
    }

    pub fn left(mut self, el: impl IntoElement) -> Self {
        self.left = Some(el.into_any_element());
        self
    }

    pub fn right(mut self, el: impl IntoElement) -> Self {
        self.right = Some(el.into_any_element());
        self
    }

    /// Overrides the computed platform left padding (used by geometry tests).
    pub fn left_padding(mut self, padding: Pixels) -> Self {
        self.left_padding_override = Some(padding);
        self
    }
}

impl Default for WindowTitleBar {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderOnce for WindowTitleBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().theme();
        let show_controls = should_render_client_window_controls();
        let is_fullscreen = window.is_fullscreen() || window.is_simple_fullscreen();
        let left_padding = self
            .left_padding_override
            .unwrap_or_else(|| titlebar_left_padding(is_fullscreen));

        div()
            .id("window_titlebar")
            .occlude()
            .w_full()
            .h(Self::HEIGHT)
            .flex_none()
            .bg(theme.bg_app)
            .pl(left_padding)
            .flex()
            .flex_row()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .when_some(self.left, |this, left| {
                this.child(div().flex().flex_row().items_center().child(left))
            })
            .child(
                div()
                    .id("titlebar_center_drag")
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when_some(self.right, |this, right| {
                this.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .when(show_controls, |d| d.mr(Spacing::XS))
                        .when(!show_controls, |d| d.mr(Spacing::SM))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(right),
                )
            })
            .when(show_controls, |this| {
                this.child(WindowControls::new(Self::HEIGHT))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_lights_are_vertically_centered_in_titlebar() {
        let pos = WindowTitleBar::traffic_light_position();
        let bottom_gap = WindowTitleBar::HEIGHT - pos.y - WindowTitleBar::TRAFFIC_LIGHT_SIZE;
        assert_eq!(pos.y, bottom_gap);
        assert_eq!(pos.y, px(13.0));
    }

    #[test]
    fn close_button_left_inset_matches_top_inset() {
        let pos = WindowTitleBar::traffic_light_position();
        assert_eq!(pos.x, pos.y);
    }

    #[test]
    fn leading_control_inset_matches_vertical_centering_of_md_controls() {
        let top_inset = (WindowTitleBar::HEIGHT - ControlHeight::MD) / 2.0;
        assert_eq!(WindowTitleBar::LEADING_CONTROL_INSET, top_inset);
        assert_eq!(WindowTitleBar::LEADING_CONTROL_INSET, px(6.0));
    }

    #[test]
    fn macos_left_padding_clears_traffic_lights_windowed_and_matches_top_inset_fullscreen() {
        assert_eq!(WindowTitleBar::left_padding_for(true, false), px(78.0));
        assert_eq!(WindowTitleBar::left_padding_for(true, true), px(6.0));
        assert_eq!(WindowTitleBar::left_padding_for(false, false), px(6.0));
        assert_eq!(WindowTitleBar::left_padding_for(false, true), px(6.0));
    }
}
