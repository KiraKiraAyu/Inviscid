use gpui::*;

use crate::buffer::{LineSource, SourceLine};
use crate::editor::LineRenderContext;
use crate::editor::geometry::{IMAGE_SOURCE_GAP, table_row_margin};
use crate::editor::shaping::{
    LineShapingContext, TABLE_CELL_MIN_WIDTH, TABLE_CELL_PADDING_X, TableCellRenderContext,
    calculate_table_row_height_cached, compute_table_cell_boxes, measure_spans_block_height,
    render_shaped_cell_canvas, render_shaped_cell_slice, table_cell_font_metrics_for,
};
use crate::markdown::{
    InlineFlowSegment, TableAlignment, TableCell, collect_inline_images, has_inline_images,
    segment_spans_for_flow, table,
};

use super::image::{CardAlign, render_image_preview_card};

pub(super) fn render_table_row(
    source_line: SourceLine,
    lines: &(impl LineSource + ?Sized),
    lrc: &LineRenderContext,
    is_header: bool,
    is_delimiter: bool,
    alignments: &[TableAlignment],
    cells: &[TableCell],
) -> AnyElement {
    if is_delimiter {
        // Table delimiter row is visually hidden in Live Preview
        return div().h(px(0.0)).into_any_element();
    }

    let line_idx = source_line.index();
    let theme = lrc.theme;
    let is_active = lrc.is_active_line;
    let is_focused = lrc.is_focused;
    let selection = lrc.selection;

    let active_cell_idx = if is_active && is_focused {
        Some(table::get_cell_index_for_col(cells, selection.head.col))
    } else {
        None
    };
    let disclosure_cell_idx = if lrc.is_disclosure_line {
        Some(table::get_cell_index_for_col(cells, lrc.disclosure_col))
    } else {
        None
    };

    let num_cells = cells.len();
    let hovered_link_range = lrc.hovered_link.and_then(|hl| {
        if hl.line == source_line {
            Some(hl.col_range)
        } else {
            None
        }
    });

    let row_h = calculate_table_row_height_cached(
        cells,
        is_header,
        lrc.is_disclosure_line,
        lrc.disclosure_col,
        lrc.content_width,
        lrc.text_system,
        lrc.is_selection_disclosure,
        lrc.ime_preedit_cols,
        lrc.font_size,
        lrc.line_height,
        Some(source_line),
        lrc.buffer_revision,
        theme,
        hovered_link_range,
        lrc.shaped_rows,
        lrc.doc_path,
    );

    let mut row_elem = div()
        .relative()
        .w_full()
        .min_h(row_h)
        .h(row_h)
        .border_l_1()
        .border_r_1()
        .border_color(theme.table_border)
        .flex()
        .flex_row();

    let table_margin = table_row_margin(lrc.font_size);
    if is_header {
        row_elem = row_elem
            .mt(table_margin)
            .border_t_1()
            .border_b_2()
            .bg(theme.table_header_bg)
            .rounded_t(px(6.0));
    } else {
        let row_bg = if line_idx.is_multiple_of(2) {
            theme.table_alt_bg
        } else {
            gpui::transparent_black()
        };

        let is_last_row = table::is_last_table_row(lines, source_line);

        row_elem = row_elem.border_b_1().bg(row_bg);
        if is_last_row {
            row_elem = row_elem.rounded_b(px(6.0)).mb(table_margin);
        }
    }

    let (font_size, line_height) =
        table_cell_font_metrics_for(is_header, lrc.font_size, lrc.line_height);
    let cell_boxes = compute_table_cell_boxes(lrc.content_width, num_cells);

    for (c_idx, cell) in cells.iter().enumerate() {
        let inner_cell_w = cell_boxes[c_idx].inner_width;
        let align = alignments
            .get(c_idx)
            .copied()
            .unwrap_or(TableAlignment::None);
        let is_last = c_idx + 1 == num_cells;
        let is_active_cell = active_cell_idx == Some(c_idx);
        let is_disclosure_cell = disclosure_cell_idx == Some(c_idx);
        let tcx = TableCellRenderContext {
            source_line,
            cell_idx: c_idx,
            col_range: cell.col_range,
            theme,
            font_size,
            line_height,
            is_active_cell,
            is_disclosure_cell,
            // Disclosure must match what `get_line_layout_height` measured this row with;
            // the caret target stays on the live caret column.
            disclosure_col: lrc.disclosure_col,
            is_selection_disclosure: lrc.is_selection_disclosure,
            ime_preedit_cols: lrc.ime_preedit_cols,
            selection,
            is_dragging: lrc.is_dragging,
            is_focused,
            cursor_col: selection.head.col,
            cursor_opacity: lrc.cursor_opacity,
            align,
            hovered_link_range,
            highlights: lrc.highlights,
            buffer_revision: lrc.buffer_revision,
            painted_lines: lrc.painted_lines,
            shaped_rows: lrc.shaped_rows,
        };
        row_elem = row_elem.child(render_table_cell(cell, is_last, inner_cell_w, lrc, tcx));
    }

    row_elem.into_any_element()
}

