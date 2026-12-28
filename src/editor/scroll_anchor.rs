use super::Editor;
use crate::buffer::SourceLine;
use gpui::{Pixels, px};

const PRECISE_SCROLL_THRESHOLD: f64 = 16_000_000.0;
const OUTLINE_READING_PROBE_RATIO: f64 = 0.28;
const OUTLINE_READING_PROBE_MAX_OFFSET: f64 = 200.0;

#[inline]
pub(crate) fn compute_outline_probe_offset(
    scroll_from_top: f64,
    max_scroll_from_top: f64,
    viewport_height: f64,
) -> f64 {
    if max_scroll_from_top <= 0.5 || viewport_height <= 0.0 {
        return 0.0;
    }
    let scroll_from_top = scroll_from_top.clamp(0.0, max_scroll_from_top);
    let base_offset =
        (viewport_height * OUTLINE_READING_PROBE_RATIO).min(OUTLINE_READING_PROBE_MAX_OFFSET);
    let top_ramp = base_offset.max(1.0);
    let bottom_ramp = (viewport_height - base_offset).max(1.0);
    if max_scroll_from_top < top_ramp + bottom_ramp {
        return viewport_height * (scroll_from_top / max_scroll_from_top);
    }
    let dist_to_bottom = (max_scroll_from_top - scroll_from_top).max(0.0);
    if scroll_from_top < top_ramp {
        base_offset * (scroll_from_top / top_ramp)
    } else if dist_to_bottom < bottom_ramp {
        base_offset + (viewport_height - base_offset) * (1.0 - dist_to_bottom / bottom_ramp)
    } else {
        base_offset
    }
}

impl Editor {
    #[cfg(test)]
    pub(crate) fn first_visible_source_line(&self) -> Option<SourceLine> {
        self.layout_snapshot()
            .metrics
            .line_at_relative_y(self.scroll.anchor_line, self.scroll.current_scroll_top)
            .map(SourceLine::new)
    }

    /// Returns the source line at the upper reading-zone scroll-spy baseline,
    /// smoothly interpolating from the viewport top at `scroll = 0` to the
    /// viewport bottom near `max_scroll` so short opening/trailing sections
    /// highlight naturally.
    pub(crate) fn outline_active_source_line(&self) -> Option<SourceLine> {
        let layout = self.layout_snapshot();
        let effective_scroll_top =
            self.scroll.current_scroll_top + self.layout_scroll_adjustment.get();
        let origin_y = self.scroll_origin_y();
        let scroll_from_top = (f64::from(f32::from(effective_scroll_top)) + origin_y).max(0.0);
        let max_scroll_from_top =
            (f64::from(f32::from(self.get_max_scroll_top())) + origin_y).max(0.0);
        let viewport_h = f64::from(f32::from(self.viewport_height())).max(0.0);
        let probe_offset =
            compute_outline_probe_offset(scroll_from_top, max_scroll_from_top, viewport_h);
        layout
            .metrics
            .line_at_relative_y(
                self.scroll.anchor_line,
                effective_scroll_top + px(probe_offset as f32),
            )
            .map(SourceLine::new)
    }

    pub(super) fn rebase_scroll(&mut self) {
        let cached = self.layout_cache.borrow();
        let metrics = &cached.metrics;
        if metrics.is_empty()
            || (self.scroll.anchor_line.is_none()
                && metrics.total_height_precise() < PRECISE_SCROLL_THRESHOLD)
        {
            return;
        }
        let old_origin = self.scroll.anchor_line;
        let line = metrics
            .line_at_relative_y(old_origin, self.scroll.current_scroll_top)
            .unwrap();
        let delta = -metrics.top_relative(line, old_origin).unwrap();
        self.scroll.physics.compensate_layout(delta);
        self.scroll.anchor_line = Some(line);
        self.scroll.physics.min_scroll_top = px(-metrics.top_precise(line).unwrap() as f32);
        if let Some(start) = self.scroll.scrollbar_drag_start_scroll.as_mut() {
            *start += delta;
        }
    }

    pub(super) fn scroll_origin_y(&self) -> f64 {
        let cached = self.layout_cache.borrow();
        self.scroll
            .anchor_line
            .and_then(|line| {
                cached
                    .metrics
                    .top_precise(line.min(cached.metrics.len().saturating_sub(1)))
            })
            .unwrap_or(0.0)
    }

