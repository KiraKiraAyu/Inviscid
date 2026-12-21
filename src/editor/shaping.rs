use gpui::*;

mod cache;
mod hit_test;
mod painter;
mod row_metrics;
pub(crate) mod runs;
mod wrap;

/// Horizontal space reserved for the outer blockquote border and inset.
pub(crate) const QUOTE_GUTTER: Pixels = px(18.0);
/// Vertical space added at the first and last line of a quote group.
pub(crate) const QUOTE_EDGE_PADDING: Pixels = px(4.0);

pub use crate::ui::cursor::calculate_caret_size;

pub(crate) use cache::ShapedRowCache;
#[cfg(test)]
pub(crate) use cache::shape_spans_with_atoms;

pub(crate) use hit_test::{
    SpanLayoutContext, TableLayoutInfo, calculate_col_from_point,
    calculate_col_from_point_on_visual_row, calculate_col_from_spans,
    calculate_col_from_spans_on_visual_row, calculate_pos_and_row_height_from_col,
    calculate_pos_from_col, calculate_table_cell_col_from_point, caret_visual_y_in_spans_cached,
    col_from_painted_text, find_link_at_pixel_point, find_link_in_painted_text,
    find_link_in_table_row, get_visual_line_info,
};

pub(crate) use painter::{
    TableCellRenderContext, aligned_position_in_wrapped_line, render_shaped_cell_canvas,
    render_shaped_cell_slice, render_shaped_line, render_shaped_line_slice,
};
#[cfg(test)]
pub(crate) use painter::{compute_highlight_quads, compute_selection_quads, math_paints_for_row};

#[cfg(test)]
pub(crate) use row_metrics::collect_math_runs;
pub(crate) use row_metrics::{WrappedRowMetrics, align_quad_origin_x};

#[cfg(test)]
pub(crate) use runs::build_line_runs;
#[cfg(test)]
pub(super) use runs::preparation_metrics;
pub(crate) use runs::{LineShapingContext, raw_col_to_visible_byte_with_selection};

pub(crate) use wrap::{
    TABLE_CELL_MIN_WIDTH, TABLE_CELL_PADDING_X, calculate_table_row_height_cached,
    calculate_visual_lines_for_spans, compute_table_cell_boxes, math_render_size,
    measure_spans_block_height, shape_table_cell_metrics, table_alignment_to_text_align,
    table_cell_index_for_x, table_row_content_rect,
};
pub use wrap::{
    calculate_table_row_height_with_metrics, calculate_visual_lines_with_runs,
    calculate_wrapped_visual_lines_with_runs_fallback, char_advance_ratio_with_mono,
    compute_content_width, compute_content_width_for, effective_content_width,
    quote_content_indent_px, table_cell_font_metrics_for,
};
