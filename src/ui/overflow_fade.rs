use gpui::prelude::*;
use gpui::*;

/// Clips horizontal content inside a flexible container and paints a right-edge opacity fade
/// overlay only when the content's natural width overflows the container width.
pub struct OverflowFade {
    content: AnyElement,
    fade_bg: Hsla,
    fade_width: Pixels,
    hover_bg: Option<(SharedString, Hsla)>,
}

impl OverflowFade {
    pub fn new(content: impl IntoElement, fade_bg: Hsla, fade_width: Pixels) -> Self {
        Self {
            content: div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .child(content)
                .into_any_element(),
            fade_bg,
            fade_width,
            hover_bg: None,
        }
    }

    /// Updates the fade overlay's opaque end-stop color when the enclosing `group_name` is hovered.
    pub fn group_hover_bg(
        mut self,
        group_name: impl Into<SharedString>,
        hover_fade_bg: Hsla,
    ) -> Self {
        self.hover_bg = Some((group_name.into(), hover_fade_bg));
        self
    }

    #[inline]
    pub(crate) fn is_overflowing(content_width: Pixels, container_width: Pixels) -> bool {
        content_width > container_width + px(0.5)
    }
}

pub struct OverflowFadeElement {
    content: AnyElement,
    fade_overlay: AnyElement,
}

impl IntoElement for OverflowFade {
    type Element = OverflowFadeElement;

    fn into_element(self) -> Self::Element {
        let fade_bg = self.fade_bg;
        let fade_overlay = div()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(self.fade_width)
            .bg(linear_gradient(
                90.0,
                linear_color_stop(fade_bg.opacity(0.0), 0.0),
                linear_color_stop(fade_bg, 1.0),
            ))
            .when_some(self.hover_bg, |this, (group_name, hover_bg)| {
                this.group_hover(group_name, move |s| {
                    s.bg(linear_gradient(
                        90.0,
                        linear_color_stop(hover_bg.opacity(0.0), 0.0),
                        linear_color_stop(hover_bg, 1.0),
                    ))
                })
            })
            .into_any_element();

        OverflowFadeElement {
            content: self.content,
            fade_overlay,
        }
    }
}

impl Element for OverflowFadeElement {
    type RequestLayoutState = LayoutId;
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let content_layout_id = self.content.request_layout(window, cx);
        let overlay_layout_id = self.fade_overlay.request_layout(window, cx);

        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::Center),
            flex_grow: 1.0,
            flex_shrink: 1.0,
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            position: Position::Relative,
            ..Default::default()
        };
        style.min_size.width = px(0.0).into();

        let container_layout_id =
            window.request_layout(style, [content_layout_id, overlay_layout_id], cx);
        (container_layout_id, content_layout_id)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        content_layout_id: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let content_bounds = window.layout_bounds(*content_layout_id);
        let overflowing =
            OverflowFade::is_overflowing(content_bounds.size.width, bounds.size.width);

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.content.prepaint(window, cx);
            if overflowing {
                self.fade_overlay.prepaint(window, cx);
            }
        });

        overflowing
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _content_layout_id: &mut Self::RequestLayoutState,
        overflowing: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.content.paint(window, cx);
            if *overflowing {
                self.fade_overlay.paint(window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn test_is_overflowing_respects_subpixel_tolerance() {
        assert!(!OverflowFade::is_overflowing(px(100.0), px(120.0)));
        assert!(!OverflowFade::is_overflowing(px(100.0), px(100.0)));
        assert!(!OverflowFade::is_overflowing(px(100.4), px(100.0)));
        assert!(OverflowFade::is_overflowing(px(100.6), px(100.0)));
        assert!(OverflowFade::is_overflowing(px(180.0), px(120.0)));
    }

    #[gpui::test]
    fn test_overflow_fade_detects_overflow_in_layout(cx: &mut gpui::TestAppContext) {
        struct Probe {
            wide: bool,
        }

        impl Render for Probe {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let inner_w = if self.wide { px(240.0) } else { px(60.0) };
                div()
                    .w(px(120.0))
                    .h(px(24.0))
                    .flex()
                    .flex_row()
                    .child(OverflowFade::new(
                        div().w(inner_w).h(px(16.0)),
                        black(),
                        px(24.0),
                    ))
            }
        }

        let (view, cx) = cx.add_window_view(|window, _cx| {
            window.activate_window();
            Probe { wide: false }
        });
        cx.run_until_parked();

        view.update(cx, |p, cx| {
            p.wide = true;
            cx.notify();
        });
        cx.run_until_parked();
    }
}
