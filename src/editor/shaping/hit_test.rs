use gpui::*;
use std::cell::RefCell;
use std::rc::Rc;

use crate::editor::geometry::PaintedTextGeometryRef;
use crate::markdown::{InlineSpan, ParsedLine};
use crate::theme::Theme;

use super::cache::{ShapedLineKey, ShapedRowCache, shape_line_or_cached, shape_spans_with_atoms};
use super::row_metrics::WrappedRowMetrics;
use super::runs::{
    LineShapingContext, raw_col_to_visible_byte_with_selection,
    visible_byte_to_raw_col_with_selection,
};
use super::wrap::{
    compute_table_cell_boxes, shape_table_cell_metrics, table_alignment_to_text_align,
    table_cell_font_metrics_for, table_cell_index_for_x, table_row_content_rect,
};

/// Computes `(caret_y_offset, caret_row_height, total_block_height)` for `col` within `spans`,
/// reusing [`ShapedRowCache`] whenever available and honoring per-row inline math heights.
#[allow(clippy::too_many_arguments)]
pub(crate) fn caret_visual_y_in_spans_cached(
    line_idx: usize,
    cell_idx: Option<usize>,
    buffer_revision: u64,
    spans: &[InlineSpan],
    col: usize,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    override_color: Option<Hsla>,
    scx: LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    text_system: &Rc<WindowTextSystem>,
    shaped_rows: Option<&Rc<RefCell<ShapedRowCache>>>,
) -> Option<(Pixels, Pixels, Pixels)> {
    let key = ShapedLineKey::new(
        buffer_revision,
        line_idx,
        cell_idx,
        scx.theme,
        font_size,
        wrap_width,
        override_color,
        &scx,
        hovered_link_range,
    );
    let cached = shape_line_or_cached(
        &key,
        spans,
        scx,
        hovered_link_range,
        font_size,
        wrap_width,
        text_system,
        &TextStyle::default(),
        shaped_rows,
    )?;
    let Some(wrapped) = cached.wrapped_line.as_deref() else {
        return Some((px(0.0), line_height, line_height));
    };
    let row_metrics =
        WrappedRowMetrics::compute_for_spans(wrapped, line_height, spans, &scx, font_size);
    let target_byte = raw_col_to_visible_byte_with_selection(
        col,
        spans,
        scx.is_active_caret,
        scx.cursor_col,
        scx.is_source,
        scx.is_selection_disclosure,
    );
    if let Some(row) = row_metrics.row_for_byte(target_byte) {
        Some((row.y_offset, row.height, row_metrics.total_height()))
    } else if target_byte > 0 {
        let last = row_metrics.rows().last()?;
        Some((last.y_offset, last.height, row_metrics.total_height()))
    } else {
        let first = row_metrics.rows().first()?;
        Some((first.y_offset, first.height, row_metrics.total_height()))
    }
}

/// Computes `(relative_position, visual_row_height)` for `col` on a parsed line.
pub fn calculate_pos_and_row_height_from_col(
    col: usize,
    parsed: &ParsedLine,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    scx: LineShapingContext,
    window: &mut Window,
) -> (Point<Pixels>, Pixels) {
    if parsed.raw_text.is_empty() {
        return (Point::default(), line_height);
    }

    let Some(lines) = shape_spans_with_atoms(
        &parsed.spans,
        scx,
        None,
        font_size,
        wrap_width,
        window.text_system(),
        &window.text_style(),
    ) else {
        return (Point::default(), line_height);
    };
    if lines.is_empty() {
        return (Point::default(), line_height);
    }

    let target_byte = raw_col_to_visible_byte_with_selection(
        col,
        &parsed.spans,
        scx.is_active_caret,
        scx.cursor_col,
        scx.is_source,
        scx.is_selection_disclosure,
    );

    let mut y_offset = px(0.0);
    for line in lines.iter() {
        let row_metrics =
            WrappedRowMetrics::compute_for_spans(line, line_height, &parsed.spans, &scx, font_size);
        if let Some(row) = row_metrics.row_for_byte(target_byte) {
            let x = line.unwrapped_layout.x_for_index(target_byte) - row.x_start;
            return (point(x, y_offset + row.y_offset), row.height);
        }
        y_offset += row_metrics.total_height();
    }

    (Point::default(), line_height)
}

