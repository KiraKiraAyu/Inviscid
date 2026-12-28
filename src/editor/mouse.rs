use gpui::*;

use crate::buffer::{Position, SourceLine};
use crate::editor::EditorEvent;
use crate::editor::element::EditorElement;
use crate::editor::geometry::PaintedFlowSegment;

use super::{Editor, RenderMode};

#[allow(clippy::too_many_arguments)]
fn hit_test_flow_segments(
    segments: &[PaintedFlowSegment],
    point: Point<Pixels>,
    spans: &[crate::markdown::InlineSpan],
    total_raw_len: usize,
    is_source: bool,
    is_active_caret: bool,
    disclosure_col: usize,
    is_selection_disclosure: bool,
) -> Option<usize> {
    if segments.is_empty() {
        return None;
    }
    let last_bounds = match segments.last().unwrap() {
        PaintedFlowSegment::Text { text_bounds, .. } => text_bounds,
        PaintedFlowSegment::Image { bounds, .. } => bounds,
    };
    if point.y > last_bounds.origin.y + last_bounds.size.height {
        return Some(total_raw_len);
    }

    let chosen = segments
        .iter()
        .find(|seg| {
            let bounds = match seg {
                PaintedFlowSegment::Text { text_bounds, .. } => text_bounds,
                PaintedFlowSegment::Image { bounds, .. } => bounds,
            };
            point.y <= bounds.origin.y + bounds.size.height
        })
        .unwrap_or_else(|| segments.last().unwrap());

    match chosen {
        PaintedFlowSegment::Image { group_range, .. } => Some(group_range.1.min(total_raw_len)),
        PaintedFlowSegment::Text {
            text_bounds,
            origin,
            text_align,
            wrapped_line,
            row_metrics,
            span_indices,
        } => {
            let slice = spans.get(span_indices.clone())?;
            if let Some(wl) = wrapped_line {
                let geom = crate::editor::geometry::PaintedTextGeometryRef {
                    text_bounds: *text_bounds,
                    origin: *origin,
                    text_align: *text_align,
                    wrapped_line: Some(wl),
                    row_metrics,
                };
                Some(super::shaping::col_from_painted_text(
                    point,
                    geom,
                    slice,
                    total_raw_len,
                    is_source,
                    is_active_caret,
                    disclosure_col,
                    is_selection_disclosure,
                ))
            } else {
                Some(slice.last().map_or(total_raw_len, |s| s.span_range.1))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::hit_test_flow_segments;
    use crate::editor::geometry::PaintedFlowSegment;
    use gpui::{Bounds, point, px, size};

    #[test]
    fn hit_test_below_all_flow_segments_returns_total_raw_len() {
        let segments = [
            PaintedFlowSegment::Image {
                bounds: Bounds {
                    origin: point(px(0.0), px(10.0)),
                    size: size(px(40.0), px(20.0)),
                },
                group_range: (0, 4),
            },
            PaintedFlowSegment::Image {
                bounds: Bounds {
                    origin: point(px(0.0), px(40.0)),
                    size: size(px(40.0), px(30.0)),
                },
                group_range: (5, 9),
            },
        ];

        let result = hit_test_flow_segments(
            &segments,
            point(px(5.0), px(71.0)),
            &[],
            12,
            true,
            false,
            0,
            false,
        );

        assert_eq!(result, Some(12));
    }
}

#[allow(clippy::too_many_arguments)]
fn find_link_in_flow_segments(
    source_line: SourceLine,
    segments: &[PaintedFlowSegment],
    point: Point<Pixels>,
    spans: &[crate::markdown::InlineSpan],
    is_source: bool,
    is_active_caret: bool,
    disclosure_col: usize,
    is_selection_disclosure: bool,
) -> Option<super::HoveredLink> {
    for seg in segments {
        let PaintedFlowSegment::Text {
            text_bounds,
            origin,
            text_align,
            wrapped_line: Some(wl),
            row_metrics,
            span_indices,
        } = seg
        else {
            continue;
        };
        if point.y < text_bounds.origin.y
            || point.y > text_bounds.origin.y + text_bounds.size.height
        {
            continue;
        }
        let slice = spans.get(span_indices.clone())?;
        let geom = crate::editor::geometry::PaintedTextGeometryRef {
            text_bounds: *text_bounds,
            origin: *origin,
            text_align: *text_align,
            wrapped_line: Some(wl),
            row_metrics,
        };
        if let Some(link) = super::shaping::find_link_in_painted_text(
            source_line,
            point,
            geom,
            slice,
            is_source,
            is_active_caret,
            disclosure_col,
            is_selection_disclosure,
        ) {
            return Some(link);
        }
    }
    None
}

impl Editor {
    fn math_block_range(&self, line: SourceLine) -> Option<(SourceLine, SourceLine)> {
        let block = crate::markdown::block_at_buffer(&self.buffer, line)?;
        matches!(block.kind, crate::markdown::ProjectedBlockKind::MathBlock)
            .then(|| (block.source_range.start, block.source_range.end - 1))
    }

    fn visual_anchor_for_hidden_line(
        &self,
        layout: &crate::editor::layout::DocumentLayoutCache,
        line: SourceLine,
    ) -> Option<SourceLine> {
        let idx = line.index();
        let previous = (0..idx).rev().find(|&i| {
            layout
                .metrics
                .height(i)
                .is_some_and(|height| height > px(0.0))
        });
        let next = layout.metrics.next_visible_line_after(idx);
        let anchor = SourceLine::new(previous.or(next)?);
        let block = crate::markdown::block_at_buffer(&self.buffer, anchor)?;
        match block.kind {
            crate::markdown::ProjectedBlockKind::CodeBlock { .. }
            | crate::markdown::ProjectedBlockKind::Table { .. } => Some(block.source_range.start),
            _ => Some(anchor),
        }
    }

    /// Resolves target line and buffer column, and if clicking in empty bottom area after a trailing code block, appends a new paragraph
    pub fn find_pos_for_mouse_point_mut(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
    ) -> Position {
        if self.buffer.line_count() == 0 {
            return Position::new(crate::buffer::SourceLine::new(0), 0);
        }

        let total_h = self.layout_snapshot().metrics.total_height();
        let viewport = self.viewport_bounds_val();
        let scroll_top = self.scroll.current_scroll_top;
        let doc_y = point.y - viewport.origin.y + scroll_top + px(self.scroll_origin_y() as f32);

        if self.can_edit()
            && doc_y > total_h - px(16.0)
            && let Some(pos) = crate::markdown::LiveBuffer::new(&mut self.buffer)
                .ensure_trailing_code_fence_newline()
        {
            return pos;
        }

        let pos = self.find_pos_for_mouse_point(point, window);
        if self.render_mode != RenderMode::Source
            && let Some(start_line) = pos.line.checked_sub(1)
            && self
                .layout_snapshot()
                .parsed_lines
                .row(start_line.index())
                .is_some_and(|line| {
                    matches!(
                        line.kind,
                        crate::markdown::BlockKind::MathBlock { is_start: true }
                    )
                })
            && let Some(pos) = crate::markdown::LiveBuffer::new(&mut self.buffer)
                .ensure_math_block_content_line(start_line)
        {
            return pos;
        }

        pos
    }

    /// Computes deterministic on-screen bounds for a document line based on layout cache and viewport
    #[inline]
    pub(crate) fn line_screen_bounds(
        &self,
        source_line: SourceLine,
        viewport: Bounds<Pixels>,
    ) -> Bounds<Pixels> {
        let layout = self.layout_snapshot();
        let content_width = self.content_width(viewport.size.width);
        let container_x =
            viewport.origin.x + (viewport.size.width - content_width).max(px(0.0)) / 2.0;
        let left_offset = if self.render_mode == RenderMode::Source {
            crate::editor::layout::SOURCE_GUTTER_WIDTH
        } else if let Some(row) = layout.parsed_lines.row(source_line.index()) {
            let parsed = &*row;
            crate::editor::geometry::resolve_line_text_spec(
                parsed,
                self.render_mode,
                content_width,
                layout.indent_px(source_line),
                crate::editor::shaping::quote_content_indent_px(parsed, layout.space_width),
                self.font_size,
                self.line_height,
                &crate::theme::DEFAULT_THEME,
            )
            .left_offset
        } else {
            px(0.0)
        };
        let line_doc_top = layout
            .metrics
            .top_relative(source_line.index(), self.scroll.anchor_line)
            .unwrap_or(px(24.0));
        let line_top = viewport.origin.y + line_doc_top - self.scroll.current_scroll_top;
        let line_h = layout
            .metrics
            .height(source_line.index())
            .unwrap_or(px(24.0));
        Bounds {
            origin: gpui::point(container_x + left_offset, line_top),
            size: size((content_width - left_offset).max(px(0.0)), line_h),
        }
    }

    /// Helper to find target line and relative coordinates for a mouse point
    pub(crate) fn find_line_at_point(
        &self,
        point: Point<Pixels>,
        exact_only: bool,
    ) -> Option<(SourceLine, Point<Pixels>, Bounds<Pixels>)> {
        if self.buffer.line_count() == 0 {
            return None;
        }

        let layout = self.layout_snapshot();
        let viewport = self.viewport_bounds_val();
        let scroll_top = self.scroll.current_scroll_top;

        let doc_y = point.y - viewport.origin.y + scroll_top;
        let mut source_line = SourceLine::new(
            layout
                .metrics
                .line_at_relative_y(self.scroll.anchor_line, doc_y)?,
        );
        source_line = source_line.min(SourceLine::new(self.buffer.line_count() - 1));

        if self.is_line_folded(source_line)
            && let Some(header) = self
                .display_map
                .fold_map()
                .folded_regions()
                .iter()
                .find(|r| source_line > r.start_line && source_line <= r.end_line)
                .map(|r| r.start_line)
        {
            source_line = header;
        }

        if exact_only {
            let top = layout
                .metrics
                .top_relative(source_line.index(), self.scroll.anchor_line)?;
            let bottom = top + layout.metrics.height(source_line.index())?;
            if doc_y < top || doc_y > bottom {
                return None;
            }
        }

        if !exact_only && self.render_mode != RenderMode::Source {
            let disclosure_line = self.disclosure_position().line;
            let active_math_block = self.math_block_range(disclosure_line);
            if active_math_block
                .is_some_and(|(start, end)| source_line >= start && source_line <= end)
            {
                // Preserve source rows while the split formula editor is open.
            } else {
                match self.math_block_range(source_line) {
                    Some((start, _)) => source_line = start,
                    None if layout.separator(source_line.index())
                        || matches!(
                            layout.parsed_lines.row(source_line.index())?.kind,
                            crate::markdown::BlockKind::Table {
                                is_delimiter: true,
                                ..
                            }
                        ) =>
                    {
                        if let Some(anchor) =
                            self.visual_anchor_for_hidden_line(&layout, source_line)
                        {
                            source_line = anchor;
                        }
                    }
                    None => {}
                }
            }
        }

        let line_bounds = self.line_screen_bounds(source_line, viewport);

        let rel_point = gpui::point(
            (point.x - line_bounds.origin.x).max(px(0.0)),
            (point.y - line_bounds.origin.y).max(px(0.0)),
        );

        Some((source_line, rel_point, line_bounds))
    }

    fn resolve_table_cell_index(
        &self,
        line: SourceLine,
        line_bounds: Bounds<Pixels>,
        click_x: Pixels,
        num_cells: usize,
    ) -> usize {
        if let Some(idx) = self.find_table_cell_at_x(line, click_x, num_cells) {
            return idx;
        }
        let rel_x = (click_x - line_bounds.origin.x).max(px(0.0));
        let boxes = super::shaping::compute_table_cell_boxes(line_bounds.size.width, num_cells);
        super::shaping::table_cell_index_for_x(&boxes, rel_x)
    }

    #[allow(clippy::too_many_arguments)]
    fn table_layout_info<'a>(
        &self,
        source_line: SourceLine,
        parsed: &'a crate::markdown::ParsedLine,
        line_bounds: Bounds<Pixels>,
        cells: &'a [crate::markdown::TableCell],
        alignments: &'a [crate::markdown::TableAlignment],
        is_header: bool,
        is_disclosure_line: bool,
    ) -> super::shaping::TableLayoutInfo<'a> {
        let hovered_link_range = self
            .hovered_link
            .as_ref()
            .filter(|hl| hl.line == source_line)
            .map(|hl| hl.col_range);
        super::shaping::TableLayoutInfo {
            row_w: line_bounds.size.width,
            row_h: line_bounds.size.height,
            cells,
            alignments,
            is_header,
            is_last_row: !is_header
                && crate::markdown::table::is_last_table_row(&self.buffer, source_line),
            quote_top_padding: parsed
                .quote
                .filter(|q| q.is_start)
                .map_or(px(0.0), |_| crate::editor::shaping::QUOTE_EDGE_PADDING),
            quote_bottom_padding: parsed
                .quote
                .filter(|q| q.is_end)
                .map_or(px(0.0), |_| crate::editor::shaping::QUOTE_EDGE_PADDING),
            base_font_size: self.font_size,
            line_height: self.line_height,
            is_disclosure_line,
            disclosure_col: self.disclosure_col(),
            is_selection_disclosure: self.is_selection_disclosure(),
            ime_preedit_cols: self.ime_preedit_on_line(source_line),
            hovered_link_range,
        }
    }

    /// Resolves target line and buffer column from a mouse point.
    pub fn find_pos_for_mouse_point(&self, point: Point<Pixels>, window: &mut Window) -> Position {
        let (target_line, rel_point, line_bounds) = match self.find_line_at_point(point, false) {
            Some(res) => res,
            None => return Position::new(crate::buffer::SourceLine::new(0), 0),
        };
        let target_line_idx = target_line.index();

        let layout = self.layout_snapshot();
        if self.render_mode == RenderMode::LivePreview
            && crate::markdown::block_at_buffer(&self.buffer, target_line)
                .is_some_and(|block| block.is_closing_fence(target_line))
        {
            return crate::markdown::normalize_buffer_live_cursor(
                &self.buffer,
                Position::new(target_line, 0),
            );
        }
        if let Some(row) = layout.parsed_lines.row(target_line_idx) {
            let parsed = &*row;
            let is_source = self.render_mode == RenderMode::Source;
            if !is_source
                && matches!(
                    parsed.kind,
                    crate::markdown::BlockKind::MathBlock { is_start: true }
                )
                && let Some(block) = crate::markdown::block_at_buffer(&self.buffer, target_line)
                && matches!(block.kind, crate::markdown::ProjectedBlockKind::MathBlock)
                && block.source_range.start == target_line
                && block.source_range.end > block.source_range.start + 1
            {
                return if block.editable_lines.start < block.editable_lines.end {
                    let last_line = SourceLine::new(block.editable_lines.end.index() - 1);
                    Position::new(last_line, self.buffer.line_len(last_line))
                } else {
                    Position::new(block.source_range.start + 1, 0)
                };
            }

            if let crate::markdown::BlockKind::Table {
                cells,
                is_delimiter,
                alignments,
                is_header,
            } = &parsed.kind
                && !is_source
                && !*is_delimiter
                && !cells.is_empty()
            {
                let cell_idx =
                    self.resolve_table_cell_index(target_line, line_bounds, point.x, cells.len());
                let cell = &cells[cell_idx];
                let disclosure_pos = self.disclosure_position();
                let is_disclosure_cell = disclosure_pos.line == target_line
                    && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                        == cell_idx;
                if let Some(segments) =
                    self.painted_flow_segments(target_line, Some(cell_idx), is_disclosure_cell)
                    && let Some(col) = hit_test_flow_segments(
                        &segments,
                        point,
                        &cell.spans,
                        cell.col_range.1,
                        false,
                        is_disclosure_cell,
                        disclosure_pos.col,
                        self.is_selection_disclosure(),
                    )
                {
                    return Position::new(
                        target_line,
                        col.clamp(cell.col_range.0, cell.col_range.1),
                    );
                }
                if let Some(painted) =
                    self.painted_cell_geometry(target_line, cell_idx, is_disclosure_cell)
                {
                    let col = if painted.wrapped_line.is_some() {
                        super::shaping::col_from_painted_text(
                            point,
                            painted.as_text_geometry(),
                            &cell.spans,
                            cell.col_range.1,
                            false,
                            painted.is_disclosure_cell,
                            painted.disclosure_col,
                            painted.is_selection_disclosure,
                        )
                    } else {
                        cell.col_range.0
                    };
                    return Position::new(
                        target_line,
                        col.clamp(cell.col_range.0, cell.col_range.1),
                    );
                }

                let table = self.table_layout_info(
                    target_line,
                    parsed,
                    line_bounds,
                    cells,
                    alignments,
                    *is_header,
                    disclosure_pos.line == target_line,
                );
                let col = super::shaping::calculate_table_cell_col_from_point(
                    rel_point,
                    table,
                    &crate::theme::DEFAULT_THEME,
                    window,
                );
                return Position::new(target_line, col);
            }

            let is_active_caret = self.is_active_disclosure_line(target_line, window);
            let mut col =
                if let Some(painted) = self.painted_line_geometry(target_line, is_active_caret) {
                    if painted.wrapped_line.is_some() {
                        super::shaping::col_from_painted_text(
                            point,
                            painted.as_text_geometry(),
                            &parsed.spans,
                            parsed.raw_text.chars().count(),
                            painted.is_source,
                            painted.is_active_caret,
                            painted.disclosure_col,
                            painted.is_selection_disclosure,
                        )
                    } else if painted.is_source {
                        0
                    } else {
                        parsed.raw_text.chars().count()
                    }
                } else if let Some(segments) =
                    self.painted_flow_segments(target_line, None, is_active_caret)
                {
                    hit_test_flow_segments(
                        &segments,
                        point,
                        &parsed.spans,
                        parsed.raw_text.chars().count(),
                        is_source,
                        is_active_caret,
                        self.disclosure_col(),
                        self.is_selection_disclosure(),
                    )
                    .unwrap_or_else(|| parsed.raw_text.chars().count())
                } else if !is_source
                    && !is_active_caret
                    && crate::markdown::has_inline_images(&parsed.spans)
                {
                    let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
                    let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
                        target_line,
                        &spec,
                        false,
                        &crate::theme::DEFAULT_THEME,
                    );
                    let raw_len = parsed.raw_text.chars().count();
                    let segments = crate::markdown::segment_spans_for_flow(&parsed.spans);
                    let mut remaining_y = (rel_point.y - spec.top_offset).max(px(0.0));
                    let mut resolved = None;
                    let mut seg_font = font(crate::platform::platform_ui_font());
                    if spec.is_heading {
                        seg_font = seg_font.bold();
                    }
                    for segment in &segments {
                        match segment {
                            crate::markdown::InlineFlowSegment::Text { seg_idx, spans, .. } => {
                                let (_, seg_h) = super::shaping::measure_spans_block_height(
                                    spans,
                                    scx,
                                    None,
                                    seg_font.clone(),
                                    spec.font_size,
                                    spec.line_height,
                                    spec.available_width,
                                    self.soft_wrap,
                                    self.text_system.as_ref(),
                                    spec.shaping_mode.is_monospace(),
                                    None,
                                    None,
                                    Some(*seg_idx),
                                    self.buffer.revision(),
                                    &crate::theme::DEFAULT_THEME,
                                    spec.override_color,
                                    None,
                                );
                                if remaining_y <= seg_h {
                                    let lcx = super::shaping::SpanLayoutContext::new(
                                        spec.font_size,
                                        spec.line_height,
                                        wrap_width,
                                        TextAlign::Left,
                                        raw_len,
                                        scx,
                                    );
                                    resolved = Some(super::shaping::calculate_col_from_spans(
                                        gpui::point(rel_point.x, remaining_y),
                                        spans,
                                        lcx,
                                        window,
                                    ));
                                    break;
                                }
                                remaining_y -= seg_h;
                            }
                            crate::markdown::InlineFlowSegment::Image(img) => {
                                let seg_h = crate::editor::render::image::image_card_total_height(
                                    &img.url,
                                    self.buffer.file_path(),
                                    spec.available_width,
                                    self.font_size,
                                );
                                if remaining_y <= seg_h {
                                    resolved = Some(img.group_range.1.min(raw_len));
                                    break;
                                }
                                remaining_y -= seg_h;
                            }
                        }
                    }
                    resolved.unwrap_or(raw_len)
                } else {
                    let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
                    let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
                        target_line,
                        &spec,
                        is_active_caret,
                        &crate::theme::DEFAULT_THEME,
                    );

                    let in_canvas_point =
                        gpui::point(rel_point.x, (rel_point.y - spec.top_offset).max(px(0.0)));

                    super::shaping::calculate_col_from_point(
                        in_canvas_point,
                        parsed,
                        spec.font_size,
                        spec.line_height,
                        wrap_width,
                        scx,
                        window,
                    )
                };
            if !is_source {
                let prefix_len = parsed.syntax_prefix_len();
                if col < prefix_len {
                    col = prefix_len.min(parsed.raw_text.chars().count());
                }
            }
            Position::new(target_line, col)
        } else {
            Position::new(target_line, 0)
        }
    }

    fn code_block_content_bounds(
        &self,
        source_line: crate::buffer::SourceLine,
    ) -> Option<(Position, Position)> {
        let block = crate::markdown::block_at_buffer(&self.buffer, source_line)?;
        if !matches!(
            block.kind,
            crate::markdown::ProjectedBlockKind::CodeBlock { .. }
        ) || !block.is_enclosed_container
        {
            return None;
        }
        let start_line = block.source_range.start + 1;
        let end_line = block.editable_lines.end.checked_sub(1)?;
        if source_line < start_line || source_line > end_line {
            return None;
        }
        Some((
            Position::new(start_line, 0),
            Position::new(end_line, self.buffer.line_len(end_line)),
        ))
    }

    fn math_block_content_bounds(
        &self,
        source_line: crate::buffer::SourceLine,
    ) -> Option<(Position, Position)> {
        if self.render_mode == RenderMode::Source {
            return None;
        }
        let (start, end) = self.math_block_range(source_line)?;
        (start < source_line && source_line < end).then_some((
            Position::new(start + 1, 0),
            Position::new(
                end - 1,
                self.buffer
                    .line_len(crate::buffer::SourceLine::new(end.index() - 1)),
            ),
        ))
    }

    fn clamp_drag_position(&self, pos: Position) -> Position {
        let Some((start, end)) = self.drag_code_block_bounds else {
            return pos;
        };
        pos.max(start).min(end)
    }

    fn is_within_drag_code_block(&self, source_line: crate::buffer::SourceLine) -> bool {
        let Some((start, end)) = self.drag_code_block_bounds else {
            return true;
        };
        source_line >= start.line && source_line <= end.line
    }

    fn drag_mouse_is_within_code_block(&self, mouse_pos: Point<Pixels>) -> bool {
        let Some((line_idx, _, _)) = self.find_line_at_point(mouse_pos, false) else {
            return false;
        };
        self.is_within_drag_code_block(line_idx)
    }

    pub fn stop_drag(&mut self, cx: &mut Context<Self>) {
        if self.is_dragging || self.scroll.is_scrollbar_dragging {
            self.is_dragging = false;
            self.drag_code_block_bounds = None;
            self.drag_scroll_task = None;
            self.scroll.is_scrollbar_dragging = false;
            self.scroll.scrollbar_drag_start_y = None;
            self.scroll.scrollbar_drag_start_scroll = None;
            self.last_mouse_pos = None;
            self.commit_pending_block_trigger_if_left(cx);
            self.last_cursor_action = std::time::Instant::now();
            self.reset_cursor_blink(cx);
            cx.notify();
        }
    }

    pub fn handle_drag_move(
        &mut self,
        mouse_pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scroll.is_scrollbar_dragging {
            let track_h = self.viewport_height();
            let metrics = self.scrollbar_metrics(track_h, self.get_total_content_height());
            let geom = self.scrollbar_thumb_geometry(track_h, metrics);
            self.scroll.is_scrollbar_hovered = self.is_point_over_scrollbar(mouse_pos);

            if let (Some(start_y), Some(start_scroll)) = (
                self.scroll.scrollbar_drag_start_y,
                self.scroll.scrollbar_drag_start_scroll,
            ) {
                let dy = mouse_pos.y - start_y;
                if geom.drag_track_h > px(0.0) {
                    let scroll_delta = (dy / geom.drag_track_h) * metrics.max_scroll;
                    self.scroll_task = None;
                    self.set_scroll_document_y(
                        self.scroll_origin_y() + f64::from(f32::from(start_scroll + scroll_delta)),
                    );
                    self.scroll.last_scroll_action = std::time::Instant::now();
                    cx.emit(EditorEvent::ScrollChanged);
                    cx.notify();
                }
            }
            return;
        }

        if self.is_dragging {
            let prev_head = self.buffer.cursor_pos();
            self.last_mouse_pos = Some(mouse_pos);
            self.last_cursor_action = std::time::Instant::now();
            let pos = self.find_pos_for_mouse_point(mouse_pos, window);
            let within_code_block = self.is_within_drag_code_block(pos.line);
            let pos = self.clamp_drag_position(pos);
            self.buffer.drag_selection_to(pos);
            if within_code_block {
                self.handle_drag_scroll(window);
                self.check_start_drag_scroll(cx);
            } else {
                self.drag_scroll_task = None;
            }
            if self.buffer.cursor_pos() != prev_head {
                cx.emit(crate::editor::EditorEvent::CursorMoved);
            }
            cx.notify();
        }
    }

    pub(crate) fn apply_drag_edge_scroll(&mut self, mouse_y: Pixels) -> bool {
        let viewport = self.viewport_bounds_val();
        let top_edge = viewport.top() + px(40.0);
        let bottom_edge = viewport.bottom() - px(40.0);

        let new_top = if mouse_y < top_edge {
            let dist = f32::from(top_edge - mouse_y).max(0.0);
            let speed = px((dist / 40.0 * 20.0 + 8.0).min(50.0));
            (self.scroll.target_scroll_top - speed).max(self.scroll.min_scroll_top)
        } else if mouse_y > bottom_edge {
            let max_scroll = self.get_max_scroll_top();
            let dist = f32::from(mouse_y - bottom_edge).max(0.0);
            let speed = px((dist / 40.0 * 20.0 + 8.0).min(50.0));
            (self.scroll.target_scroll_top + speed).min(max_scroll)
        } else {
            return false;
        };

        if (new_top - self.scroll.target_scroll_top).abs() > px(0.1) {
            let max = self.get_max_scroll_top();
            self.scroll.cancel_programmatic_target();
            self.scroll.set_direct(new_top, max);
            self.scroll.last_scroll_action = std::time::Instant::now();
            true
        } else {
            false
        }
    }

    /// Scrolls the viewport and expands selection when dragging near or past viewport boundaries.
    pub fn handle_drag_scroll(&mut self, window: &mut Window) {
        if !self.is_dragging {
            return;
        }
        let Some(mouse_pos) = self.last_mouse_pos else {
            return;
        };
        if !self.drag_mouse_is_within_code_block(mouse_pos) {
            self.drag_scroll_task = None;
            return;
        }
        if self.apply_drag_edge_scroll(mouse_pos.y) {
            let pos = self.clamp_drag_position(self.find_pos_for_mouse_point(mouse_pos, window));
            self.buffer.drag_selection_to(pos);
        }
    }

    /// Starts a background task to auto-scroll when dragging near or outside viewport edges.
    pub(crate) fn check_start_drag_scroll(&mut self, cx: &mut Context<Self>) {
        if !self.is_dragging {
            return;
        }
        let Some(mouse_pos) = self.last_mouse_pos else {
            return;
        };
        if !self.drag_mouse_is_within_code_block(mouse_pos) {
            self.drag_scroll_task = None;
            return;
        }
        if self.drag_scroll_task.is_some() {
            return;
        }
        let viewport = self.viewport_bounds_val();
        let top_edge = viewport.top() + px(40.0);
        let bottom_edge = viewport.bottom() - px(40.0);
        if mouse_pos.y < top_edge || mouse_pos.y > bottom_edge {
            let executor = cx.background_executor().clone();
            self.drag_scroll_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    executor.timer(std::time::Duration::from_millis(16)).await;
                    let Ok(still_dragging) = this.update(cx, |editor, cx| {
                        if !editor.is_dragging {
                            return false;
                        }
                        let prev_head = editor.buffer.cursor_pos();
                        let scrolled = editor.step_drag_scroll();
                        if scrolled {
                            if editor.buffer.cursor_pos() != prev_head {
                                cx.emit(crate::editor::EditorEvent::CursorMoved);
                            }
                            cx.emit(crate::editor::EditorEvent::ScrollChanged);
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    }) else {
                        break;
                    };
                    if !still_dragging {
                        break;
                    }
                }
                let _ = this.update(cx, |editor, _cx| {
                    editor.drag_scroll_task = None;
                });
            }));
        }
    }

    /// Advances edge auto-scrolling by one step during mouse drag.
    pub(crate) fn step_drag_scroll(&mut self) -> bool {
        if !self.is_dragging {
            return false;
        }
        let Some(mouse_pos) = self.last_mouse_pos else {
            return false;
        };
        if !self.drag_mouse_is_within_code_block(mouse_pos) {
            return false;
        }

        let scrolled = self.apply_drag_edge_scroll(mouse_pos.y);
        if scrolled && let Some((target_line, _, _)) = self.find_line_at_point(mouse_pos, false) {
            let col = self
                .buffer
                .cursor_pos()
                .col
                .min(self.buffer.line_len(target_line));
            self.buffer
                .drag_selection_to(self.clamp_drag_position(Position::new(target_line, col)));
        }

        scrolled
    }

    /// Resolves whether a mouse point is over a hyperlink span.
    pub fn get_link_at_point(
        &self,
        point: Point<Pixels>,
        window: &mut Window,
    ) -> Option<super::HoveredLink> {
        let (line_idx, rel_point, line_bounds) = self.find_line_at_point(point, true)?;
        let layout = self.layout_snapshot();
        let row = layout.parsed_lines.row(line_idx.index())?;
        let parsed = &*row;

        let is_source = self.render_mode == RenderMode::Source;

        if let crate::markdown::BlockKind::Table {
            cells,
            alignments,
            is_header,
            is_delimiter,
        } = &parsed.kind
            && !is_source
            && !*is_delimiter
            && !cells.is_empty()
        {
            let cell_idx =
                self.resolve_table_cell_index(line_idx, line_bounds, point.x, cells.len());
            let disclosure_pos = self.disclosure_position();
            let is_disclosure_line = disclosure_pos.line == line_idx;
            let is_disclosure_cell = is_disclosure_line
                && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                    == cell_idx;
            if let Some(segments) =
                self.painted_flow_segments(line_idx, Some(cell_idx), is_disclosure_cell)
            {
                return find_link_in_flow_segments(
                    line_idx,
                    &segments,
                    point,
                    &cells[cell_idx].spans,
                    false,
                    is_disclosure_cell,
                    disclosure_pos.col,
                    self.is_selection_disclosure(),
                );
            }
            if let Some(painted) =
                self.painted_cell_geometry(line_idx, cell_idx, is_disclosure_cell)
            {
                return super::shaping::find_link_in_painted_text(
                    line_idx,
                    point,
                    painted.as_text_geometry(),
                    &cells[cell_idx].spans,
                    false,
                    painted.is_disclosure_cell,
                    painted.disclosure_col,
                    painted.is_selection_disclosure,
                );
            }

            let table = self.table_layout_info(
                line_idx,
                parsed,
                line_bounds,
                cells,
                alignments,
                *is_header,
                is_disclosure_line,
            );
            return super::shaping::find_link_in_table_row(
                line_idx,
                rel_point,
                table,
                &crate::theme::DEFAULT_THEME,
                window,
            );
        }

        let is_active_caret = self.is_active_disclosure_line(line_idx, window)
            && self.buffer.selection().is_empty()
            && !self.is_dragging;

        if let Some(painted) = self.painted_line_geometry(line_idx, is_active_caret) {
            if point.y > painted.text_bounds.origin.y + painted.text_bounds.size.height {
                return None;
            }
            return super::shaping::find_link_in_painted_text(
                line_idx,
                point,
                painted.as_text_geometry(),
                &parsed.spans,
                painted.is_source,
                painted.is_active_caret,
                painted.disclosure_col,
                painted.is_selection_disclosure,
            );
        }

        if let Some(segments) = self.painted_flow_segments(line_idx, None, is_active_caret) {
            return find_link_in_flow_segments(
                line_idx,
                &segments,
                point,
                &parsed.spans,
                is_source,
                is_active_caret,
                self.disclosure_col(),
                self.is_selection_disclosure(),
            );
        }

        let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
        let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
            line_idx,
            &spec,
            is_active_caret,
            &crate::theme::DEFAULT_THEME,
        );

        let lcx = super::shaping::SpanLayoutContext::new(
            spec.font_size,
            spec.line_height,
            wrap_width,
            TextAlign::Left,
            parsed.raw_text.chars().count(),
            scx,
        );

        let in_canvas_point =
            gpui::point(rel_point.x, (rel_point.y - spec.top_offset).max(px(0.0)));

        super::shaping::find_link_at_pixel_point(line_idx, in_canvas_point, parsed, lcx, window)
    }

    pub fn open_url(&self, url: &str) {
        let clean_url = url.trim();
        if clean_url.is_empty() {
            return;
        }
        let final_url = if clean_url.starts_with("www.") {
            format!("https://{}", clean_url)
        } else {
            clean_url.to_string()
        };

        crate::platform::open_url_in_browser(&final_url);
    }

    pub(crate) fn register_mouse_listeners(
        element: Stateful<EditorElement>,
        cx: &Context<Editor>,
    ) -> Stateful<EditorElement> {
        element
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if this.handle_scroll_wheel_in_window(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.handle_mouse_down(event, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_context_menu(event.position, window, cx);
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                    this.handle_mouse_move(event, window, cx);
                }),
            )
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    if this.is_dragging || this.scroll.is_scrollbar_dragging || cx.has_active_drag()
                    {
                        return;
                    }
                    if let Some(mouse_pos) = this.last_mouse_pos {
                        this.update_hovered_link(mouse_pos, &event.modifiers, window, cx);
                    }
                }),
            )
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    let mut changed = false;
                    if this.scroll.is_scrollbar_hovered {
                        this.scroll.is_scrollbar_hovered = false;
                        changed = true;
                    }
                    this.last_mouse_pos = None;
                    if this.hovered_link.take().is_some() {
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.handle_mouse_up(cx);
                }),
            )
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, event: &DragMoveEvent<ExternalPaths>, _window, cx| {
                    this.handle_external_drag_move(event, cx);
                },
            ))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_drop(paths, window, cx);
            }))
    }

    pub fn handle_scroll_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        self.apply_scroll_wheel(event, None, cx)
    }

    pub fn handle_scroll_wheel_in_window(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_scroll_wheel(event, Some(window), cx)
    }

    #[inline]
    fn is_zoom_wheel_modifier(modifiers: &Modifiers) -> bool {
        if cfg!(target_os = "macos") {
            (modifiers.control || modifiers.platform) && !modifiers.alt && !modifiers.shift
        } else {
            modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform
        }
    }

    fn apply_scroll_wheel_zoom(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        const PIXEL_ZOOM_STEP_PX: f32 = 24.0;

        if matches!(event.touch_phase, TouchPhase::Ended) {
            self.scroll_zoom_delta_accum = 0.0;
            return true;
        }

        let mut delta_steps: i32 = 0;
        match event.delta {
            ScrollDelta::Lines(l) => {
                self.scroll_zoom_delta_accum = 0.0;
                if l.y > 0.01 {
                    delta_steps = 1;
                } else if l.y < -0.01 {
                    delta_steps = -1;
                }
            }
            ScrollDelta::Pixels(p) => {
                if p.y.abs() > px(0.01) {
                    self.scroll_zoom_delta_accum += f32::from(p.y);
                    while self.scroll_zoom_delta_accum.abs() >= PIXEL_ZOOM_STEP_PX {
                        let up = self.scroll_zoom_delta_accum > 0.0;
                        self.scroll_zoom_delta_accum += if up {
                            -PIXEL_ZOOM_STEP_PX
                        } else {
                            PIXEL_ZOOM_STEP_PX
                        };
                        delta_steps += if up { 1 } else { -1 };
                    }
                }
            }
        }

        if delta_steps != 0 {
            self.context_menu = None;
            let up = delta_steps > 0;
            let mut latest_size = None;
            for _ in 0..delta_steps.abs() {
                if let Some(next) = crate::config::AppConfig::adjust_editor_font_size(cx, Some(up))
                {
                    latest_size = Some(next);
                } else {
                    self.scroll_zoom_delta_accum = 0.0;
                    break;
                }
            }
            if let Some(new_size) = latest_size {
                self.font_size = new_size;
                self.ensure_layout_cache();
                cx.refresh_windows();
                cx.notify();
            }
        }
        true
    }

    fn apply_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if Self::is_zoom_wheel_modifier(&event.modifiers) {
            return self.apply_scroll_wheel_zoom(event, cx);
        }
        self.scroll_zoom_delta_accum = 0.0;

        self.prepare_viewport_layout();
        let max_scroll = self.get_max_scroll_top();
        match event.delta {
            ScrollDelta::Pixels(p) => {
                if p.y.abs() > px(0.01) {
                    self.context_menu = None;
                    self.scroll_task = None;
                    self.scroll.scroll_direct(p.y, max_scroll);
                    cx.emit(EditorEvent::ScrollChanged);
                    cx.notify();
                }
            }
            ScrollDelta::Lines(l) => {
                let delta_y = px(l.y * crate::ui::WHEEL_LINE_STEP_PX);
                if delta_y.abs() > px(0.01) {
                    self.context_menu = None;
                    self.scroll.scroll_by_wheel(delta_y, max_scroll);
                    if let Some(window) = window {
                        self.start_scroll_animation_on_window(window, cx);
                    } else {
                        self.start_scroll_animation(cx);
                    }
                    cx.notify();
                }
            }
        }
        false
    }

    const SCROLLBAR_TRACK_HIT_WIDTH: Pixels = px(14.0);

    fn is_point_over_scrollbar(&self, pos: Point<Pixels>) -> bool {
        let vp = self.viewport_bounds_val();
        pos.x >= vp.right() - Self::SCROLLBAR_TRACK_HIT_WIDTH
            && vp.contains(&pos)
            && self
                .scrollbar_metrics(self.viewport_height(), self.get_total_content_height())
                .has_overflow
    }

    pub(crate) fn try_handle_scrollbar_click(
        &mut self,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let vp = self.viewport_bounds_val();
        if pos.x < vp.right() - Self::SCROLLBAR_TRACK_HIT_WIDTH {
            return false;
        }
        let track_h = self.viewport_height();
        let metrics = self.scrollbar_metrics(track_h, self.get_total_content_height());
        if !metrics.has_overflow {
            return false;
        }

        let geom = self.scrollbar_thumb_geometry(track_h, metrics);
        let rel_y = pos.y - vp.origin.y;
        if rel_y >= geom.thumb_y && rel_y <= geom.thumb_y + geom.thumb_h {
            self.scroll.cancel_programmatic_target();
            self.scroll.is_scrollbar_dragging = true;
            self.scroll.scrollbar_drag_start_y = Some(pos.y);
            self.scroll.scrollbar_drag_start_scroll = Some(self.scroll.target_scroll_top);
        } else {
            let ratio = if geom.available_track_h > px(0.0) {
                ((rel_y - geom.inset_top) / geom.available_track_h).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let target = ratio * metrics.max_scroll;
            self.scroll_task = None;
            self.set_scroll_document_y(f64::from(f32::from(target)));
            self.scroll.last_scroll_action = std::time::Instant::now();
            cx.emit(EditorEvent::ScrollChanged);
        }
        cx.notify();
        true
    }

    pub(crate) fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        window.focus(&self.focus_handle, cx);
        self.reset_cursor_blink(cx);
        self.drag_code_block_bounds = None;

        // Check if clicking on the right scrollbar track/thumb
        if self.try_handle_scrollbar_click(event.position, cx) {
            return;
        }

        // Ctrl+Click (or Cmd+Click on macOS) on a hyperlink routes fragments and relative files
        // inside the app while keeping external URLs behind `platform::is_safe_browser_url`.
        if Self::is_link_activation_modifier(&event.modifiers)
            && let Some(link) = self.get_link_at_point(event.position, window)
        {
            match crate::markdown::classify_link_target(&link.url) {
                Some(
                    target @ (crate::markdown::LinkTarget::Fragment(_)
                    | crate::markdown::LinkTarget::RelativeFile { .. }),
                ) => {
                    cx.emit(EditorEvent::OpenLinkTarget(target));
                }
                Some(
                    crate::markdown::LinkTarget::ExternalUrl(_)
                    | crate::markdown::LinkTarget::UnsafeOrUnsupportedScheme(_),
                ) => {
                    self.open_url(&link.url);
                }
                None => {}
            }
            self.stop_drag(cx);
            return;
        }

        // Text selection
        let prev_head = self.buffer.cursor_pos();
        self.last_mouse_pos = Some(event.position);
        self.pixel_column_goal = None;
        if event.click_count == 2 {
            let pos = self.find_pos_for_mouse_point(event.position, window);
            self.buffer.select_word_at(pos);
        } else if event.click_count >= 3 {
            let pos = self.find_pos_for_mouse_point(event.position, window);
            self.buffer.select_line_at(pos.line);
        } else {
            let pos = self.find_pos_for_mouse_point_mut(event.position, window);
            self.buffer.set_cursor(pos);
        }
        self.commit_pending_block_trigger_if_left(cx);
        self.is_dragging = true;
        self.drag_code_block_bounds = self
            .code_block_content_bounds(self.buffer.selection().anchor.line)
            .or_else(|| self.math_block_content_bounds(self.buffer.selection().anchor.line));
        if self.buffer.cursor_pos() != prev_head {
            cx.emit(EditorEvent::CursorMoved);
        }
        // On mouse click, only minimally reveal the caret if its visual line is
        // clipped at the viewport edge; never yank visible text away from under the mouse.
        self.scroll_to_cursor_with_margin(px(0.0));
        self.start_scroll_animation_if_needed(cx);
        cx.notify();
    }

    #[inline]
    fn is_link_activation_modifier(modifiers: &Modifiers) -> bool {
        if cfg!(target_os = "macos") {
            modifiers.platform || modifiers.control
        } else {
            modifiers.control
        }
    }

    fn update_hovered_link(
        &mut self,
        mouse_pos: Point<Pixels>,
        modifiers: &Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_hovered = if Self::is_link_activation_modifier(modifiers) {
            self.get_link_at_point(mouse_pos, window)
        } else {
            None
        };
        if self.hovered_link != new_hovered {
            self.hovered_link = new_hovered;
            cx.notify();
        }
    }

    pub(crate) fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // When dragging, all mouse tracking is handled globally by Window Capture listener.
        if self.is_dragging || self.scroll.is_scrollbar_dragging || cx.has_active_drag() {
            return;
        }
        let mouse_pos = event.position;
        self.last_mouse_pos = Some(mouse_pos);

        // Track scrollbar hover.
        let over_scrollbar = self.is_point_over_scrollbar(mouse_pos);
        if self.scroll.is_scrollbar_hovered != over_scrollbar {
            self.scroll.is_scrollbar_hovered = over_scrollbar;
            cx.notify();
        }

        // Only activate link hover (PointingHand cursor and underline) while Ctrl/Cmd is held.
        self.update_hovered_link(mouse_pos, &event.modifiers, window, cx);
    }

    pub(crate) fn handle_mouse_up(&mut self, cx: &mut Context<Self>) {
        // Fallback cleanup if release was not captured
        if self.is_dragging || self.scroll.is_scrollbar_dragging {
            self.stop_drag(cx);
        }
    }
}