    pub(super) fn set_scroll_document_y(&mut self, position: f64) {
        self.scroll.cancel_programmatic_target();
        self.ensure_layout_cache();
        let old_origin = self.scroll_origin_y();
        let max = self
            .scrollbar_metrics(self.viewport_height(), self.get_total_content_height())
            .max_scroll;
        let position = position.clamp(0.0, f64::from(f32::from(max)));
        let layout = self.layout_cache.borrow();
        let metrics = &layout.metrics;
        let (origin, offset) = if !metrics.is_empty()
            && (self.scroll.anchor_line.is_some()
                || metrics.total_height_precise() >= PRECISE_SCROLL_THRESHOLD)
        {
            let line = metrics.line_at_precise_y(position).unwrap();
            let origin_y = metrics.top_precise(line).unwrap();
            self.scroll.anchor_line = Some(line);
            (origin_y, px((position - origin_y) as f32))
        } else {
            self.scroll.anchor_line = None;
            (0.0, px(position as f32))
        };
        self.scroll.physics.min_scroll_top = px(-origin as f32);
        self.scroll
            .physics
            .set_direct(offset, px((f64::from(f32::from(max)) - origin) as f32));
        if let Some(start) = self.scroll.scrollbar_drag_start_scroll.as_mut() {
            *start += px((old_origin - origin) as f32);
        }
    }

    pub(super) fn line_scroll_y_range(&self, line: SourceLine) -> (Pixels, Pixels) {
        let layout = self.layout_snapshot();
        let top = layout
            .metrics
            .top_relative(line.index(), self.scroll.anchor_line)
            .unwrap_or(px(24.0));
        (
            top,
            top + layout.metrics.height(line.index()).unwrap_or(px(24.0)),
        )
    }

    pub(super) fn desired_scroll_top_for_line(
        &self,
        line: SourceLine,
        top_inset: Pixels,
        max_scroll: Pixels,
    ) -> Pixels {
        let (line_top, _) = self.line_scroll_y_range(line);
        let min_scroll = self.scroll.min_scroll_top;
        (line_top - top_inset).clamp(min_scroll, max_scroll.max(min_scroll))
    }

    pub(super) fn sync_pending_scroll_target(&mut self) {
        let Some(target) = self.scroll.pending_target else {
            return;
        };
        let max_scroll = self.get_max_scroll_top();
        let desired = self.desired_scroll_top_for_line(target.line, target.top_inset, max_scroll);
        if self.scroll.is_animating() {
            if (desired - self.scroll.target_scroll_top).abs() > px(1.0) {
                self.scroll
                    .physics
                    .adjust_target_in_flight(desired, max_scroll);
            }
        } else if (desired - self.scroll.current_scroll_top).abs() > px(0.5) {
            self.scroll
                .physics
                .set_target_scroll_top(desired, max_scroll);
        } else {
            self.scroll.pending_target = None;
        }
    }