pub fn calculate_pos_from_col(
    col: usize,
    parsed: &ParsedLine,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    scx: LineShapingContext,
    window: &mut Window,
) -> Point<Pixels> {
    calculate_pos_and_row_height_from_col(
        col,
        parsed,
        font_size,
        line_height,
        wrap_width,
        scx,
        window,
    )
    .0
}

/// Returns `(current_visual_line_idx, total_visual_lines)` for a given buffer column on a line.
pub fn get_visual_line_info(
    col: usize,
    parsed: &ParsedLine,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    scx: LineShapingContext,
    window: &mut Window,
) -> (usize, usize) {
    if parsed.raw_text.is_empty() {
        return (0, 1);
    }

    let Some(lines) = shape_spans_with_atoms(
        &parsed.spans,
        scx,
        None,
        font_size,
        wrap_width,
        window.text_system(),
        &window.text_style(),
    ) else {
        return (0, 1);
    };
    if lines.is_empty() {
        return (0, 1);
    }

    let target_byte = raw_col_to_visible_byte_with_selection(
        col,
        &parsed.spans,
        scx.is_active_caret,
        scx.cursor_col,
        scx.is_source,
        scx.is_selection_disclosure,
    );

    let total_visual_lines = lines
        .iter()
        .map(|l| l.wrap_boundaries.len() + 1)
        .sum::<usize>()
        .max(1);

    let mut visual_offset = 0;
    for line in lines.iter() {
        let row_metrics =
            WrappedRowMetrics::compute_for_spans(line, line_height, &parsed.spans, &scx, font_size);
        if let Some(row) = row_metrics.row_for_byte(target_byte) {
            return (visual_offset + row.row_idx, total_visual_lines);
        }
        visual_offset += row_metrics.row_count();
    }
    (total_visual_lines.saturating_sub(1), total_visual_lines)
}

/// Layout and alignment geometry context for inline spans.
#[derive(Clone, Copy)]
pub struct SpanLayoutContext<'a> {
    pub font_size: Pixels,
    pub line_height: Pixels,
    pub wrap_width: Option<Pixels>,
    pub text_align: TextAlign,
    pub total_raw_len: usize,
    pub scx: LineShapingContext<'a>,
}

impl<'a> SpanLayoutContext<'a> {
    pub fn new(
        font_size: Pixels,
        line_height: Pixels,
        wrap_width: Option<Pixels>,
        text_align: TextAlign,
        total_raw_len: usize,
        scx: LineShapingContext<'a>,
    ) -> Self {
        Self {
            font_size,
            line_height,
            wrap_width,
            text_align,
            total_raw_len,
            scx,
        }
    }
}

/// Table row structure, chrome, and disclosure metadata for fallback hit-testing.
#[derive(Clone, Copy)]
pub struct TableLayoutInfo<'a> {
    pub row_w: Pixels,
    pub row_h: Pixels,
    pub cells: &'a [crate::markdown::TableCell],
    pub alignments: &'a [crate::markdown::TableAlignment],
    pub is_header: bool,
    pub is_last_row: bool,
    pub quote_top_padding: Pixels,
    pub quote_bottom_padding: Pixels,
    pub base_font_size: f32,
    pub line_height: f32,
    pub is_disclosure_line: bool,
    pub disclosure_col: usize,
    pub is_selection_disclosure: bool,
    pub ime_preedit_cols: Option<(usize, usize)>,
    pub hovered_link_range: Option<(usize, usize)>,
}

