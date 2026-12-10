//! Corner geometry shared by the editor canvas and the active tab.
//!
//! The canvas and the active tab are drawn by different views (`Workspace` and `TabBar`), but
//! they must agree on every corner or a seam shows where they meet. Both read their corners from
//! [`EditorChrome`] so the rules live in one place:
//!
//! - With rounding disabled, every corner is square and the tab's concave fillets are hidden.
//! - By default (`edge_rounded == false`), a canvas edge rounds only when a docked panel sits
//!   beside it; when `edge_rounded == true`, undocked edges round as well.
//! - A canvas top corner squares off when the active tab is flush with it, so the tab flows
//!   straight into the canvas.
//! - An active tab top corner squares off when the tab is flush with an unrounded window edge.

use gpui::{Pixels, px};

use crate::ui::Radius;

/// Which sides of the editor column have a docked panel next to them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DockedEdges {
    pub left: bool,
    pub right: bool,
}

/// Corner radii for a rectangle, clockwise from top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corners {
    pub top_left: Pixels,
    pub top_right: Pixels,
    pub bottom_right: Pixels,
    pub bottom_left: Pixels,
}

/// Top corners of the active tab and whether its concave fillets are painted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveTabCorners {
    pub top_left: Pixels,
    pub top_right: Pixels,
    pub left_fillet: bool,
    pub right_fillet: bool,
}

/// Inputs that decide the editor chrome corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorChrome {
    /// The user preference `editor_rounded_corners`.
    pub rounded: bool,
    /// The user preference `editor_edge_rounded_corners` (only applies when `rounded` is true).
    pub edge_rounded: bool,
    pub docked: DockedEdges,
    /// `(left, right)`: whether the active tab touches each edge of the tab viewport.
    pub tab_flush: (bool, bool),
}

impl EditorChrome {
    pub fn from_app(docked: DockedEdges, tab_flush: (bool, bool), cx: &gpui::App) -> Self {
        let (rounded, edge_rounded) = cx
            .try_global::<crate::config::AppConfig>()
            .map_or((true, false), |cfg| {
                (cfg.editor_rounded_corners, cfg.editor_edge_rounded_corners)
            });
        Self {
            rounded,
            edge_rounded,
            docked,
            tab_flush,
        }
    }

    pub fn canvas_corners(self) -> Corners {
        let radius = |round: bool| {
            if self.rounded && round {
                Radius::CANVAS
            } else {
                px(0.0)
            }
        };
        let (flush_left, flush_right) = self.tab_flush;
        let round_left = self.docked.left || self.edge_rounded;
        let round_right = self.docked.right || self.edge_rounded;
        Corners {
            top_left: radius(round_left && !flush_left),
            top_right: radius(round_right && !flush_right),
            bottom_right: radius(round_right),
            bottom_left: radius(round_left),
        }
    }

    pub fn active_tab_corners(self) -> ActiveTabCorners {
        let radius = |round: bool| {
            if self.rounded && round {
                Radius::TAB
            } else {
                px(0.0)
            }
        };
        let (flush_left, flush_right) = self.tab_flush;
        let round_left = self.docked.left || self.edge_rounded;
        let round_right = self.docked.right || self.edge_rounded;
        ActiveTabCorners {
            top_left: radius(round_left || !flush_left),
            top_right: radius(round_right || !flush_right),
            left_fillet: self.rounded && !flush_left,
            right_fillet: self.rounded && !flush_right,
        }
    }

    pub fn inactive_tab_radius(self) -> Pixels {
        if self.rounded {
            Radius::LG
        } else {
            Radius::NONE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chrome(
        rounded: bool,
        edge_rounded: bool,
        left: bool,
        right: bool,
        flush: (bool, bool),
    ) -> EditorChrome {
        EditorChrome {
            rounded,
            edge_rounded,
            docked: DockedEdges { left, right },
            tab_flush: flush,
        }
    }

    #[test]
    fn disabled_rounding_squares_every_corner_and_hides_fillets() {
        let c = chrome(false, true, true, true, (false, false));
        let canvas = c.canvas_corners();
        assert_eq!(canvas.top_left, px(0.0));
        assert_eq!(canvas.top_right, px(0.0));
        assert_eq!(canvas.bottom_right, px(0.0));
        assert_eq!(canvas.bottom_left, px(0.0));
        let tab = c.active_tab_corners();
        assert_eq!(tab.top_left, px(0.0));
        assert_eq!(tab.top_right, px(0.0));
        assert!(!tab.left_fillet && !tab.right_fillet);
        assert_eq!(c.inactive_tab_radius(), px(0.0));
        assert_eq!(
            chrome(true, false, false, false, (false, false)).inactive_tab_radius(),
            Radius::LG
        );
    }

    #[test]
    fn canvas_rounds_only_beside_docked_panels_when_edge_rounding_is_off() {
        let canvas = chrome(true, false, true, false, (false, false)).canvas_corners();
        assert_eq!(canvas.top_left, Radius::CANVAS);
        assert_eq!(canvas.bottom_left, Radius::CANVAS);
        assert_eq!(canvas.top_right, px(0.0));
        assert_eq!(canvas.bottom_right, px(0.0));
    }

    #[test]
    fn flush_tab_squares_the_canvas_top_corner_it_touches() {
        let canvas = chrome(true, false, true, true, (true, false)).canvas_corners();
        assert_eq!(canvas.top_left, px(0.0));
        assert_eq!(canvas.bottom_left, Radius::CANVAS);
        assert_eq!(canvas.top_right, Radius::CANVAS);
    }

    #[test]
    fn flush_tab_at_an_undocked_window_edge_is_square_unless_edge_rounded() {
        let tab = chrome(true, false, false, true, (true, true)).active_tab_corners();
        assert_eq!(tab.top_left, px(0.0));
        assert_eq!(tab.top_right, Radius::TAB);
        assert!(!tab.left_fillet && !tab.right_fillet);

        // Away from the edge the tab keeps its rounding and fillet even with no panel docked.
        let tab = chrome(true, false, false, false, (false, false)).active_tab_corners();
        assert_eq!(tab.top_left, Radius::TAB);
        assert!(tab.left_fillet);
    }

    #[test]
    fn edge_rounding_rounds_undocked_canvas_and_flush_tab_when_rounding_is_enabled() {
        let c = chrome(true, true, false, false, (true, false));
        let canvas = c.canvas_corners();
        assert_eq!(canvas.top_left, px(0.0));
        assert_eq!(canvas.bottom_left, Radius::CANVAS);
        assert_eq!(canvas.top_right, Radius::CANVAS);
        assert_eq!(canvas.bottom_right, Radius::CANVAS);

        let tab = c.active_tab_corners();
        assert_eq!(tab.top_left, Radius::TAB);
        assert_eq!(tab.top_right, Radius::TAB);
        assert!(!tab.left_fillet);
        assert!(tab.right_fillet);
    }
}