    /// Smoothly scrolls the viewport so `line` aligns to the top of the viewport without
    /// moving the editor cursor or stealing focus.
    pub fn scroll_to_line_top(&mut self, line: SourceLine, cx: &mut gpui::Context<Self>) {
        if self.buffer.is_empty() || self.buffer.line_count() == 0 {
            return;
        }
        let target_line = SourceLine::new(line.index().min(self.buffer.line_count() - 1));
        let top_inset = super::line_metrics::DOCUMENT_TOP_PADDING;
        self.scroll.pending_target = Some(super::PendingScrollTarget {
            line: target_line,
            top_inset,
        });
        self.scroll.is_programmatic_viewport_scroll = true;
        self.prepare_viewport_layout_with_sync(false);
        let max_scroll = self.get_max_scroll_top();
        let desired = self.desired_scroll_top_for_line(target_line, top_inset, max_scroll);
        self.scroll
            .physics
            .set_target_scroll_top(desired, max_scroll);
        if !self.scroll.is_animating()
            && (desired - self.scroll.current_scroll_top).abs() <= px(0.5)
        {
            self.scroll.pending_target = None;
        }
        self.start_scroll_animation_if_needed(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use crate::buffer::{SourceLine, TextBuffer};
    use crate::editor::{Editor, RenderMode, line_metrics::LineMetrics};
    use gpui::{AppContext, Bounds, point, px, size};

    #[test]
    fn million_line_relative_geometry_retains_fractional_pixels() {
        let metrics = LineMetrics::estimated(1_000_000, px(24.125));
        let origin = Some(900_000);
        assert_eq!(metrics.top_relative(900_001, origin), Some(px(24.125)));
        assert_eq!(
            metrics.line_at_relative_y(origin, px(24.375)),
            Some(900_001)
        );
        assert_eq!(
            metrics.visible_lines_relative(origin, px(0.25), px(48.0)),
            900_000..900_002
        );
        assert_eq!(metrics.top_relative(899_999, origin), Some(px(-24.125)));
    }

    #[test]
    fn relative_queries_match_precise_oracle_with_collapsed_runs() {
        let heights = (0..5000)
            .map(|line| {
                if line == 0 {
                    px(20_000_000.0)
                } else if line % 7 < 3 {
                    px(0.0)
                } else {
                    px(24.125 + (line % 5) as f32 / 1024.0)
                }
            })
            .collect::<Vec<_>>();
        let metrics = LineMetrics::from_heights(heights.clone());
        let mut top = 24.0_f64;
        let offsets = heights
            .iter()
            .map(|height| {
                let result = top;
                top += f64::from(f32::from(*height));
                result
            })
            .collect::<Vec<_>>();
        let mut seed = 0x5eed_u64;
        for _ in 0..10_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let origin = 1 + (seed >> 32) as usize % 4999;
            let y = px(((seed >> 16) % 2000) as f32 / 16.0 - 62.5);
            let absolute = offsets[origin] + f64::from(f32::from(y));
            let expected = offsets
                .partition_point(|&top| top <= absolute)
                .saturating_sub(1);
            assert_eq!(metrics.line_at_relative_y(Some(origin), y), Some(expected));
            let end = offsets.partition_point(|&top| top < absolute + 700.0);
            let start = expected
                + usize::from(
                    offsets[expected] + f64::from(f32::from(heights[expected])) <= absolute,
                );
            assert_eq!(
                metrics.visible_lines_relative(Some(origin), y, px(700.0)),
                start.min(end)..end
            );
        }
    }

    #[gpui::test]
    fn scrollbar_jumps_and_smooth_scroll_keep_document_bounds(cx: &mut gpui::TestAppContext) {
        let text = vec!["x"; 20_000].join("\n");
        let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
        editor.update(cx, |ed, _| {
            ed.render_mode = RenderMode::Source;
            ed.font_size = 1000.0;
            ed.ensure_layout_cache();
            ed.set_scroll_document_y(20_000_000.25);
            ed.prepare_viewport_layout();
            let before = ed.scroll_origin_y() + f64::from(f32::from(ed.scroll.current_scroll_top));
            let max = ed.get_max_scroll_top();
            ed.scroll.scroll_by_wheel(px(-100.0), max);
            let pre_step = f64::from(f32::from(ed.scroll.current_scroll_top));
            ed.scroll
                .step_interpolation_with_elapsed(std::time::Duration::from_millis(80));
            let expected_delta = f64::from(f32::from(ed.scroll.current_scroll_top)) - pre_step;
            assert!(expected_delta > 20.0 && expected_delta < 100.0);
            ed.rebase_scroll();
            let after = ed.scroll_origin_y() + f64::from(f32::from(ed.scroll.current_scroll_top));
            assert!((after - before - expected_delta).abs() < 1e-6);
            ed.set_scroll_document_y(0.0);
            ed.prepare_viewport_layout();
            assert_eq!(
                ed.scroll_origin_y() + f64::from(f32::from(ed.scroll.current_scroll_top)),
                0.0
            );
            ed.set_scroll_document_y(f64::MAX);
            let max = ed
                .scrollbar_metrics(ed.viewport_height(), ed.get_total_content_height())
                .max_scroll;
            assert!(
                (ed.scroll_origin_y() + f64::from(f32::from(ed.scroll.current_scroll_top))
                    - f64::from(f32::from(max)))
                .abs()
                    < 0.01
            );
        });
    }

    #[gpui::test]
    fn anchored_touchpad_and_hit_testing_keep_subpixel_offsets(cx: &mut gpui::TestAppContext) {
        let text = vec!["x"; 20_000].join("\n");
        let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
        editor.update(cx, |ed, _| {
            ed.render_mode = RenderMode::Source;
            ed.font_size = 1000.0;
            ed.viewport_bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(700.0)));
            ed.ensure_layout_cache();
            ed.scroll.anchor_line = Some(11_000);
            ed.scroll.physics.set_direct(px(0.25), px(1_000_000.0));
            ed.prepare_viewport_layout();
            let line = SourceLine::new(11_000);
            assert_eq!(ed.first_visible_source_line(), Some(line));
            assert_eq!(
                ed.line_screen_bounds(line, ed.viewport_bounds).origin.y,
                px(-0.25)
            );
            assert_eq!(
                ed.find_line_at_point(point(px(100.0), px(100.0)), true)
                    .unwrap()
                    .0,
                line
            );
            for _ in 0..16 {
                let max = ed.get_max_scroll_top();
                ed.scroll.scroll_direct(px(-0.25), max);
                ed.prepare_viewport_layout();
            }
            assert_eq!(
                ed.line_screen_bounds(line, ed.viewport_bounds).origin.y,
                px(-4.25)
            );
            ed.measure_all_pending_for_test();
            assert_eq!(
                ed.line_screen_bounds(line, ed.viewport_bounds).origin.y,
                px(-4.25)
            );
        });
    }

    #[test]
    fn outline_probe_offset_interpolates_monotonically_at_top_and_bottom() {
        let vp = 700.0;
        let max_scroll = 3000.0;
        // At scroll=0, probe starts at 0.
        assert_eq!(
            super::compute_outline_probe_offset(0.0, max_scroll, vp),
            0.0
        );
        // Middle plateau sits at ~28% (196px).
        let mid = super::compute_outline_probe_offset(1000.0, max_scroll, vp);
        assert!((mid - 196.0).abs() < 0.01);
        // At scroll=max_scroll, probe reaches viewport bottom (700px).
        assert_eq!(
            super::compute_outline_probe_offset(max_scroll, max_scroll, vp),
            vp
        );

        // Probe Y (scroll + offset) must be strictly monotonic across the entire document.
        let mut prev_y = -1.0;
        for step in 0..=300 {
            let s = max_scroll * (step as f64 / 300.0);
            let y = s + super::compute_outline_probe_offset(s, max_scroll, vp);
            assert!(
                y > prev_y,
                "non-monotonic probe_y at s={s}: {y} <= {prev_y}"
            );
            prev_y = y;
        }

        // Short scrollable document (< 1 viewport) still sweeps smoothly 0 -> vp.
        assert_eq!(super::compute_outline_probe_offset(0.0, 300.0, vp), 0.0);
        assert!((super::compute_outline_probe_offset(150.0, 300.0, vp) - 350.0).abs() < 0.01);
        assert_eq!(super::compute_outline_probe_offset(300.0, 300.0, vp), vp);
    }

    #[gpui::test]
    fn outline_active_source_line_tracks_reading_zone_and_short_eof_section(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::buffer::LineSource as _;
        let mut lines = vec![
            "# Short Intro".to_string(),
            "Two lines".to_string(),
            "## Second".to_string(),
        ];
        for i in 0..90 {
            lines.push(format!("Middle line {i}"));
        }
        let target_mid_line = SourceLine::new(lines.len());
        lines.push("## Mid Section".to_string());
        for i in 0..80 {
            lines.push(format!("Section line {i}"));
        }
        let short_eof_line = SourceLine::new(lines.len());
        lines.push("## Short EOF".to_string());
        lines.push("Final single line.".to_string());
        let text = lines.join("\n");

        let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
        editor.update(cx, |ed, _| {
            ed.viewport_bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(700.0)));
            ed.measure_all_pending_for_test();
            let index = ed.buffer.source_snapshot().structure_index();

            // At scroll=0, even though "## Second" is only 2 lines below, "# Short Intro" wins.
            assert_eq!(
                ed.outline_active_source_line()
                    .and_then(|line| index.heading_at_or_before(line)),
                Some(SourceLine::new(0))
            );

            // When "## Mid Section" enters the upper 28% reading zone (~150px from viewport top),
            // highlight switches to "## Mid Section" before it even reaches the top edge.
            let mid_top = ed.line_scroll_y_range(target_mid_line).0;
            let max = ed.get_max_scroll_top();
            ed.scroll.physics.set_direct(mid_top - px(120.0), max);
            assert_eq!(
                ed.outline_active_source_line()
                    .and_then(|line| index.heading_at_or_before(line)),
                Some(target_mid_line)
            );

            // At max_scroll (EOF), "## Short EOF" at the bottom still highlights cleanly.
            ed.scroll.physics.set_direct(max, max);
            assert_eq!(
                ed.outline_active_source_line()
                    .and_then(|line| index.heading_at_or_before(line)),
                Some(short_eof_line)
            );
        });
    }
}