/// Maps a screen-space point against painted text geometry using per-visual-row alignment
/// and variable row heights.
#[allow(clippy::too_many_arguments)]
pub(crate) fn col_from_painted_text(
    screen_point: Point<Pixels>,
    geom: PaintedTextGeometryRef<'_>,
    spans: &[InlineSpan],
    total_raw_len: usize,
    is_source: bool,
    is_active_caret: bool,
    disclosure_col: usize,
    is_selection_disclosure: bool,
) -> usize {
    let Some(wrapped_line) = geom.wrapped_line else {
        return if is_source { 0 } else { total_raw_len };
    };
    let closest_byte = geom.row_metrics.closest_index_for_point(
        wrapped_line,
        screen_point,
        geom.origin,
        geom.text_bounds.size.width,
        geom.text_align,
    );
    visible_byte_to_raw_col_with_selection(
        closest_byte,
        spans,
        is_active_caret,
        disclosure_col,
        is_source,
        total_raw_len,
        is_selection_disclosure,
    )
}

/// Performs subpixel hit-testing on arbitrary `InlineSpan`s to a raw document column.
pub(crate) fn calculate_col_from_spans(
    relative_point: Point<Pixels>,
    spans: &[InlineSpan],
    lcx: SpanLayoutContext,
    window: &mut Window,
) -> usize {
    if spans.is_empty() {
        return 0;
    }

    let Some(lines) = shape_spans_with_atoms(
        spans,
        lcx.scx,
        None,
        lcx.font_size,
        lcx.wrap_width,
        window.text_system(),
        &window.text_style(),
    ) else {
        return 0;
    };

    if lines.is_empty() {
        return if lcx.scx.is_source {
            0
        } else {
            lcx.total_raw_len
        };
    }

    let mut remaining_y = relative_point.y.max(px(0.0));
    let mut chosen_idx = lines.len() - 1;
    let mut chosen_metrics = WrappedRowMetrics::compute_for_spans(
        &lines[chosen_idx],
        lcx.line_height,
        spans,
        &lcx.scx,
        lcx.font_size,
    );
    let mut byte_offset = 0;

    for (idx, line) in lines.iter().enumerate() {
        let metrics = WrappedRowMetrics::compute_for_spans(
            line,
            lcx.line_height,
            spans,
            &lcx.scx,
            lcx.font_size,
        );
        if remaining_y < metrics.total_height() || idx + 1 == lines.len() {
            chosen_idx = idx;
            chosen_metrics = metrics;
            break;
        }
        remaining_y -= metrics.total_height();
        byte_offset += line.unwrapped_layout.len;
    }

    let chosen_line = &lines[chosen_idx];
    let bounds_w = lcx.wrap_width.unwrap_or_else(|| chosen_line.width());
    let closest_byte = byte_offset
        + chosen_metrics.closest_index_for_point(
            chosen_line,
            point(relative_point.x, remaining_y),
            point(px(0.0), px(0.0)),
            bounds_w,
            lcx.text_align,
        );

    visible_byte_to_raw_col_with_selection(
        closest_byte,
        spans,
        lcx.scx.is_active_caret,
        lcx.scx.cursor_col,
        lcx.scx.is_source,
        lcx.total_raw_len,
        lcx.scx.is_selection_disclosure,
    )
}

/// Performs subpixel hit-testing from relative pixel point `(x, y)` to raw column.
pub fn calculate_col_from_point(
    relative_point: Point<Pixels>,
    parsed: &ParsedLine,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    scx: LineShapingContext,
    window: &mut Window,
) -> usize {
    let lcx = SpanLayoutContext::new(
        font_size,
        line_height,
        wrap_width,
        TextAlign::Left,
        parsed.raw_text.chars().count(),
        scx,
    );
    calculate_col_from_spans(relative_point, &parsed.spans, lcx, window)
}