fn render_table_cell(
    cell: &TableCell,
    is_last: bool,
    inner_cell_w: Pixels,
    lrc: &LineRenderContext,
    tcx: TableCellRenderContext,
) -> impl IntoElement {
    let theme = tcx.theme;
    let content = if has_inline_images(&cell.spans) {
        let card_align = match tcx.align {
            TableAlignment::Center => CardAlign::Center,
            TableAlignment::Right => CardAlign::Right,
            _ => CardAlign::Left,
        };
        let scx = LineShapingContext::new(
            theme,
            None,
            false,
            tcx.is_disclosure_cell,
            tcx.disclosure_col,
        )
        .with_selection_disclosure(tcx.is_selection_disclosure)
        .with_ime_preedit(tcx.ime_preedit_cols);
        let cell_font = font(crate::platform::platform_ui_font());
        let source_line = tcx.source_line;
        let cell_idx = tcx.cell_idx;
        let disclosure_col = tcx.disclosure_col;
        let is_selection_disclosure = tcx.is_selection_disclosure;
        let is_disclosure_cell = tcx.is_disclosure_cell;
        let painted_lines = tcx.painted_lines.cloned();

        if is_disclosure_cell {
            let (_, text_h) = measure_spans_block_height(
                &cell.spans,
                scx,
                tcx.hovered_link_range,
                cell_font,
                tcx.font_size,
                tcx.line_height,
                inner_cell_w,
                true,
                lrc.text_system,
                false,
                Some(source_line),
                Some(cell_idx),
                None,
                tcx.buffer_revision,
                theme,
                None,
                tcx.shaped_rows,
            );
            let text_canvas =
                render_shaped_cell_slice(&cell.spans, 0..cell.spans.len(), None, Some(text_h), tcx);
            let mut col = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(IMAGE_SOURCE_GAP)
                .child(text_canvas);
            for img_ref in collect_inline_images(&cell.spans) {
                col = col.child(render_image_preview_card(
                    source_line,
                    Some(cell_idx),
                    &img_ref.alt,
                    &img_ref.url,
                    img_ref.size_hint,
                    img_ref.group_range,
                    inner_cell_w,
                    lrc.font_size,
                    card_align,
                    false,
                    true,
                    disclosure_col,
                    is_selection_disclosure,
                    lrc.doc_path,
                    theme,
                    lrc.catalog,
                    painted_lines.clone(),
                ));
            }
            col.into_any_element()
        } else {
            let mut col = div().w_full().flex().flex_col();
            for segment in segment_spans_for_flow(&cell.spans) {
                match segment {
                    InlineFlowSegment::Text {
                        seg_idx,
                        span_indices,
                        spans,
                    } => {
                        let (_, seg_h) = measure_spans_block_height(
                            spans,
                            scx,
                            tcx.hovered_link_range,
                            cell_font.clone(),
                            tcx.font_size,
                            tcx.line_height,
                            inner_cell_w,
                            true,
                            lrc.text_system,
                            false,
                            Some(source_line),
                            Some(cell_idx),
                            Some(seg_idx),
                            tcx.buffer_revision,
                            theme,
                            None,
                            tcx.shaped_rows,
                        );
                        col = col.child(render_shaped_cell_slice(
                            spans,
                            span_indices,
                            Some(seg_idx),
                            Some(seg_h),
                            tcx.clone(),
                        ));
                    }
                    InlineFlowSegment::Image(img_ref) => {
                        col = col.child(render_image_preview_card(
                            source_line,
                            Some(cell_idx),
                            &img_ref.alt,
                            &img_ref.url,
                            img_ref.size_hint,
                            img_ref.group_range,
                            inner_cell_w,
                            lrc.font_size,
                            card_align,
                            true,
                            false,
                            disclosure_col,
                            is_selection_disclosure,
                            lrc.doc_path,
                            theme,
                            lrc.catalog,
                            painted_lines.clone(),
                        ));
                    }
                }
            }
            col.into_any_element()
        }
    } else {
        render_shaped_cell_canvas(&cell.spans, tcx)
    };

    let mut cell_elem = div()
        .flex_1()
        .min_w(TABLE_CELL_MIN_WIDTH)
        .h_full()
        .px(TABLE_CELL_PADDING_X)
        .flex()
        .flex_col()
        .justify_center();

    if !is_last {
        cell_elem = cell_elem.border_r_1().border_color(theme.table_cell_border);
    }

    cell_elem.child(content)
}
