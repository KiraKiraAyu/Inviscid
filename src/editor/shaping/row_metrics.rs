use std::ops::Range;

use gpui::*;

use crate::markdown::{InlineSpan, MathSpan};

/// Scaled pixel geometry for a rendered math formula at a given editor font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MathRenderMetrics {
    pub width: Pixels,
    pub height: Pixels,
    pub ascent: Pixels,
    pub descent: Pixels,
}

#[inline]
pub(crate) fn math_render_metrics(math: &crate::math::MathSvg, font_size: Pixels) -> MathRenderMetrics {
    let scale = f32::from(font_size) * crate::math::MATH_SCALE / 1000.0;
    let width = px(math.width_milli_em as f32 * scale);
    let height = px(math.height_milli_em as f32 * scale);
    let ascent = px(math.ascent_milli_em as f32 * scale).min(height);
    let descent = (height - ascent).max(px(0.0));
    MathRenderMetrics {
        width,
        height,
        ascent,
        descent,
    }
}

/// Computes the horizontal alignment origin for a visual row, matching GPUI's
/// clamped `aligned_origin_x`.
#[inline]
pub(crate) fn align_quad_origin_x(
    origin_x: Pixels,
    align_bounds_width: Pixels,
    row_width: Pixels,
    align: TextAlign,
) -> Pixels {
    let slack = (align_bounds_width - row_width).max(px(0.0));
    origin_x
        + match align {
            TextAlign::Left => px(0.0),
            TextAlign::Center => slack / 2.0,
            TextAlign::Right => slack,
        }
}

/// Returns `true` when `spans` contain visible non-math text for the given disclosure state.
pub(crate) fn spans_have_non_math_content(
    spans: &[InlineSpan],
    is_disclosure: bool,
    disclosure_col: usize,
    is_source: bool,
    is_selection_disclosure: bool,
) -> bool {
    spans.iter().any(|span| {
        span.math.is_none()
            && span.is_visible_for_selection(
                is_disclosure,
                disclosure_col,
                is_source,
                is_selection_disclosure,
            )
            && !span.text.trim().is_empty()
    })
}

/// Collects undisclosed math spans alongside their UTF-8 byte ranges in the shaped visible text.
pub(crate) fn collect_math_runs(
    spans: &[InlineSpan],
    is_active_line: bool,
    cursor_col: usize,
    is_source: bool,
    is_selection_disclosure: bool,
) -> Vec<(MathSpan, Range<usize>)> {
    let mut math_runs = Vec::new();
    let mut visible_byte = 0;

    for span in spans {
        if !span.is_visible_for_selection(
            is_active_line,
            cursor_col,
            is_source,
            is_selection_disclosure,
        ) {
            continue;
        }
        let rendered_text = span.rendered_text(is_active_line, cursor_col, is_source);
        if let Some(math) = &span.math
            && !span.math_is_disclosed(is_active_line, cursor_col, is_source)
        {
            math_runs.push((
                math.clone(),
                visible_byte..visible_byte + rendered_text.len(),
            ));
        }
        visible_byte += rendered_text.len();
    }

    math_runs
}

/// Horizontal and vertical layout metrics for one wrapped visual row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualRowGeometry {
    pub row_idx: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub x_start: Pixels,
    pub width: Pixels,
    pub y_offset: Pixels,
    pub height: Pixels,
    pub baseline_offset_y: Pixels,
}

/// Shared per-visual-row layout for paragraphs, table cells, and mixed-flow text segments.
///
/// Painting, selection/highlight quads, inline math placement, click hit-testing, link
/// detection, and IME bounds all consume this same geometry so coordinates cannot diverge
/// on wrapped, aligned, or tall-formula lines.
#[derive(Clone, Debug, PartialEq)]
pub struct WrappedRowMetrics {
    total_height: Pixels,
    rows: Vec<VisualRowGeometry>,
    row_heights: Vec<Pixels>,
}

impl WrappedRowMetrics {
    pub fn empty(base_line_height: Pixels) -> Self {
        let h = base_line_height.max(px(0.0));
        Self {
            total_height: h,
            rows: vec![VisualRowGeometry {
                row_idx: 0,
                byte_start: 0,
                byte_end: 0,
                x_start: px(0.0),
                width: px(0.0),
                y_offset: px(0.0),
                height: h,
                baseline_offset_y: h / 2.0,
            }],
            row_heights: vec![h],
        }
    }