/// Performs subpixel hit-testing on a specific visual row index of arbitrary `InlineSpan`s,
/// honoring per-row variable heights and alignment.
pub(crate) fn calculate_col_from_spans_on_visual_row(
    in_x: Pixels,
    visual_line_idx: usize,
    spans: &[InlineSpan],
    lcx: SpanLayoutContext,
    window: &mut Window,
) -> usize {
    if spans.is_empty() {
        return 0;
    }
    let Some(lines) = shape_spans_with_atoms(
        spans,
        lcx.scx,
        None,
        lcx.font_size,
        lcx.wrap_width,
        window.text_system(),
        &window.text_style(),
    ) else {
        return 0;
    };
    if lines.is_empty() {
        return if lcx.scx.is_source {
            0
        } else {
            lcx.total_raw_len
        };
    }

    let mut remaining_v = visual_line_idx;
    let mut byte_offset = 0;
    for (idx, line) in lines.iter().enumerate() {
        let metrics = WrappedRowMetrics::compute_for_spans(
            line,
            lcx.line_height,
            spans,
            &lcx.scx,
            lcx.font_size,
        );
        let row_count = metrics.row_count();
        if remaining_v < row_count || idx + 1 == lines.len() {
            let row = &metrics.rows()[remaining_v.min(row_count.saturating_sub(1))];
            let bounds_w = lcx.wrap_width.unwrap_or_else(|| line.width());
            let closest_byte = byte_offset
                + metrics.closest_index_for_point(
                    line,
                    point(in_x, row.y_offset + row.height * 0.5),
                    point(px(0.0), px(0.0)),
                    bounds_w,
                    lcx.text_align,
                );
            return visible_byte_to_raw_col_with_selection(
                closest_byte,
                spans,
                lcx.scx.is_active_caret,
                lcx.scx.cursor_col,
                lcx.scx.is_source,
                lcx.total_raw_len,
                lcx.scx.is_selection_disclosure,
            );
        }
        remaining_v -= row_count;
        byte_offset += line.unwrapped_layout.len;
    }
    lcx.total_raw_len
}

/// Performs subpixel hit-testing on a specific visual row index of a parsed prose line.
#[allow(clippy::too_many_arguments)]
pub fn calculate_col_from_point_on_visual_row(
    in_x: Pixels,
    visual_line_idx: usize,
    parsed: &ParsedLine,
    font_size: Pixels,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    scx: LineShapingContext,
    window: &mut Window,
) -> usize {
    let lcx = SpanLayoutContext::new(
        font_size,
        line_height,
        wrap_width,
        TextAlign::Left,
        parsed.raw_text.chars().count(),
        scx,
    );
    calculate_col_from_spans_on_visual_row(in_x, visual_line_idx, &parsed.spans, lcx, window)
}

struct TableCellGeometry<'a> {
    pub cell_idx: usize,
    pub target_cell: &'a crate::markdown::TableCell,
    pub font_size: Pixels,
    pub line_height: Pixels,
    pub text_align: TextAlign,
    pub inner_cell_w: Pixels,
    pub in_cell_x: Pixels,
    pub row_inner_top: Pixels,
    pub row_inner_h: Pixels,
    pub is_disclosure_cell: bool,
}

fn resolve_table_cell_geometry<'a>(
    rel_point: Point<Pixels>,
    table: &'a TableLayoutInfo,
) -> Option<TableCellGeometry<'a>> {
    if table.cells.is_empty() {
        return None;
    }
    let boxes = compute_table_cell_boxes(table.row_w, table.cells.len());
    let cell_idx = table_cell_index_for_x(&boxes, rel_point.x);
    let cell_box = boxes[cell_idx];
    let target_cell = table.cells.get(cell_idx)?;

    let (font_size, line_height) =
        table_cell_font_metrics_for(table.is_header, table.base_font_size, table.line_height);
    let align = table
        .alignments
        .get(cell_idx)
        .copied()
        .unwrap_or(crate::markdown::TableAlignment::None);
    let (top_pad, row_inner_h) = table_row_content_rect(
        table.row_h,
        table.is_header,
        table.is_last_row,
        table.quote_top_padding,
        table.quote_bottom_padding,
        table.base_font_size,
        line_height,
    );
    let is_disclosure_cell = table.is_disclosure_line
        && crate::markdown::table::get_cell_index_for_col(table.cells, table.disclosure_col)
            == cell_idx;

    Some(TableCellGeometry {
        cell_idx,
        target_cell,
        font_size,
        line_height,
        text_align: table_alignment_to_text_align(align),
        inner_cell_w: cell_box.inner_width,
        in_cell_x: (rel_point.x - cell_box.inner_x).max(px(0.0)),
        row_inner_top: top_pad,
        row_inner_h,
        is_disclosure_cell,
    })
}

