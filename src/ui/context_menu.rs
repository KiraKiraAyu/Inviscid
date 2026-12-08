use std::rc::Rc;

use gpui::prelude::*;
use gpui::*;

use crate::theme::Theme;
use crate::ui::menu_item::MenuItem;
use crate::ui::tokens::{ControlHeight, Radius, Spacing};

pub const MENU_WIDTH: Pixels = px(220.0);
pub const ITEM_HEIGHT: Pixels = ControlHeight::MD;
pub const SEPARATOR_HEIGHT: Pixels = px(7.0);
pub const CONTAINER_PADDING: Pixels = Spacing::XS;
pub const CONTAINER_BORDER: Pixels = px(1.0);

pub type ContextMenuActionCallback<A> = Rc<dyn Fn(A, &mut Window, &mut App)>;

/// Computes the vertical height for a context menu with the given item and separator counts.
/// Keeps `CONTAINER_BORDER` in the legacy formula so existing metric assertions remain consistent.
pub fn calculate_menu_height(item_count: usize, separator_count: usize) -> Pixels {
    (CONTAINER_PADDING + CONTAINER_BORDER) * 2.0
        + ITEM_HEIGHT * (item_count as f32)
        + SEPARATOR_HEIGHT * (separator_count as f32)
}

/// Computes window-space context menu coordinates clamped within `safe_bounds` (in window coordinates).
pub fn compute_window_context_menu_coords(
    click_pos: Point<Pixels>,
    safe_bounds: Bounds<Pixels>,
    menu_height: Pixels,
) -> Point<Pixels> {
    let safe_top = safe_bounds.origin.y;
    let safe_bottom = (safe_bounds.origin.y + safe_bounds.size.height - Spacing::XS).max(safe_top);
    let safe_left = safe_bounds.origin.x;
    let safe_right = (safe_bounds.origin.x + safe_bounds.size.width - Spacing::SM).max(safe_left);

    let win_y = if click_pos.y + menu_height > safe_bottom {
        (click_pos.y - menu_height).max(safe_top)
    } else {
        click_pos.y.max(safe_top)
    };
    let max_win_y = (safe_bottom - menu_height).max(safe_top);
    let win_y = win_y.clamp(safe_top, max_win_y);

    let max_win_x = (safe_right - MENU_WIDTH).max(safe_left);
    let win_x = click_pos.x.clamp(safe_left, max_win_x);

    point(win_x, win_y)
}

/// Computes local context menu coordinates clamped within `safe_bounds` (in window coordinates),
/// subtracting `horizontal_offset` (such as a visible sidebar width) when converting to container-local X.
pub fn compute_context_menu_coords(
    click_pos: Point<Pixels>,
    safe_bounds: Bounds<Pixels>,
    horizontal_offset: Pixels,
    menu_height: Pixels,
) -> Point<Pixels> {
    let win_coords = compute_window_context_menu_coords(click_pos, safe_bounds, menu_height);
    let left = (win_coords.x - horizontal_offset - safe_bounds.origin.x).max(Spacing::NONE);
    let top = win_coords.y - safe_bounds.origin.y;

    point(left, top)
}

fn is_wide_char(ch: char) -> bool {
    let code = ch as u32;
    (0x1100..=0x11FF).contains(&code)
        || (0x2E80..=0x9FFF).contains(&code)
        || (0xAC00..=0xD7AF).contains(&code)
        || (0xF900..=0xFAFF).contains(&code)
        || (0xFE10..=0xFE6F).contains(&code)
        || (0xFF00..=0xFF60).contains(&code)
        || (0x20000..=0x2FA1F).contains(&code)
}

