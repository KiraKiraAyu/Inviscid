use gpui::*;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use crate::editor::geometry::{
    PaintedCellGeometry, PaintedFlowSegment, PaintedLineGeometry, PaintedLineGeometryCache,
    TextShapingMode, resolve_inner_available_width_scaled,
};
use crate::markdown::{BlockKind, InlineSpan, MathSpan, ParsedLine};
use crate::theme::{ActiveTheme, Theme};

use super::super::{LineHighlight, LineRenderContext};
use super::cache::{ShapedLineKey, ShapedRowCache, shape_line_or_cached};
use super::calculate_caret_size;
use super::row_metrics::{
    WrappedRowMetrics, align_quad_origin_x, collect_math_runs, spans_have_non_math_content,
};
use super::runs::{LineShapingContext, raw_col_to_visible_byte_with_selection};
use super::wrap::{calculate_visual_lines_for_spans, table_alignment_to_text_align};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RangeTail {
    Clipped,
    EndOfLine,
    Continues,
}

pub(crate) fn aligned_position_in_wrapped_line(
    wrapped_line: &WrappedLine,
    target_byte: usize,
    row_metrics: &WrappedRowMetrics,
    origin: Point<Pixels>,
    bounds_width: Pixels,
    text_align: TextAlign,
) -> Option<(Point<Pixels>, Pixels)> {
    row_metrics.aligned_position_for_index(
        wrapped_line,
        target_byte,
        origin,
        bounds_width,
        text_align,
    )
}

#[allow(clippy::too_many_arguments)]
fn push_visual_row_quads(
    wrapped_line: &WrappedLine,
    row_metrics: &WrappedRowMetrics,
    range: Range<usize>,
    tail: RangeTail,
    origin: Point<Pixels>,
    align: TextAlign,
    align_bounds_width: Pixels,
    mut push: impl FnMut(Bounds<Pixels>),
) {
    let layout = &wrapped_line.unwrapped_layout;
    for row in row_metrics.rows() {
        if range.start < row.byte_end && range.end >= row.byte_start {
            let seg_start = range.start.max(row.byte_start);
            let seg_end = range.end.min(row.byte_end);
            let row_origin_x = row_metrics.row_origin_x(origin.x, align_bounds_width, row, align);
            let x1 = layout.x_for_index(seg_start) - row.x_start;
            let x2 = if seg_end == row.byte_end && tail != RangeTail::Clipped {
                (layout.x_for_index(seg_end) - row.x_start + px(8.0)).max(x1 + px(4.0))
            } else {
                layout.x_for_index(seg_end) - row.x_start
            };

            if x2 > x1 || tail == RangeTail::Continues {
                let y = origin.y + row.y_offset;
                push(Bounds::from_corners(
                    point(row_origin_x + x1, y),
                    point(row_origin_x + x2.max(x1 + px(2.0)), y + row.height),
                ));
            }
        }
    }
}