fn shape_table_cell_fallback<'a>(
    geom: &TableCellGeometry<'_>,
    table: &TableLayoutInfo<'_>,
    theme: &'a Theme,
    window: &mut Window,
) -> Option<(
    LineShapingContext<'a>,
    std::sync::Arc<WrappedLine>,
    WrappedRowMetrics,
    Pixels,
)> {
    let scx = LineShapingContext::new(
        theme,
        None,
        false,
        geom.is_disclosure_cell,
        table.disclosure_col,
    )
    .with_selection_disclosure(table.is_selection_disclosure)
    .with_ime_preedit(table.ime_preedit_cols);
    let shaped = shape_table_cell_metrics(
        &geom.target_cell.spans,
        scx,
        table.hovered_link_range,
        geom.font_size,
        geom.line_height,
        geom.inner_cell_w,
        geom.row_inner_top,
        geom.row_inner_h,
        None,
        Some(geom.cell_idx),
        0,
        None,
        window.text_system(),
        &window.text_style(),
    );
    let wrapped = shaped.wrapped_line?;
    Some((scx, wrapped, shaped.row_metrics, shaped.origin_y))
}

pub fn calculate_table_cell_col_from_point(
    rel_point: Point<Pixels>,
    table: TableLayoutInfo,
    theme: &Theme,
    window: &mut Window,
) -> usize {
    let Some(geom) = resolve_table_cell_geometry(rel_point, &table) else {
        return 0;
    };
    let target_cell = geom.target_cell;
    if target_cell.raw_content.is_empty() || target_cell.spans.is_empty() {
        return target_cell.col_range.0;
    }
    let Some((scx, wrapped, row_metrics, origin_y)) =
        shape_table_cell_fallback(&geom, &table, theme, window)
    else {
        return target_cell.col_range.0;
    };
    let text_geom = PaintedTextGeometryRef {
        text_bounds: Bounds::new(
            point(px(0.0), geom.row_inner_top),
            size(geom.inner_cell_w, geom.row_inner_h),
        ),
        origin: point(px(0.0), origin_y),
        text_align: geom.text_align,
        wrapped_line: Some(&wrapped),
        row_metrics: &row_metrics,
    };
    let col = col_from_painted_text(
        point(geom.in_cell_x, rel_point.y),
        text_geom,
        &target_cell.spans,
        target_cell.col_range.1,
        false,
        scx.is_active_caret,
        scx.cursor_col,
        scx.is_selection_disclosure,
    );
    col.clamp(target_cell.col_range.0, target_cell.col_range.1)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn find_link_in_painted_text(
    source_line: crate::buffer::SourceLine,
    screen_point: Point<Pixels>,
    geom: PaintedTextGeometryRef<'_>,
    spans: &[InlineSpan],
    is_source: bool,
    is_active_caret: bool,
    disclosure_col: usize,
    is_selection_disclosure: bool,
) -> Option<crate::editor::HoveredLink> {
    let wrapped_line = geom.wrapped_line?;
    if spans.is_empty() {
        return None;
    }
    if screen_point.y < geom.origin.y
        || screen_point.y > geom.origin.y + geom.row_metrics.total_height()
    {
        return None;
    }
    let row = geom.row_metrics.row_for_y(screen_point.y - geom.origin.y);
    let row_ox = geom.row_metrics.row_origin_x(
        geom.origin.x,
        geom.text_bounds.size.width,
        row,
        geom.text_align,
    );
    if screen_point.x < row_ox || screen_point.x > row_ox + row.width + px(4.0) {
        return None;
    }

    let closest_byte = geom.row_metrics.closest_index_for_point(
        wrapped_line,
        screen_point,
        geom.origin,
        geom.text_bounds.size.width,
        geom.text_align,
    );

    let mut cur_byte = 0;
    for span in spans {
        let is_visible = span.is_visible_for_selection(
            is_active_caret,
            disclosure_col,
            is_source,
            is_selection_disclosure,
        );
        if !is_visible || span.text.is_empty() {
            continue;
        }

        let span_len = span
            .rendered_text(is_active_caret, disclosure_col, is_source)
            .len();
        let span_end_byte = cur_byte + span_len;

        if closest_byte >= cur_byte
            && closest_byte <= span_end_byte
            && span.is_link
            && !span.is_image
            && let Some(url) = &span.link_url
        {
            return Some(crate::editor::HoveredLink {
                url: url.clone(),
                line: source_line,
                col_range: span.link_range.unwrap_or(span.group_range),
            });
        }

        cur_byte = span_end_byte;
    }

    None
}

fn find_link_at_spans(
    source_line: crate::buffer::SourceLine,
    relative_point: Point<Pixels>,
    spans: &[InlineSpan],
    lcx: SpanLayoutContext,
    window: &mut Window,
) -> Option<crate::editor::HoveredLink> {
    if relative_point.x < px(0.0) || relative_point.y < px(0.0) || spans.is_empty() {
        return None;
    }

    let lines = shape_spans_with_atoms(
        spans,
        lcx.scx,
        None,
        lcx.font_size,
        lcx.wrap_width,
        window.text_system(),
        &window.text_style(),
    )?;
    let wrapped_line = lines.first()?;
    let row_metrics = WrappedRowMetrics::compute_for_spans(
        wrapped_line,
        lcx.line_height,
        spans,
        &lcx.scx,
        lcx.font_size,
    );
    let bounds_w = lcx.wrap_width.unwrap_or_else(|| wrapped_line.width());
    let geom = PaintedTextGeometryRef {
        text_bounds: Bounds::new(
            point(px(0.0), px(0.0)),
            size(bounds_w, row_metrics.total_height()),
        ),
        origin: point(px(0.0), px(0.0)),
        text_align: lcx.text_align,
        wrapped_line: Some(wrapped_line),
        row_metrics: &row_metrics,
    };

    find_link_in_painted_text(
        source_line,
        relative_point,
        geom,
        spans,
        lcx.scx.is_source,
        lcx.scx.is_active_caret,
        lcx.scx.cursor_col,
        lcx.scx.is_selection_disclosure,
    )
}

pub fn find_link_in_table_row(
    source_line: crate::buffer::SourceLine,
    rel_point: Point<Pixels>,
    table: TableLayoutInfo,
    theme: &Theme,
    window: &mut Window,
) -> Option<crate::editor::HoveredLink> {
    let geom = resolve_table_cell_geometry(rel_point, &table)?;
    let target_cell = geom.target_cell;
    if !target_cell
        .spans
        .iter()
        .any(|s| s.is_link && !s.is_image && s.link_url.is_some())
    {
        return None;
    }
    let (scx, wrapped, row_metrics, origin_y) =
        shape_table_cell_fallback(&geom, &table, theme, window)?;
    let text_geom = PaintedTextGeometryRef {
        text_bounds: Bounds::new(
            point(px(0.0), geom.row_inner_top),
            size(geom.inner_cell_w, geom.row_inner_h),
        ),
        origin: point(px(0.0), origin_y),
        text_align: geom.text_align,
        wrapped_line: Some(&wrapped),
        row_metrics: &row_metrics,
    };
    find_link_in_painted_text(
        source_line,
        point(geom.in_cell_x, rel_point.y),
        text_geom,
        &target_cell.spans,
        false,
        scx.is_active_caret,
        scx.cursor_col,
        scx.is_selection_disclosure,
    )
}

pub fn find_link_at_pixel_point(
    source_line: crate::buffer::SourceLine,
    relative_point: Point<Pixels>,
    parsed: &ParsedLine,
    lcx: SpanLayoutContext,
    window: &mut Window,
) -> Option<crate::editor::HoveredLink> {
    find_link_at_spans(source_line, relative_point, &parsed.spans, lcx, window)
}