/// Estimates extra vertical height beyond `ITEM_HEIGHT` when a wrapped label exceeds one line inside `MENU_WIDTH`.
fn estimate_wrapped_item_extra_height(label: &str, shortcut: &str) -> Pixels {
    let trimmed_label = label.trim();
    if trimmed_label.is_empty() {
        return px(0.0);
    }

    let item_inner_width = f32::from(MENU_WIDTH - CONTAINER_PADDING * 2.0 - Spacing::MDS * 2.0);
    let trimmed_shortcut = shortcut.trim();
    let shortcut_reserve = if trimmed_shortcut.is_empty() {
        0.0
    } else {
        f32::from(Spacing::SM) + (trimmed_shortcut.chars().count() as f32) * 7.0
    };
    let available_label_width = (item_inner_width - shortcut_reserve).max(40.0);

    let estimated_label_width: f32 = trimmed_label
        .chars()
        .map(|ch| if is_wide_char(ch) { 13.5 } else { 7.5 })
        .sum();

    let estimated_lines = (estimated_label_width / available_label_width)
        .ceil()
        .max(1.0) as usize;
    if estimated_lines <= 1 {
        return px(0.0);
    }

    let wrapped_height = Spacing::XXS * 2.0 + px(18.0) * (estimated_lines as f32);
    (wrapped_height - ITEM_HEIGHT).max(px(0.0))
}

struct ActionItemSpec<'a, A: Copy + 'static> {
    id: &'static str,
    label: SharedString,
    debug_selector: Option<SharedString>,
    shortcut: String,
    action: A,
    disabled: bool,
    on_action: &'a ContextMenuActionCallback<A>,
}

#[derive(Default)]
pub struct ContextMenuBuilder {
    items: Vec<AnyElement>,
    item_count: usize,
    separator_count: usize,
    wrapped_extra_height: Pixels,
}