    pub(crate) fn compute_for_spans(
        wrapped_line: &WrappedLine,
        base_line_height: Pixels,
        spans: &[InlineSpan],
        scx: &super::runs::LineShapingContext<'_>,
        font_size: Pixels,
    ) -> Self {
        let math_runs = collect_math_runs(
            spans,
            scx.is_active_caret,
            scx.cursor_col,
            scx.is_source,
            scx.is_selection_disclosure,
        );
        let center_display = !spans_have_non_math_content(
            spans,
            scx.is_active_caret,
            scx.cursor_col,
            scx.is_source,
            scx.is_selection_disclosure,
        );
        Self::compute(
            wrapped_line,
            base_line_height,
            &math_runs,
            font_size,
            center_display,
        )
    }

    pub(crate) fn compute(
        wrapped_line: &WrappedLine,
        base_line_height: Pixels,
        math_runs: &[(MathSpan, Range<usize>)],
        font_size: Pixels,
        center_display: bool,
    ) -> Self {
        let layout = &wrapped_line.unwrapped_layout;
        let row_count = wrapped_line.wrap_boundaries.len() + 1;
        let base_h = base_line_height.max(px(0.0));
        let ascent_minus_descent = layout.ascent - layout.descent;

        let mut rows = Vec::with_capacity(row_count);
        let mut row_heights = Vec::with_capacity(row_count);
        let mut byte_start = 0usize;
        let mut y_offset = px(0.0);

        for row_idx in 0..row_count {
            let byte_end = match wrapped_line.wrap_boundaries.get(row_idx) {
                Some(b) => layout.runs[b.run_ix].glyphs[b.glyph_ix].index,
                None => layout.len,
            };
            let x_start = layout.x_for_index(byte_start);
            let x_end = layout.x_for_index(byte_end);
            let width = (x_end - x_start).max(px(0.0));

            let mut row_h = base_h;
            for (math, range) in math_runs {
                let in_row = range.start >= byte_start
                    && (range.start < byte_end || row_idx + 1 == row_count);
                if !in_row {
                    continue;
                }
                let m = math_render_metrics(&math.rendered, font_size);
                if math.is_display && center_display {
                    row_h = row_h.max(m.height);
                } else {
                    // Guarantee baseline-aligned formula fits inside [0, row_h] when GPUI centers
                    // the text line box vertically within `row_h`.
                    let need_above = m.ascent * 2.0 - ascent_minus_descent;
                    let need_below = m.descent * 2.0 + ascent_minus_descent;
                    row_h = row_h.max(need_above).max(need_below);
                }
            }

            let baseline_offset_y = (row_h - layout.ascent - layout.descent) / 2.0 + layout.ascent;
            rows.push(VisualRowGeometry {
                row_idx,
                byte_start,
                byte_end,
                x_start,
                width,
                y_offset,
                height: row_h,
                baseline_offset_y,
            });
            row_heights.push(row_h);
            y_offset += row_h;
            byte_start = byte_end;
        }

        Self {
            total_height: y_offset,
            rows,
            row_heights,
        }
    }

    /// Non-overlapping fallback height when no `TextSystem` layout is available.
    #[inline]
    pub fn fallback_block_height(
        visual_lines: usize,
        base_line_height: Pixels,
        max_math_height: Pixels,
    ) -> Pixels {
        let base_h = base_line_height.max(px(0.0));
        let tallest = base_h.max(max_math_height);
        if visual_lines <= 1 {
            tallest
        } else {
            base_h * ((visual_lines - 1) as f32) + tallest
        }
    }

    #[inline]
    pub fn total_height(&self) -> Pixels {
        self.total_height
    }

    #[inline]
    pub fn rows(&self) -> &[VisualRowGeometry] {
        &self.rows
    }

    #[inline]
    pub fn row_heights(&self) -> &[Pixels] {
        &self.row_heights
    }