#[inline]
pub(crate) fn clip_range_to_bounds(
    range: Range<usize>,
    bounds: (usize, usize),
) -> Option<Range<usize>> {
    let start = range.start.max(bounds.0);
    let end = range.end.min(bounds.1);
    (start < end).then_some(start..end)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_selection_quads(
    selection: crate::buffer::Selection,
    source_line: crate::buffer::SourceLine,
    raw_line_len: usize,
    col_bounds: (usize, usize),
    clip_to_bounds: bool,
    spans: &[InlineSpan],
    is_active_caret: bool,
    disclosure_col: usize,
    is_source: bool,
    is_selection_disclosure: bool,
    wrapped_line: &WrappedLine,
    row_metrics: &WrappedRowMetrics,
    origin: Point<Pixels>,
    align: TextAlign,
    align_bounds_width: Pixels,
) -> Vec<Bounds<Pixels>> {
    let mut quads = Vec::new();
    if selection.is_empty() {
        return quads;
    }
    let (sel_start, sel_end) = (selection.start(), selection.end());
    if source_line < sel_start.line || source_line > sel_end.line {
        return quads;
    }

    let (line_start_col, line_end_col) = if sel_start.line == sel_end.line {
        (
            sel_start.col.min(raw_line_len),
            sel_end.col.min(raw_line_len),
        )
    } else if source_line == sel_start.line {
        (sel_start.col.min(raw_line_len), raw_line_len)
    } else if source_line == sel_end.line {
        (0, sel_end.col.min(raw_line_len))
    } else {
        (0, raw_line_len)
    };

    let (start_raw_col, end_raw_col) = if clip_to_bounds {
        let Some(clipped) = clip_range_to_bounds(line_start_col..line_end_col, col_bounds) else {
            return quads;
        };
        (clipped.start, clipped.end)
    } else {
        (line_start_col, line_end_col)
    };

    let to_visible = |raw_col: usize| {
        raw_col_to_visible_byte_with_selection(
            raw_col,
            spans,
            is_active_caret,
            disclosure_col,
            is_source,
            is_selection_disclosure,
        )
    };

    let tail = if clip_to_bounds {
        RangeTail::Clipped
    } else if source_line < sel_end.line {
        RangeTail::Continues
    } else if end_raw_col == raw_line_len {
        RangeTail::EndOfLine
    } else {
        RangeTail::Clipped
    };

    push_visual_row_quads(
        wrapped_line,
        row_metrics,
        to_visible(start_raw_col)..to_visible(end_raw_col),
        tail,
        origin,
        align,
        align_bounds_width,
        |quad| quads.push(quad),
    );
    quads
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_highlight_quads(
    highlights: &[LineHighlight],
    col_bounds: (usize, usize),
    clip_to_bounds: bool,
    spans: &[InlineSpan],
    is_active_caret: bool,
    disclosure_col: usize,
    is_source: bool,
    is_selection_disclosure: bool,
    wrapped_line: &WrappedLine,
    row_metrics: &WrappedRowMetrics,
    origin: Point<Pixels>,
    align: TextAlign,
    align_bounds_width: Pixels,
    theme: &Theme,
) -> Vec<(Bounds<Pixels>, Hsla)> {
    let mut quads = Vec::new();
    let to_visible = |raw_col: usize| {
        raw_col_to_visible_byte_with_selection(
            raw_col,
            spans,
            is_active_caret,
            disclosure_col,
            is_source,
            is_selection_disclosure,
        )
    };
    for highlight in highlights {
        let range = if clip_to_bounds {
            let Some(clipped) = clip_range_to_bounds(highlight.cols.clone(), col_bounds) else {
                continue;
            };
            clipped
        } else {
            highlight.cols.clone()
        };
        let color = highlight.kind.color(theme);
        let tail = if !clip_to_bounds && highlight.continues {
            RangeTail::Continues
        } else {
            RangeTail::Clipped
        };
        push_visual_row_quads(
            wrapped_line,
            row_metrics,
            to_visible(range.start)..to_visible(range.end),
            tail,
            origin,
            align,
            align_bounds_width,
            |quad| quads.push((quad, color)),
        );
    }
    quads
}

enum ShapedTextPrepaintState {
    Empty {
        caret_bounds: Option<Bounds<Pixels>>,
        cursor_color: Hsla,
    },
    Shaped {
        wrapped_line: Arc<WrappedLine>,
        row_heights: Vec<Pixels>,
        origin: Point<Pixels>,
        text_align: TextAlign,
        clip_bounds: Option<Bounds<Pixels>>,
        math_paints: Vec<MathPaint>,
        scaled_text_paints: Vec<ScaledTextPaint>,
        highlight_quads: Vec<(Bounds<Pixels>, Hsla)>,
        selection_quads: Vec<Bounds<Pixels>>,
        selection_color: Hsla,
        caret_bounds: Option<Bounds<Pixels>>,
        cursor_color: Hsla,
    },
    None,
}

fn paint_shaped_text(
    prepaint: ShapedTextPrepaintState,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    match prepaint {
        ShapedTextPrepaintState::Empty {
            caret_bounds,
            cursor_color,
        } => {
            if let Some(caret) = caret_bounds {
                window.paint_quad(fill(caret, cursor_color));
            }
        }
        ShapedTextPrepaintState::Shaped {
            wrapped_line,
            row_heights,
            origin,
            text_align,
            clip_bounds,
            math_paints,
            scaled_text_paints,
            highlight_quads,
            selection_quads,
            selection_color,
            caret_bounds,
            cursor_color,
        } => {
            for (quad, color) in highlight_quads {
                window.paint_quad(fill(quad, color));
            }
            for sel_quad in selection_quads {
                window.paint_quad(fill(sel_quad, selection_color));
            }
            let _ = wrapped_line.paint_background_with_row_heights(
                origin,
                line_height,
                &row_heights,
                text_align,
                clip_bounds,
                window,
                cx,
            );
            let _ = wrapped_line.paint_with_row_heights(
                origin,
                line_height,
                &row_heights,
                text_align,
                clip_bounds,
                window,
                cx,
            );
            let paint_overlays = |window: &mut Window, cx: &mut App| {
                for math in math_paints {
                    let _ = window.paint_svg(
                        math.bounds,
                        math.asset_path,
                        None,
                        TransformationMatrix::default(),
                        math.color,
                        cx,
                    );
                }
                for st in scaled_text_paints {
                    if let Some((badge_bounds, bg, border)) = st.badge {
                        window.paint_quad(quad(
                            badge_bounds,
                            Corners::all(px(4.0)),
                            bg,
                            Edges::all(px(1.0)),
                            border,
                            BorderStyle::Solid,
                        ));
                    }
                    if st.has_background {
                        let _ = st.shaped_line.paint_background(
                            st.origin,
                            st.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    let _ = st.shaped_line.paint(
                        st.origin,
                        st.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            };
            if let Some(clip) = clip_bounds {
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    paint_overlays(window, cx);
                });
            } else {
                paint_overlays(window, cx);
            }
            if let Some(caret) = caret_bounds {
                window.paint_quad(fill(caret, cursor_color));
            }
        }
        ShapedTextPrepaintState::None => {}
    }
}

pub(crate) struct MathPaint {
    pub(crate) bounds: Bounds<Pixels>,
    asset_path: SharedString,
    color: Hsla,
}

pub(crate) struct ScaledTextPaint {
    origin: Point<Pixels>,
    line_height: Pixels,
    shaped_line: ShapedLine,
    has_background: bool,
    badge: Option<(Bounds<Pixels>, Hsla, Hsla)>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_and_layout_scaled_text_paints(
    spans: &[InlineSpan],
    scx: &LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    wrapped_line: &WrappedLine,
    row_metrics: &WrappedRowMetrics,
    origin: Point<Pixels>,
    content_width: Pixels,
    text_align: TextAlign,
    font_size: Pixels,
    base_style: &TextStyle,
    text_system: &WindowTextSystem,
) -> Vec<ScaledTextPaint> {
    let mut paints = Vec::new();
    let mut visible_byte = 0usize;

    for span in spans {
        if !span.is_visible_for_selection(
            scx.is_active_caret,
            scx.cursor_col,
            scx.is_source,
            scx.is_selection_disclosure,
        ) {
            continue;
        }
        let rendered = span.rendered_text(scx.is_active_caret, scx.cursor_col, scx.is_source);
        if rendered.is_empty() {
            continue;
        }
        if span.is_collapsed_overlay_text(scx.is_active_caret, scx.cursor_col, scx.is_source)
            && let Some(variant) = span.text_variant
            && let Some(row) = row_metrics.row_for_byte(visible_byte)
        {
            let style = super::runs::build_scaled_text_run_style(
                span,
                variant,
                scx,
                hovered_link_range,
                font_size,
                base_style,
            );
            let display = span.display_text();
            if !display.is_empty() {
                let shaped_line = text_system.shape_line(
                    SharedString::from(display.to_owned()),
                    style.font_size,
                    std::slice::from_ref(&style.run),
                    None,
                );
                let x_in_row =
                    wrapped_line.unwrapped_layout.x_for_index(visible_byte) - row.x_start;
                let row_x =
                    row_metrics.row_origin_x(origin.x, content_width, row, text_align) + x_in_row;
                let row_baseline_y = origin.y + row.y_offset + row.baseline_offset_y;
                let target_baseline_y = row_baseline_y + font_size * variant.baseline_shift_em();
                let paint_line_height = (shaped_line.ascent + shaped_line.descent).max(px(1.0));
                let paint_origin =
                    point(row_x + style.pad_x, target_baseline_y - shaped_line.ascent);
                let badge = style.badge.map(|(bg, border)| {
                    (
                        Bounds::new(
                            point(row_x, paint_origin.y - style.pad_y),
                            size(
                                shaped_line.width + style.pad_x * 2.0,
                                paint_line_height + style.pad_y * 2.0,
                            ),
                        ),
                        bg,
                        border,
                    )
                });
                paints.push(ScaledTextPaint {
                    origin: paint_origin,
                    line_height: paint_line_height,
                    has_background: style.run.background_color.is_some(),
                    shaped_line,
                    badge,
                });
            }
        }
        visible_byte += rendered.len();
    }

    paints
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn math_paints_for_row(
    math_runs: &[(MathSpan, Range<usize>)],
    wrapped_line: &WrappedLine,
    row_metrics: &WrappedRowMetrics,
    origin: Point<Pixels>,
    content_width: Pixels,
    text_align: TextAlign,
    font_size: Pixels,
    color: Hsla,
    center_display: bool,
) -> Vec<MathPaint> {
    math_runs
        .iter()
        .filter_map(|(math, range)| {
            let bounds = row_metrics.math_bounds(
                wrapped_line,
                math,
                range.start,
                origin,
                content_width,
                text_align,
                font_size,
                center_display,
            )?;
            Some(MathPaint {
                bounds,
                asset_path: math.rendered.asset_path.clone().into(),
                color,
            })
        })
        .collect()
}

pub fn render_shaped_line(
    source_line: crate::buffer::SourceLine,
    parsed: &ParsedLine,
    lrc: &LineRenderContext,
    font_size: Pixels,
    line_height: Pixels,
    override_color: Option<Hsla>,
    shaping_mode: TextShapingMode,
) -> AnyElement {
    render_shaped_line_slice(
        source_line,
        parsed,
        &parsed.spans,
        0..parsed.spans.len(),
        None,
        lrc,
        font_size,
        line_height,
        override_color,
        shaping_mode,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_shaped_line_slice(
    source_line: crate::buffer::SourceLine,
    parsed: &ParsedLine,
    spans: &[InlineSpan],
    span_indices: Range<usize>,
    segment_idx: Option<usize>,
    lrc: &LineRenderContext,
    font_size: Pixels,
    line_height: Pixels,
    override_color: Option<Hsla>,
    shaping_mode: TextShapingMode,
) -> AnyElement {
    let spans = spans.to_vec();
    let raw_chars_count = parsed.raw_text.chars().count();
    let is_active = lrc.is_active_line;
    let is_focused = lrc.is_focused;
    let cursor_col = lrc.cursor_col;
    let disclosure_col = lrc.disclosure_col;
    let selection = lrc.selection;
    let is_dragging = lrc.is_dragging;
    let is_selection_disclosure = lrc.is_selection_disclosure;
    let cursor_opacity = lrc.cursor_opacity;
    let hovered_link_range = lrc.hovered_link.and_then(|hl| {
        if hl.line == source_line {
            Some(hl.col_range)
        } else {
            None
        }
    });
    let content_width = lrc.content_width;
    let soft_wrap = lrc.soft_wrap;
    let highlights = lrc.highlights.to_vec();
    let ime_preedit_cols = lrc.ime_preedit_cols;
    let buffer_revision = lrc.buffer_revision;
    let shaped_rows = lrc.shaped_rows.cloned();

    let is_active_caret = lrc.is_disclosure_line;
    let is_source = shaping_mode.is_source();
    let is_monospace = shaping_mode.is_monospace();

    let math_runs = collect_math_runs(
        &spans,
        is_active_caret,
        disclosure_col,
        is_source,
        is_selection_disclosure,
    );

    let available_width = resolve_inner_available_width_scaled(
        content_width,
        &parsed.kind,
        lrc.mode,
        lrc.indent_px,
        lrc.font_size,
    );
    let wrap_width = if soft_wrap && available_width > px(0.0) {
        Some(available_width)
    } else {
        None
    };

    let is_heading = matches!(parsed.kind, BlockKind::Heading { .. });
    let font = if is_monospace {
        font(crate::platform::platform_monospace_font())
    } else if is_heading {
        font(crate::platform::platform_ui_font()).bold()
    } else {
        font(crate::platform::platform_ui_font())
    };

    let scx_measure = LineShapingContext::new(
        lrc.theme,
        override_color,
        is_source,
        is_active_caret,
        disclosure_col,
    )
    .with_monospace(is_monospace)
    .with_selection_disclosure(is_selection_disclosure)
    .with_heading(is_heading)
    .with_ime_preedit(ime_preedit_cols);
    let shape_key = ShapedLineKey::new(
        buffer_revision,
        source_line.index(),
        None,
        lrc.theme,
        font_size,
        wrap_width,
        override_color,
        &scx_measure,
        hovered_link_range,
    )
    .with_segment(segment_idx);

    let has_other_content = spans_have_non_math_content(
        &spans,
        is_active_caret,
        disclosure_col,
        is_source,
        is_selection_disclosure,
    );
    let center_display = !has_other_content;

    let total_canvas_h = if font_size > px(0.0) && available_width > px(0.0) {
        if let Some(ts) = lrc.text_system
            && let Some(cached) = shape_line_or_cached(
                &shape_key,
                &spans,
                scx_measure,
                hovered_link_range,
                font_size,
                wrap_width,
                ts,
                &TextStyle::default(),
                shaped_rows.as_ref(),
            )
        {
            match cached.wrapped_line.as_deref() {
                Some(wrapped) => WrappedRowMetrics::compute(
                    wrapped,
                    line_height,
                    &math_runs,
                    font_size,
                    center_display,
                )
                .total_height(),
                None => line_height,
            }
        } else {
            let est_lines = calculate_visual_lines_for_spans(
                &spans,
                scx_measure,
                hovered_link_range,
                font,
                font_size,
                available_width,
                soft_wrap,
                lrc.text_system,
                is_monospace,
            );
            let math_height = math_runs
                .iter()
                .map(|(math, _)| {
                    super::row_metrics::math_render_metrics(&math.rendered, font_size).height
                })
                .fold(px(0.0), Pixels::max);
            WrappedRowMetrics::fallback_block_height(est_lines, line_height, math_height)
        }
    } else {
        line_height
    };
    let painted_lines = lrc.painted_lines.cloned();

    canvas(
        move |bounds, window, cx| {
            let theme = cx.theme();
            let cursor_color = theme.cursor.opacity(cursor_opacity);
            let selection_color = theme.selection;
            let math_color = override_color.unwrap_or(theme.text_primary);
            let scx = LineShapingContext::new(
                theme,
                override_color,
                is_source,
                is_active_caret,
                disclosure_col,
            )
            .with_monospace(is_monospace)
            .with_selection_disclosure(is_selection_disclosure)
            .with_heading(is_heading)
            .with_ime_preedit(ime_preedit_cols);
            let prepaint_key = ShapedLineKey::new(
                buffer_revision,
                source_line.index(),
                None,
                theme,
                font_size,
                wrap_width,
                override_color,
                &scx,
                hovered_link_range,
            )
            .with_segment(segment_idx);
            let Some(cached) = shape_line_or_cached(
                &prepaint_key,
                &spans,
                scx,
                hovered_link_range,
                font_size,
                wrap_width,
                window.text_system(),
                &window.text_style(),
                shaped_rows.as_ref(),
            ) else {
                return ShapedTextPrepaintState::None;
            };

            let Some(wrapped_line) = cached.wrapped_line else {
                let caret_bounds = if is_active
                    && is_focused
                    && selection.is_empty()
                    && !is_dragging
                    && cursor_opacity > 0.01
                {
                    let (caret_w, caret_h) = calculate_caret_size(font_size, line_height);
                    let caret_y = (bounds.origin.y + (line_height - caret_h) / 2.0).round();
                    let caret_x = bounds.origin.x.round();
                    Some(Bounds::new(
                        point(caret_x, caret_y),
                        size(caret_w, caret_h.round()),
                    ))
                } else {
                    None
                };

                if let Some(cache) = &painted_lines {
                    let mut cache_ref = cache.borrow_mut();
                    let empty_metrics = WrappedRowMetrics::empty(line_height);
                    if segment_idx.is_some() {
                        cache_ref.record_flow_segment(
                            source_line,
                            None,
                            is_active_caret,
                            disclosure_col,
                            is_selection_disclosure,
                            PaintedFlowSegment::Text {
                                text_bounds: bounds,
                                origin: bounds.origin,
                                text_align: TextAlign::Left,
                                wrapped_line: None,
                                row_metrics: empty_metrics,
                                span_indices: span_indices.clone(),
                            },
                        );
                    } else {
                        cache_ref.record(
                            source_line,
                            PaintedLineGeometry {
                                text_bounds: bounds,
                                line_height,
                                wrapped_line: None,
                                row_metrics: empty_metrics,
                                is_source,
                                is_active_caret,
                                disclosure_col,
                                is_selection_disclosure,
                            },
                        );
                    }
                }

                return ShapedTextPrepaintState::Empty {
                    caret_bounds,
                    cursor_color,
                };
            };

            let row_metrics = WrappedRowMetrics::compute(
                &wrapped_line,
                line_height,
                &math_runs,
                font_size,
                center_display,
            );
            let math_paints = math_paints_for_row(
                &math_runs,
                &wrapped_line,
                &row_metrics,
                bounds.origin,
                bounds.size.width,
                TextAlign::Left,
                font_size,
                math_color,
                center_display,
            );
            let scaled_text_paints = collect_and_layout_scaled_text_paints(
                &spans,
                &scx,
                hovered_link_range,
                &wrapped_line,
                &row_metrics,
                bounds.origin,
                bounds.size.width,
                TextAlign::Left,
                font_size,
                &window.text_style(),
                window.text_system(),
            );

            let selection_quads = compute_selection_quads(
                selection,
                source_line,
                raw_chars_count,
                (0, raw_chars_count),
                false,
                &spans,
                is_active_caret,
                disclosure_col,
                is_source,
                is_selection_disclosure,
                &wrapped_line,
                &row_metrics,
                bounds.origin,
                TextAlign::Left,
                bounds.size.width,
            );

            let highlight_quads = compute_highlight_quads(
                &highlights,
                (0, raw_chars_count),
                false,
                &spans,
                is_active_caret,
                disclosure_col,
                is_source,
                is_selection_disclosure,
                &wrapped_line,
                &row_metrics,
                bounds.origin,
                TextAlign::Left,
                bounds.size.width,
                theme,
            );

            let caret_bounds = if is_active
                && is_focused
                && selection.is_empty()
                && !is_dragging
                && cursor_opacity > 0.01
            {
                let target_byte = raw_col_to_visible_byte_with_selection(
                    cursor_col,
                    &spans,
                    is_active_caret,
                    disclosure_col,
                    is_source,
                    is_selection_disclosure,
                );
                row_metrics
                    .aligned_position_for_index(
                        &wrapped_line,
                        target_byte,
                        bounds.origin,
                        bounds.size.width,
                        TextAlign::Left,
                    )
                    .map(|(caret_pos, row_h)| {
                        let (caret_w, caret_h) = calculate_caret_size(font_size, line_height);
                        let caret_y = (caret_pos.y + (row_h - caret_h) / 2.0).round();
                        let caret_x = caret_pos.x.round();
                        Bounds::new(point(caret_x, caret_y), size(caret_w, caret_h.round()))
                    })
            } else {
                None
            };

            let row_heights = row_metrics.row_heights().to_vec();
            if let Some(cache) = &painted_lines {
                let mut cache_ref = cache.borrow_mut();
                if segment_idx.is_some() {
                    cache_ref.record_flow_segment(
                        source_line,
                        None,
                        is_active_caret,
                        disclosure_col,
                        is_selection_disclosure,
                        PaintedFlowSegment::Text {
                            text_bounds: bounds,
                            origin: bounds.origin,
                            text_align: TextAlign::Left,
                            wrapped_line: Some(Arc::clone(&wrapped_line)),
                            row_metrics,
                            span_indices: span_indices.clone(),
                        },
                    );
                } else {
                    cache_ref.record(
                        source_line,
                        PaintedLineGeometry {
                            text_bounds: bounds,
                            line_height,
                            wrapped_line: Some(Arc::clone(&wrapped_line)),
                            row_metrics,
                            is_source,
                            is_active_caret,
                            disclosure_col,
                            is_selection_disclosure,
                        },
                    );
                }
            }

            ShapedTextPrepaintState::Shaped {
                wrapped_line,
                row_heights,
                origin: bounds.origin,
                text_align: TextAlign::Left,
                clip_bounds: None,
                math_paints,
                scaled_text_paints,
                highlight_quads,
                selection_quads,
                selection_color,
                caret_bounds,
                cursor_color,
            }
        },
        move |_bounds, prepaint, window, cx| {
            paint_shaped_text(prepaint, line_height, window, cx);
        },
    )
    .h(total_canvas_h)
    .w_full()
    .into_any_element()
}

#[derive(Clone)]
pub struct TableCellRenderContext<'a> {
    pub source_line: crate::buffer::SourceLine,
    pub cell_idx: usize,
    pub col_range: (usize, usize),
    pub theme: &'a Theme,
    pub font_size: Pixels,
    pub line_height: Pixels,
    pub is_active_cell: bool,
    pub is_disclosure_cell: bool,
    pub disclosure_col: usize,
    pub is_selection_disclosure: bool,
    pub ime_preedit_cols: Option<(usize, usize)>,
    pub selection: crate::buffer::Selection,
    pub is_dragging: bool,
    pub is_focused: bool,
    pub cursor_col: usize,
    pub cursor_opacity: f32,
    pub align: crate::markdown::TableAlignment,
    pub hovered_link_range: Option<(usize, usize)>,
    pub highlights: &'a [LineHighlight],
    pub buffer_revision: u64,
    pub(crate) painted_lines: Option<&'a Rc<RefCell<PaintedLineGeometryCache>>>,
    pub(crate) shaped_rows: Option<&'a Rc<RefCell<ShapedRowCache>>>,
}

pub fn render_shaped_cell_canvas(spans: &[InlineSpan], tcx: TableCellRenderContext) -> AnyElement {
    render_shaped_cell_slice(spans, 0..spans.len(), None, None, tcx)
}

pub fn render_shaped_cell_slice(
    spans: &[InlineSpan],
    span_indices: Range<usize>,
    segment_idx: Option<usize>,
    fixed_height: Option<Pixels>,
    tcx: TableCellRenderContext,
) -> AnyElement {
    let spans = spans.to_vec();
    let source_line = tcx.source_line;
    let cell_idx = tcx.cell_idx;
    let col_range = tcx.col_range;
    let font_size = tcx.font_size;
    let line_height = tcx.line_height;
    let is_active_cell = tcx.is_active_cell;
    let is_disclosure_cell = tcx.is_disclosure_cell;
    let disclosure_col = tcx.disclosure_col;
    let is_selection_disclosure = tcx.is_selection_disclosure;
    let ime_preedit_cols = tcx.ime_preedit_cols;
    let selection = tcx.selection;
    let is_dragging = tcx.is_dragging;
    let is_focused = tcx.is_focused;
    let cursor_col = tcx.cursor_col;
    let cursor_opacity = tcx.cursor_opacity;
    let align = tcx.align;
    let hovered_link_range = tcx.hovered_link_range;
    let highlights = tcx.highlights.to_vec();
    let buffer_revision = tcx.buffer_revision;
    let painted_lines = tcx.painted_lines.cloned();
    let shaped_rows = tcx.shaped_rows.cloned();
    let math_runs = collect_math_runs(
        &spans,
        is_disclosure_cell,
        disclosure_col,
        false,
        is_selection_disclosure,
    );

    let elem = canvas(
        move |bounds, window, cx| {
            let theme = cx.theme();
            let cursor_color = theme.cursor.opacity(cursor_opacity);
            let selection_color = theme.selection;
            let text_align = table_alignment_to_text_align(align);
            let scx =
                LineShapingContext::new(theme, None, false, is_disclosure_cell, disclosure_col)
                    .with_selection_disclosure(is_selection_disclosure)
                    .with_ime_preedit(ime_preedit_cols);
            let cell_wrap_width = Some(bounds.size.width);
            let prepaint_key = ShapedLineKey::new(
                buffer_revision,
                source_line.index(),
                Some(cell_idx),
                theme,
                font_size,
                cell_wrap_width,
                None,
                &scx,
                hovered_link_range,
            )
            .with_segment(segment_idx);
            let Some(cached) = shape_line_or_cached(
                &prepaint_key,
                &spans,
                scx,
                hovered_link_range,
                font_size,
                cell_wrap_width,
                window.text_system(),
                &window.text_style(),
                shaped_rows.as_ref(),
            ) else {
                return ShapedTextPrepaintState::None;
            };

            let Some(wrapped_line) = cached.wrapped_line else {
                let empty_origin_y =
                    bounds.origin.y + (bounds.size.height - line_height).max(px(0.0)) / 2.0;
                let empty_metrics = WrappedRowMetrics::empty(line_height);
                if let Some(cache) = &painted_lines {
                    let mut cache_ref = cache.borrow_mut();
                    if segment_idx.is_some() {
                        cache_ref.record_flow_segment(
                            source_line,
                            Some(cell_idx),
                            is_disclosure_cell,
                            disclosure_col,
                            is_selection_disclosure,
                            PaintedFlowSegment::Text {
                                text_bounds: bounds,
                                origin: point(bounds.origin.x, empty_origin_y),
                                text_align,
                                wrapped_line: None,
                                row_metrics: empty_metrics,
                                span_indices: span_indices.clone(),
                            },
                        );
                    } else {
                        cache_ref.record_cell(
                            source_line,
                            cell_idx,
                            PaintedCellGeometry {
                                text_bounds: bounds,
                                origin: point(bounds.origin.x, empty_origin_y),
                                line_height,
                                text_align,
                                wrapped_line: None,
                                row_metrics: empty_metrics,
                                is_disclosure_cell,
                                disclosure_col,
                                is_selection_disclosure,
                            },
                        );
                    }
                }
                let caret_bounds = if is_active_cell
                    && is_focused
                    && selection.is_empty()
                    && !is_dragging
                    && cursor_opacity > 0.01
                {
                    let (caret_w, caret_h) = calculate_caret_size(font_size, line_height);
                    let caret_x = align_quad_origin_x(
                        bounds.origin.x,
                        bounds.size.width,
                        px(0.0),
                        text_align,
                    )
                    .round();
                    let caret_y = (bounds.origin.y + (bounds.size.height - caret_h) / 2.0).round();
                    Some(Bounds::new(
                        point(caret_x, caret_y),
                        size(caret_w, caret_h.round()),
                    ))
                } else {
                    None
                };
                return ShapedTextPrepaintState::Empty {
                    caret_bounds,
                    cursor_color,
                };
            };

            let center_display = !spans_have_non_math_content(
                &spans,
                is_disclosure_cell,
                disclosure_col,
                false,
                is_selection_disclosure,
            );
            let row_metrics = WrappedRowMetrics::compute(
                &wrapped_line,
                line_height,
                &math_runs,
                font_size,
                center_display,
            );
            let total_text_h = row_metrics.total_height();
            let origin_y = bounds.origin.y + (bounds.size.height - total_text_h).max(px(0.0)) / 2.0;
            let origin = point(bounds.origin.x, origin_y);
            let math_paints = math_paints_for_row(
                &math_runs,
                &wrapped_line,
                &row_metrics,
                origin,
                bounds.size.width,
                text_align,
                font_size,
                theme.text_primary,
                center_display,
            );
            let scaled_text_paints = collect_and_layout_scaled_text_paints(
                &spans,
                &scx,
                hovered_link_range,
                &wrapped_line,
                &row_metrics,
                origin,
                bounds.size.width,
                text_align,
                font_size,
                &window.text_style(),
                window.text_system(),
            );

            let raw_row_end = col_range.1;
            let selection_quads = compute_selection_quads(
                selection,
                source_line,
                raw_row_end,
                col_range,
                true,
                &spans,
                is_disclosure_cell,
                disclosure_col,
                false,
                is_selection_disclosure,
                &wrapped_line,
                &row_metrics,
                origin,
                text_align,
                bounds.size.width,
            );

            let highlight_quads = compute_highlight_quads(
                &highlights,
                col_range,
                true,
                &spans,
                is_disclosure_cell,
                disclosure_col,
                false,
                is_selection_disclosure,
                &wrapped_line,
                &row_metrics,
                origin,
                text_align,
                bounds.size.width,
                theme,
            );

            let caret_bounds = if is_active_cell
                && is_focused
                && selection.is_empty()
                && !is_dragging
                && cursor_opacity > 0.01
            {
                let target_byte = raw_col_to_visible_byte_with_selection(
                    cursor_col,
                    &spans,
                    is_disclosure_cell,
                    disclosure_col,
                    false,
                    is_selection_disclosure,
                );
                row_metrics
                    .aligned_position_for_index(
                        &wrapped_line,
                        target_byte,
                        origin,
                        bounds.size.width,
                        text_align,
                    )
                    .map(|(caret_pos, row_h)| {
                        let (caret_w, caret_h) = calculate_caret_size(font_size, line_height);
                        let caret_x = caret_pos.x.round();
                        let caret_y = (caret_pos.y + (row_h - caret_h) / 2.0).round();
                        Bounds::new(point(caret_x, caret_y), size(caret_w, caret_h.round()))
                    })
            } else {
                None
            };

            let row_heights = row_metrics.row_heights().to_vec();
            if let Some(cache) = &painted_lines {
                let mut cache_ref = cache.borrow_mut();
                if segment_idx.is_some() {
                    cache_ref.record_flow_segment(
                        source_line,
                        Some(cell_idx),
                        is_disclosure_cell,
                        disclosure_col,
                        is_selection_disclosure,
                        PaintedFlowSegment::Text {
                            text_bounds: bounds,
                            origin,
                            text_align,
                            wrapped_line: Some(Arc::clone(&wrapped_line)),
                            row_metrics,
                            span_indices: span_indices.clone(),
                        },
                    );
                } else {
                    cache_ref.record_cell(
                        source_line,
                        cell_idx,
                        PaintedCellGeometry {
                            text_bounds: bounds,
                            origin,
                            line_height,
                            text_align,
                            wrapped_line: Some(Arc::clone(&wrapped_line)),
                            row_metrics,
                            is_disclosure_cell,
                            disclosure_col,
                            is_selection_disclosure,
                        },
                    );
                }
            }

            ShapedTextPrepaintState::Shaped {
                wrapped_line,
                row_heights,
                origin,
                text_align,
                clip_bounds: Some(bounds),
                math_paints,
                scaled_text_paints,
                highlight_quads,
                selection_quads,
                selection_color,
                caret_bounds,
                cursor_color,
            }
        },
        move |_bounds, prepaint, window, cx| {
            paint_shaped_text(prepaint, line_height, window, cx);
        },
    );

    if let Some(h) = fixed_height {
        elem.w_full().h(h).into_any_element()
    } else {
        elem.size_full().into_any_element()
    }
}