impl ContextMenuBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn item(mut self, item: impl IntoElement) -> Self {
        self.items.push(item.into_any_element());
        self.item_count += 1;
        self
    }

    fn push_action_item<A: Copy + 'static>(mut self, spec: ActionItemSpec<'_, A>) -> Self {
        self.wrapped_extra_height +=
            estimate_wrapped_item_extra_height(spec.label.as_ref(), &spec.shortcut);
        let on_act = spec.on_action.clone();
        let action = spec.action;
        let disabled = spec.disabled;
        let mut item = MenuItem::new(spec.id, spec.label)
            .shortcut(spec.shortcut)
            .disabled(disabled)
            .wrap_label(true)
            .on_click(move |_, window, cx| {
                if !disabled {
                    (on_act)(action, window, cx);
                }
            });
        if let Some(selector) = spec.debug_selector {
            item = item.debug_selector(selector);
        }
        self.item(item)
    }

    pub fn action_item<A: Copy + 'static>(
        self,
        id: &'static str,
        label: impl Into<SharedString>,
        shortcut: String,
        action: A,
        disabled: bool,
        on_action: &ContextMenuActionCallback<A>,
    ) -> Self {
        self.push_action_item(ActionItemSpec {
            id,
            label: label.into(),
            debug_selector: None,
            shortcut,
            action,
            disabled,
            on_action,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn action_item_with_selector<A: Copy + 'static>(
        self,
        id: &'static str,
        label: impl Into<SharedString>,
        debug_selector: impl Into<SharedString>,
        shortcut: String,
        action: A,
        disabled: bool,
        on_action: &ContextMenuActionCallback<A>,
    ) -> Self {
        self.push_action_item(ActionItemSpec {
            id,
            label: label.into(),
            debug_selector: Some(debug_selector.into()),
            shortcut,
            action,
            disabled,
            on_action,
        })
    }

    pub fn separator(mut self, border_subtle: Hsla) -> Self {
        self.items
            .push(render_separator(border_subtle).into_any_element());
        self.separator_count += 1;
        self
    }

    pub fn menu_height(&self) -> Pixels {
        calculate_menu_height(self.item_count, self.separator_count) + self.wrapped_extra_height
    }

    pub fn build(self) -> (Vec<AnyElement>, Pixels) {
        let height = self.menu_height();
        (self.items, height)
    }

    pub fn into_element(
        self,
        id: &'static str,
        click_pos: Point<Pixels>,
        safe_bounds: Bounds<Pixels>,
        horizontal_offset: Pixels,
        theme: &Theme,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let (items, menu_h) = self.build();
        let estimated_coords =
            compute_context_menu_coords(click_pos, safe_bounds, horizontal_offset, menu_h);
        let menu_div = build_menu_container(id, items, theme, on_close)
            .debug_selector(move || id.to_string())
            .absolute()
            .top(estimated_coords.y)
            .left(estimated_coords.x);

        ClampedMenuContainer::local(
            menu_div,
            click_pos,
            safe_bounds,
            horizontal_offset,
            estimated_coords,
        )
    }

    /// Renders this context menu positioned directly in window coordinates using `deferred(anchored())`,
    /// independent of the parent container's origin, scroll offset, or overflow clipping.
    pub fn into_anchored_element(
        self,
        id: impl Into<ElementId>,
        debug_selector: impl Into<SharedString>,
        click_pos: Point<Pixels>,
        safe_bounds: Bounds<Pixels>,
        theme: &Theme,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Deferred {
        let (items, menu_h) = self.build();
        let coords = compute_window_context_menu_coords(click_pos, safe_bounds, menu_h);
        let debug_selector = debug_selector.into();
        let menu_div = build_menu_container(id, items, theme, on_close)
            .debug_selector(move || debug_selector.to_string());

        deferred(anchored().position(coords).snap_to_window().child(
            ClampedMenuContainer::anchored(menu_div, click_pos, safe_bounds),
        ))
    }
}

fn build_menu_container(
    id: impl Into<ElementId>,
    items: Vec<AnyElement>,
    theme: &Theme,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .w(MENU_WIDTH)
        .p(CONTAINER_PADDING)
        .bg(theme.bg_elevated)
        .rounded(Radius::LG)
        .shadow_lg()
        .flex()
        .flex_col()
        .on_mouse_down_out(move |_, window, cx| {
            on_close(window, cx);
        })
        .children(items)
}

enum MenuClampMode {
    Anchored,
    Local {
        estimated_coords: Point<Pixels>,
        horizontal_offset: Pixels,
    },
}

/// Clamps a rendered context menu against `safe_bounds` during prepaint using its actual laid-out height,
/// ensuring wrapped labels never overflow `safe_bottom` even when runtime font metrics differ from estimates.
struct ClampedMenuContainer {
    child: AnyElement,
    click_pos: Point<Pixels>,
    safe_bounds: Bounds<Pixels>,
    mode: MenuClampMode,
}

impl ClampedMenuContainer {
    fn anchored(
        child: impl IntoElement,
        click_pos: Point<Pixels>,
        safe_bounds: Bounds<Pixels>,
    ) -> Self {
        Self {
            child: child.into_any_element(),
            click_pos,
            safe_bounds,
            mode: MenuClampMode::Anchored,
        }
    }

    fn local(
        child: impl IntoElement,
        click_pos: Point<Pixels>,
        safe_bounds: Bounds<Pixels>,
        horizontal_offset: Pixels,
        estimated_coords: Point<Pixels>,
    ) -> Self {
        Self {
            child: child.into_any_element(),
            click_pos,
            safe_bounds,
            mode: MenuClampMode::Local {
                estimated_coords,
                horizontal_offset,
            },
        }
    }
}

impl Element for ClampedMenuContainer {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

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
        let child_layout_id = self.child.request_layout(window, cx);
        (child_layout_id, child_layout_id)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child_layout_id: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let child_bounds = window.layout_bounds(*child_layout_id);
        let actual_height = child_bounds.size.height;
        let offset = match self.mode {
            MenuClampMode::Anchored => {
                let target_win = compute_window_context_menu_coords(
                    self.click_pos,
                    self.safe_bounds,
                    actual_height,
                );
                target_win - child_bounds.origin
            }
            MenuClampMode::Local {
                estimated_coords,
                horizontal_offset,
            } => {
                let target_local = compute_context_menu_coords(
                    self.click_pos,
                    self.safe_bounds,
                    horizontal_offset,
                    actual_height,
                );
                target_local - estimated_coords
            }
        };

        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

impl IntoElement for ClampedMenuContainer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn render_separator(border_subtle: Hsla) -> impl IntoElement {
    div().w_full().h(px(1.0)).my(px(3.0)).bg(border_subtle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use std::cell::RefCell;

    #[test]
    fn test_compute_context_menu_coords_alignment_and_offset() {
        let safe_bounds = Bounds {
            origin: point(px(0.0), px(34.0)),
            size: size(px(1000.0), px(734.0)),
        };
        let menu_h = calculate_menu_height(12, 4);

        // Upper click without horizontal offset: opens downward
        let upper_click = point(px(80.0), px(150.0));
        let upper_coords = compute_context_menu_coords(upper_click, safe_bounds, px(0.0), menu_h);
        assert_eq!(upper_coords.x, px(80.0));
        assert_eq!(upper_coords.y, px(150.0) - px(34.0));

        // Lower click: flips upward so bottom aligns with mouse click
        let lower_click = point(px(80.0), px(700.0));
        let lower_coords = compute_context_menu_coords(lower_click, safe_bounds, px(0.0), menu_h);
        assert_eq!(lower_coords.x, px(80.0));
        assert_eq!(lower_coords.y, px(700.0) - menu_h - px(34.0));
        assert_eq!(px(34.0) + lower_coords.y + menu_h, lower_click.y);

        // Click near/below safe_bottom still clamps so menu bottom does not exceed safe_bottom
        let safe_bottom = safe_bounds.origin.y + safe_bounds.size.height - Spacing::XS;
        let bottom_edge_click = point(px(80.0), safe_bottom + px(20.0));
        let clamped_win =
            compute_window_context_menu_coords(bottom_edge_click, safe_bounds, menu_h);
        assert!(clamped_win.y + menu_h <= safe_bottom);

        // Right-edge clamping without offset
        let right_click = point(px(990.0), px(150.0));
        let right_coords = compute_context_menu_coords(right_click, safe_bounds, px(0.0), menu_h);
        assert_eq!(right_coords.x, px(772.0));

        // With sidebar horizontal offset (240px)
        let sidebar_width = px(240.0);
        let tab_click = point(px(350.0), px(50.0));
        let tab_coords = compute_context_menu_coords(tab_click, safe_bounds, sidebar_width, menu_h);
        assert_eq!(tab_coords.x, px(350.0) - sidebar_width);
        assert_eq!(tab_coords.y, px(50.0) - px(34.0));
    }

    #[test]
    fn test_context_menu_builder_tracks_counts_and_height() {
        let (items, height) = ContextMenuBuilder::new()
            .item(div())
            .item(div())
            .separator(hsla(0.0, 0.0, 0.0, 1.0))
            .item(div())
            .build();

        assert_eq!(items.len(), 4);
        assert_eq!(height, calculate_menu_height(3, 1));
    }

    #[test]
    fn test_context_menu_builder_estimates_wrapped_height() {
        let on_action: ContextMenuActionCallback<()> = Rc::new(|_, _, _| {});
        let short_h = ContextMenuBuilder::new()
            .action_item("short", "Copy", String::new(), (), false, &on_action)
            .menu_height();
        assert_eq!(short_h, calculate_menu_height(1, 0));

        let wrapped_h = ContextMenuBuilder::new()
            .action_item(
                "long",
                "Open Containing Folder as Workspace",
                String::new(),
                (),
                false,
                &on_action,
            )
            .menu_height();
        assert!(
            wrapped_h > calculate_menu_height(1, 0),
            "wrapped label should increase estimated height: {:?}",
            wrapped_h
        );

        let wrapped_with_shortcut_h = ContextMenuBuilder::new()
            .action_item(
                "long_sc",
                "Open Containing Folder as Workspace",
                "Cmd+Shift+O".to_string(),
                (),
                false,
                &on_action,
            )
            .menu_height();
        assert!(
            wrapped_with_shortcut_h >= wrapped_h,
            "shortcut reduces available label width and should estimate at least as tall: {:?} vs {:?}",
            wrapped_with_shortcut_h,
            wrapped_h
        );
    }

    #[gpui::test]
    fn test_wrapped_context_menu_item_grows_vertically_without_overflowing_menu_width(
        cx: &mut TestAppContext,
    ) {
        struct MenuHarness;
        impl Render for MenuHarness {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let on_action: ContextMenuActionCallback<()> = Rc::new(|_, _, _| {});
                let safe_bounds = window.bounds();
                div().size_full().child(
                    ContextMenuBuilder::new()
                        .action_item_with_selector(
                            "short_item",
                            "Copy",
                            "test_cm_short",
                            String::new(),
                            (),
                            false,
                            &on_action,
                        )
                        .action_item_with_selector(
                            "long_item",
                            "Open Containing Folder as Workspace",
                            "test_cm_long",
                            String::new(),
                            (),
                            false,
                            &on_action,
                        )
                        .action_item_with_selector(
                            "long_shortcut_item",
                            "Open Containing Folder as Workspace",
                            "test_cm_long_shortcut",
                            "Cmd+Shift+O".to_string(),
                            (),
                            false,
                            &on_action,
                        )
                        .into_anchored_element(
                            "test_cm",
                            "test_cm",
                            point(px(40.0), px(40.0)),
                            safe_bounds,
                            &crate::theme::DEFAULT_THEME,
                            |_, _| {},
                        ),
                )
            }
        }

        let (_view, cx) = cx.add_window_view(|_, _| MenuHarness);
        cx.run_until_parked();
        let short_bounds = cx.debug_bounds("test_cm_short").expect("short item bounds");
        let long_bounds = cx.debug_bounds("test_cm_long").expect("long item bounds");
        let long_sc_bounds = cx
            .debug_bounds("test_cm_long_shortcut")
            .expect("long shortcut item bounds");
        assert_eq!(short_bounds.size.height, ITEM_HEIGHT);
        assert!(
            long_bounds.size.height > ITEM_HEIGHT,
            "long label should wrap onto multiple lines instead of clipping: {:?}",
            long_bounds
        );
        assert!(long_bounds.size.width <= MENU_WIDTH);
        assert!(
            long_sc_bounds.size.height >= long_bounds.size.height,
            "wrapped item with shortcut should also wrap cleanly: {:?}",
            long_sc_bounds
        );
        assert!(long_sc_bounds.size.width <= MENU_WIDTH);
    }

    #[gpui::test]
    fn test_wrapped_anchored_menu_clamps_and_flips_at_bottom_edge(cx: &mut TestAppContext) {
        struct AnchoredBottomHarness {
            click_pos: Point<Pixels>,
        }
        impl Render for AnchoredBottomHarness {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let on_action: ContextMenuActionCallback<()> = Rc::new(|_, _, _| {});
                let win_bounds = window.bounds();
                // Simulate TitleBar (34px) at top and StatusBar (24px) at bottom inside the window.
                let safe_bounds = Bounds {
                    origin: point(px(0.0), px(34.0)),
                    size: size(
                        win_bounds.size.width,
                        (win_bounds.size.height - px(34.0) - px(24.0)).max(px(0.0)),
                    ),
                };
                div().size_full().child(
                    ContextMenuBuilder::new()
                        .action_item(
                            "w1",
                            "Open Containing Folder as Workspace In New Window",
                            "Cmd+Shift+O".to_string(),
                            (),
                            false,
                            &on_action,
                        )
                        .action_item(
                            "w2",
                            "Reveal Current Document Folder as Workspace",
                            String::new(),
                            (),
                            false,
                            &on_action,
                        )
                        .action_item(
                            "w3",
                            "Close Other Unmodified Tabs Outside Folder",
                            String::new(),
                            (),
                            false,
                            &on_action,
                        )
                        .into_anchored_element(
                            "anchored_bottom_cm",
                            "anchored_bottom_cm",
                            self.click_pos,
                            safe_bounds,
                            &crate::theme::DEFAULT_THEME,
                            |_, _| {},
                        ),
                )
            }
        }

        let (view, cx) = cx.add_window_view(|_, _| AnchoredBottomHarness {
            click_pos: point(px(40.0), px(40.0)),
        });
        cx.run_until_parked();

        let (win_bounds, menu_h) =
            cx.update(|window, _| (window.bounds(), window.bounds().size.height.min(px(1000.0))));
        let _ = menu_h;
        let menu_bounds = cx
            .debug_bounds("anchored_bottom_cm")
            .expect("anchored menu bounds");
        let safe_top = px(34.0);
        let safe_bottom = win_bounds.size.height - px(24.0) - Spacing::XS;

        // 1. Click near where a downward open would just brush or cross safe_bottom
        let downward_borderline_y = safe_bottom - menu_bounds.size.height + px(20.0);
        view.update(cx, |this, cx| {
            this.click_pos = point(px(80.0), downward_borderline_y);
            cx.notify();
        });
        cx.run_until_parked();
        let bounds_down_clamp = cx
            .debug_bounds("anchored_bottom_cm")
            .expect("anchored menu bounds after downward borderline click");
        assert!(
            bounds_down_clamp.top() >= safe_top,
            "menu top {:?} < safe_top {:?}",
            bounds_down_clamp.top(),
            safe_top
        );
        assert!(
            bounds_down_clamp.bottom() <= safe_bottom,
            "menu bottom {:?} overflowed safe_bottom {:?}",
            bounds_down_clamp.bottom(),
            safe_bottom
        );

        // 2. Click directly on/past safe_bottom so menu flips upward and clamps
        view.update(cx, |this, cx| {
            this.click_pos = point(px(80.0), safe_bottom + px(12.0));
            cx.notify();
        });
        cx.run_until_parked();
        let bounds_flip = cx
            .debug_bounds("anchored_bottom_cm")
            .expect("anchored menu bounds after bottom-edge flip");
        assert!(bounds_flip.top() >= safe_top);
        assert!(
            bounds_flip.bottom() <= safe_bottom,
            "flipped anchored menu bottom {:?} overflowed safe_bottom {:?}",
            bounds_flip.bottom(),
            safe_bottom
        );
    }

    #[gpui::test]
    fn test_wrapped_local_into_element_clamps_and_flips_at_bottom_edge(cx: &mut TestAppContext) {
        struct LocalBottomHarness {
            click_pos: Point<Pixels>,
        }
        impl Render for LocalBottomHarness {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let on_action: ContextMenuActionCallback<()> = Rc::new(|_, _, _| {});
                let win_bounds = window.bounds();
                let titlebar_h = px(34.0);
                let statusbar_h = px(24.0);
                let sidebar_w = px(200.0);
                let safe_bounds = Bounds {
                    origin: point(px(0.0), titlebar_h),
                    size: size(
                        win_bounds.size.width,
                        (win_bounds.size.height - titlebar_h - statusbar_h).max(px(0.0)),
                    ),
                };

                // Simulate TabBar container positioned at (sidebar_w, titlebar_h).
                div().size_full().pt(titlebar_h).pl(sidebar_w).child(
                    div().relative().size_full().child(deferred(
                        ContextMenuBuilder::new()
                            .action_item(
                                "lw1",
                                "Open Containing Folder as Workspace In New Window",
                                "Cmd+Shift+O".to_string(),
                                (),
                                false,
                                &on_action,
                            )
                            .action_item(
                                "lw2",
                                "Reveal Current Document Folder as Workspace",
                                String::new(),
                                (),
                                false,
                                &on_action,
                            )
                            .action_item(
                                "lw3",
                                "Close Other Unmodified Tabs Outside Folder",
                                String::new(),
                                (),
                                false,
                                &on_action,
                            )
                            .into_element(
                                "local_bottom_cm",
                                self.click_pos,
                                safe_bounds,
                                sidebar_w,
                                &crate::theme::DEFAULT_THEME,
                                |_, _| {},
                            ),
                    )),
                )
            }
        }

        let (view, cx) = cx.add_window_view(|_, _| LocalBottomHarness {
            click_pos: point(px(260.0), px(60.0)),
        });
        cx.run_until_parked();

        let win_bounds = cx.update(|window, _| window.bounds());
        let safe_top = px(34.0);
        let safe_bottom = win_bounds.size.height - px(24.0) - Spacing::XS;
        let initial_bounds = cx
            .debug_bounds("local_bottom_cm")
            .expect("initial local menu bounds");

        // 1. Borderline downward click that would overflow safe_bottom without clamping/flipping
        let borderline_y = safe_bottom - initial_bounds.size.height + px(18.0);
        view.update(cx, |this, cx| {
            this.click_pos = point(px(260.0), borderline_y);
            cx.notify();
        });
        cx.run_until_parked();
        let bounds_down = cx
            .debug_bounds("local_bottom_cm")
            .expect("local menu bounds after borderline click");
        assert!(bounds_down.top() >= safe_top);
        assert!(
            bounds_down.bottom() <= safe_bottom,
            "local menu bottom {:?} overflowed safe_bottom {:?}",
            bounds_down.bottom(),
            safe_bottom
        );

        // 2. Click past safe_bottom: flips upward and clamps inside safe_bounds
        view.update(cx, |this, cx| {
            this.click_pos = point(px(260.0), safe_bottom + px(12.0));
            cx.notify();
        });
        cx.run_until_parked();
        let bounds_flip = cx
            .debug_bounds("local_bottom_cm")
            .expect("local menu bounds after bottom-edge flip");
        assert!(bounds_flip.top() >= safe_top);
        assert!(
            bounds_flip.bottom() <= safe_bottom,
            "flipped local menu bottom {:?} overflowed safe_bottom {:?}",
            bounds_flip.bottom(),
            safe_bottom
        );
        assert!(bounds_flip.left() >= px(200.0));
    }

    #[gpui::test]
    fn test_wrapped_context_menu_item_click_hit_testing(cx: &mut TestAppContext) {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum TestAction {
            Anchored,
            Local,
            Disabled,
        }

        struct HitTestHarness {
            use_anchored: bool,
            fired: Rc<RefCell<Vec<TestAction>>>,
        }
        impl Render for HitTestHarness {
            fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                let fired = self.fired.clone();
                let on_action: ContextMenuActionCallback<TestAction> =
                    Rc::new(move |action, _, _| {
                        fired.borrow_mut().push(action);
                    });
                let win_bounds = window.bounds();
                let safe_bounds = Bounds {
                    origin: point(px(0.0), px(34.0)),
                    size: size(
                        win_bounds.size.width,
                        (win_bounds.size.height - px(34.0) - px(24.0)).max(px(0.0)),
                    ),
                };
                let click_pos = point(px(120.0), win_bounds.size.height - px(28.0));

                let builder = ContextMenuBuilder::new()
                    .action_item_with_selector(
                        "wrapped_disabled",
                        "Disabled Long Wrapped Context Menu Action Label",
                        "test_wrapped_disabled",
                        String::new(),
                        TestAction::Disabled,
                        true,
                        &on_action,
                    )
                    .action_item_with_selector(
                        "wrapped_enabled",
                        "Open Containing Folder as Workspace With Shortcut",
                        "test_wrapped_enabled",
                        "Cmd+Shift+O".to_string(),
                        if self.use_anchored {
                            TestAction::Anchored
                        } else {
                            TestAction::Local
                        },
                        false,
                        &on_action,
                    );

                if self.use_anchored {
                    div().size_full().child(builder.into_anchored_element(
                        "hit_test_anchored",
                        "hit_test_anchored",
                        click_pos,
                        safe_bounds,
                        &crate::theme::DEFAULT_THEME,
                        |_, _| {},
                    ))
                } else {
                    div()
                        .size_full()
                        .pt(px(34.0))
                        .child(
                            div()
                                .relative()
                                .size_full()
                                .child(deferred(builder.into_element(
                                    "hit_test_local",
                                    click_pos,
                                    safe_bounds,
                                    px(0.0),
                                    &crate::theme::DEFAULT_THEME,
                                    |_, _| {},
                                ))),
                        )
                }
            }
        }

        let fired = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|_, _| HitTestHarness {
            use_anchored: true,
            fired: fired.clone(),
        });
        cx.run_until_parked();

        // Click disabled wrapped item: should not fire
        let disabled_bounds = cx
            .debug_bounds("test_wrapped_disabled")
            .expect("disabled wrapped item bounds");
        cx.simulate_click(disabled_bounds.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(fired.borrow().is_empty());

        // Click lower wrapped region of enabled anchored wrapped item: must hit-test accurately after clamping
        let anchored_bounds = cx
            .debug_bounds("test_wrapped_enabled")
            .expect("enabled anchored wrapped item bounds");
        assert!(anchored_bounds.size.height > ITEM_HEIGHT);
        let lower_hit_point = point(
            anchored_bounds.center().x,
            anchored_bounds.bottom() - px(6.0),
        );
        cx.simulate_click(lower_hit_point, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(*fired.borrow(), vec![TestAction::Anchored]);

        // Switch to local into_element mode and verify hit-testing on the flipped/clamped wrapped item
        view.update(cx, |this, cx| {
            this.use_anchored = false;
            cx.notify();
        });
        cx.run_until_parked();
        let local_bounds = cx
            .debug_bounds("test_wrapped_enabled")
            .expect("enabled local wrapped item bounds");
        assert!(local_bounds.size.height > ITEM_HEIGHT);
        let local_hit_point = point(local_bounds.center().x, local_bounds.bottom() - px(6.0));
        cx.simulate_click(local_hit_point, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            *fired.borrow(),
            vec![TestAction::Anchored, TestAction::Local]
        );
    }
}