    #[inline]
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Returns the visual row owning `byte_idx` under half-open `[byte_start, byte_end)`
    /// attribution (closed `[byte_start, byte_end]` on the final visual row).
    ///
    /// This matches GPUI's paint loop and inline math placement so a caret at a soft-wrap
    /// boundary sits at the start of the wrapped row where the next glyph/formula is painted.
    pub fn row_for_byte(&self, byte_idx: usize) -> Option<&VisualRowGeometry> {
        let last_idx = self.rows.len().checked_sub(1)?;
        for row in &self.rows {
            if byte_idx < row.byte_start {
                break;
            }
            let matches = if row.row_idx == last_idx {
                byte_idx <= row.byte_end
            } else {
                byte_idx < row.byte_end
            };
            if matches {
                return Some(row);
            }
        }
        None
    }

    pub fn row_for_y(&self, relative_y: Pixels) -> &VisualRowGeometry {
        let clamped_y = relative_y.max(px(0.0));
        for row in &self.rows {
            if clamped_y < row.y_offset + row.height {
                return row;
            }
        }
        self.rows
            .last()
            .expect("WrappedRowMetrics always has at least one row")
    }

    #[inline]
    pub fn row_origin_x(
        &self,
        origin_x: Pixels,
        bounds_width: Pixels,
        row: &VisualRowGeometry,
        align: TextAlign,
    ) -> Pixels {
        align_quad_origin_x(origin_x, bounds_width, row.width, align)
    }

    pub fn position_for_index(
        &self,
        wrapped_line: &WrappedLine,
        byte_idx: usize,
    ) -> Option<Point<Pixels>> {
        let row = self.row_for_byte(byte_idx)?;
        let x = wrapped_line.unwrapped_layout.x_for_index(byte_idx) - row.x_start;
        Some(point(x, row.y_offset))
    }

    pub fn aligned_position_for_index(
        &self,
        wrapped_line: &WrappedLine,
        byte_idx: usize,
        origin: Point<Pixels>,
        bounds_width: Pixels,
        align: TextAlign,
    ) -> Option<(Point<Pixels>, Pixels)> {
        let row = self.row_for_byte(byte_idx)?;
        let x = wrapped_line.unwrapped_layout.x_for_index(byte_idx) - row.x_start;
        let row_ox = self.row_origin_x(origin.x, bounds_width, row, align);
        Some((point(row_ox + x, origin.y + row.y_offset), row.height))
    }

    pub fn closest_index_for_point(
        &self,
        wrapped_line: &WrappedLine,
        screen_point: Point<Pixels>,
        origin: Point<Pixels>,
        bounds_width: Pixels,
        align: TextAlign,
    ) -> usize {
        let row = self.row_for_y(screen_point.y - origin.y);
        let row_ox = self.row_origin_x(origin.x, bounds_width, row, align);
        let in_row_x = (screen_point.x - row_ox).max(px(0.0));
        // Use unit dummy line_height so `WrappedLine::_index_for_position` selects `row.row_idx`
        // exactly regardless of variable row heights or floating-point rounding.
        match wrapped_line.closest_index_for_position(
            point(in_row_x, px(row.row_idx as f32 + 0.5)),
            px(1.0),
        ) {
            Ok(idx) | Err(idx) => idx,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn math_bounds(
        &self,
        wrapped_line: &WrappedLine,
        math: &MathSpan,
        byte_start: usize,
        origin: Point<Pixels>,
        bounds_width: Pixels,
        align: TextAlign,
        font_size: Pixels,
        center_display: bool,
    ) -> Option<Bounds<Pixels>> {
        let row = self.row_for_byte(byte_start)?;
        let m = math_render_metrics(&math.rendered, font_size);
        let x_in_row = wrapped_line.unwrapped_layout.x_for_index(byte_start) - row.x_start;
        let centered = math.is_display && center_display;
        let x = if centered {
            origin.x + ((bounds_width - m.width) / 2.0).max(px(0.0))
        } else {
            self.row_origin_x(origin.x, bounds_width, row, align) + x_in_row
        };
        let y = if centered {
            origin.y + row.y_offset + (row.height - m.height).max(px(0.0)) / 2.0
        } else {
            origin.y + row.y_offset + row.baseline_offset_y - m.ascent
        };
        Some(Bounds::new(point(x, y), size(m.width, m.height)))
    }
}
