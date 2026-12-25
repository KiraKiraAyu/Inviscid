use gpui::*;

use super::{Editor, RenderMode};
use crate::buffer::Position;
use crate::editor::geometry::{LineTextSpec, resolve_line_text_spec};
use crate::editor::shaping::{
    LineShapingContext, calculate_col_from_point_on_visual_row, calculate_pos_from_col,
};
use crate::markdown::live_line_prefix_len;
use crate::theme::Theme;

impl Editor {
    #[inline]
    pub(crate) fn is_active_disclosure_line(
        &self,
        source_line: crate::buffer::SourceLine,
        window: &Window,
    ) -> bool {
        self.focus_handle.is_focused(window) && source_line == self.disclosure_position().line
    }

    pub(crate) fn line_text_spec(
        &self,
        parsed: &crate::markdown::ParsedLine,
        theme: &Theme,
    ) -> LineTextSpec {
        let viewport = self.viewport_bounds_val();
        let content_width = self.content_width(viewport.size.width);
        let indent_px = self.parsed_line_indent_px(parsed);
        let quote_content_indent =
            crate::editor::shaping::quote_content_indent_px(parsed, self.space_width());
        resolve_line_text_spec(
            parsed,
            self.render_mode,
            content_width,
            indent_px,
            quote_content_indent,
            self.font_size,
            self.line_height,
            theme,
        )
    }

    pub(crate) fn line_shaping_from_spec<'a>(
        &self,
        spec: &LineTextSpec,
        is_active_caret: bool,
        theme: &'a Theme,
    ) -> (Option<Pixels>, LineShapingContext<'a>) {
        let wrap_width = if self.soft_wrap {
            Some(spec.available_width)
        } else {
            None
        };
        let scx = LineShapingContext::new(
            theme,
            spec.override_color,
            spec.shaping_mode.is_source(),
            is_active_caret,
            self.disclosure_col(),
        )
        .with_monospace(spec.shaping_mode.is_monospace())
        .with_selection_disclosure(self.is_selection_disclosure())
        .with_heading(spec.is_heading);
        (wrap_width, scx)
    }

    pub(crate) fn line_shaping_from_spec_on_line<'a>(
        &self,
        source_line: crate::buffer::SourceLine,
        spec: &LineTextSpec,
        is_active_caret: bool,
        theme: &'a Theme,
    ) -> (Option<Pixels>, LineShapingContext<'a>) {
        let (wrap_width, scx) = self.line_shaping_from_spec(spec, is_active_caret, theme);
        (
            wrap_width,
            scx.with_ime_preedit(self.ime_preedit_on_line(source_line)),
        )
    }

    /// Computes the horizontal pixel X position of a buffer column on its line.
    pub fn get_pixel_x_for_col(&self, pos: Position, window: &mut Window) -> Pixels {
        if pos.line.index() >= self.buffer.line_count() {
            return px(0.0);
        }
        let layout = self.layout_snapshot();
        if let Some(row) = layout.parsed_lines.row(pos.line.index()) {
            let parsed = &*row;
            if self.render_mode == RenderMode::LivePreview
                && let crate::markdown::BlockKind::Table {
                    is_header,
                    is_delimiter: false,
                    alignments,
                    cells,
                } = &parsed.kind
                && !cells.is_empty()
            {
                let cell_idx = crate::markdown::table::get_cell_index_for_col(cells, pos.col);
                let cell = &cells[cell_idx];
                let disclosure_pos = self.disclosure_position();
                let is_disclosure_line = disclosure_pos.line == pos.line;
                let is_disclosure_cell = is_disclosure_line
                    && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                        == cell_idx;
                let viewport = self.viewport_bounds_val();
                let content_width = self.content_width(viewport.size.width);
                let container_x =
                    viewport.origin.x + (viewport.size.width - content_width).max(px(0.0)) / 2.0;

                if let Some(painted) =
                    self.painted_cell_geometry(pos.line, cell_idx, is_disclosure_cell)
                    && let Some(wl) = painted.wrapped_line.as_deref()
                {
                    let target_byte =
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            pos.col,
                            &cell.spans,
                            painted.is_disclosure_cell,
                            painted.disclosure_col,
                            false,
                            painted.is_selection_disclosure,
                        );
                    if let Some((pt, _)) = painted.row_metrics.aligned_position_for_index(
                        wl,
                        target_byte,
                        painted.origin,
                        painted.text_bounds.size.width,
                        painted.text_align,
                    ) {
                        return (pt.x - container_x).max(px(0.0));
                    }
                }

                let row_w = crate::editor::shaping::effective_content_width(
                    layout.content_width,
                    parsed,
                    self.render_mode,
                    layout.indent_px(pos.line),
                );
                let boxes = crate::editor::shaping::compute_table_cell_boxes(row_w, cells.len());
                let cell_box = boxes[cell_idx];
                let (cell_font_size, cell_line_h) =
                    crate::editor::shaping::table_cell_font_metrics_for(
                        *is_header,
                        self.font_size,
                        self.line_height,
                    );
                let align = crate::editor::shaping::table_alignment_to_text_align(
                    alignments
                        .get(cell_idx)
                        .copied()
                        .unwrap_or(crate::markdown::TableAlignment::None),
                );
                let scx = LineShapingContext::new(
                    &crate::theme::DEFAULT_THEME,
                    None,
                    false,
                    is_disclosure_cell,
                    disclosure_pos.col,
                )
                .with_selection_disclosure(self.is_selection_disclosure())
                .with_ime_preedit(self.ime_preedit_on_line(pos.line));
                let hovered_link_range = self
                    .hovered_link
                    .as_ref()
                    .filter(|hl| hl.line == pos.line)
                    .map(|hl| hl.col_range);
                let shaped = crate::editor::shaping::shape_table_cell_metrics(
                    &cell.spans,
                    scx,
                    hovered_link_range,
                    cell_font_size,
                    cell_line_h,
                    cell_box.inner_width,
                    px(0.0),
                    cell_line_h,
                    Some(pos.line),
                    Some(cell_idx),
                    self.buffer.revision(),
                    Some(&self.shaped_rows),
                    window.text_system(),
                    &window.text_style(),
                );
                if let Some(wl) = shaped.wrapped_line.as_deref() {
                    let target_byte =
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            pos.col,
                            &cell.spans,
                            is_disclosure_cell,
                            disclosure_pos.col,
                            false,
                            self.is_selection_disclosure(),
                        );
                    if let Some((pt, _)) = shaped.row_metrics.aligned_position_for_index(
                        wl,
                        target_byte,
                        point(cell_box.inner_x, px(0.0)),
                        cell_box.inner_width,
                        align,
                    ) {
                        return pt.x;
                    }
                }
                return cell_box.inner_x;
            }
            let is_active_caret = self.is_active_disclosure_line(pos.line, window);
            let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
            let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
                pos.line,
                &spec,
                is_active_caret,
                &crate::theme::DEFAULT_THEME,
            );
            let in_canvas_x = calculate_pos_from_col(
                pos.col,
                parsed,
                spec.font_size,
                spec.line_height,
                wrap_width,
                scx,
                window,
            )
            .x;
            spec.left_offset + in_canvas_x
        } else {
            px(0.0)
        }
    }

    /// Returns `(current_visual_line_idx, total_visual_lines)` for a buffer position.
    pub fn get_visual_line_info(&self, pos: Position, window: &mut Window) -> (usize, usize) {
        if pos.line.index() >= self.buffer.line_count() {
            return (0, 1);
        }
        let layout = self.layout_snapshot();
        if let Some(row) = layout.parsed_lines.row(pos.line.index()) {
            let parsed = &*row;
            if self.render_mode == RenderMode::LivePreview
                && let crate::markdown::BlockKind::Table {
                    is_header,
                    is_delimiter: false,
                    cells,
                    ..
                } = &parsed.kind
                && !cells.is_empty()
            {
                let cell_idx = crate::markdown::table::get_cell_index_for_col(cells, pos.col);
                let cell = &cells[cell_idx];
                let disclosure_pos = self.disclosure_position();
                let is_disclosure_line = disclosure_pos.line == pos.line;
                let is_disclosure_cell = is_disclosure_line
                    && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                        == cell_idx;
                if let Some(painted) =
                    self.painted_cell_geometry(pos.line, cell_idx, is_disclosure_cell)
                {
                    let target_byte =
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            pos.col,
                            &cell.spans,
                            painted.is_disclosure_cell,
                            painted.disclosure_col,
                            false,
                            painted.is_selection_disclosure,
                        );
                    let v_idx = painted
                        .row_metrics
                        .row_for_byte(target_byte)
                        .map_or(0, |r| r.row_idx);
                    return (v_idx, painted.row_metrics.row_count().max(1));
                }
                let row_w = crate::editor::shaping::effective_content_width(
                    layout.content_width,
                    parsed,
                    self.render_mode,
                    layout.indent_px(pos.line),
                );
                let boxes = crate::editor::shaping::compute_table_cell_boxes(row_w, cells.len());
                let (cell_font_size, cell_line_h) =
                    crate::editor::shaping::table_cell_font_metrics_for(
                        *is_header,
                        self.font_size,
                        self.line_height,
                    );
                let scx = LineShapingContext::new(
                    &crate::theme::DEFAULT_THEME,
                    None,
                    false,
                    is_disclosure_cell,
                    disclosure_pos.col,
                )
                .with_selection_disclosure(self.is_selection_disclosure())
                .with_ime_preedit(self.ime_preedit_on_line(pos.line));
                let hovered_link_range = self
                    .hovered_link
                    .as_ref()
                    .filter(|hl| hl.line == pos.line)
                    .map(|hl| hl.col_range);
                let shaped = crate::editor::shaping::shape_table_cell_metrics(
                    &cell.spans,
                    scx,
                    hovered_link_range,
                    cell_font_size,
                    cell_line_h,
                    boxes[cell_idx].inner_width,
                    px(0.0),
                    cell_line_h,
                    Some(pos.line),
                    Some(cell_idx),
                    self.buffer.revision(),
                    Some(&self.shaped_rows),
                    window.text_system(),
                    &window.text_style(),
                );
                if shaped.wrapped_line.is_some() {
                    let target_byte =
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            pos.col,
                            &cell.spans,
                            is_disclosure_cell,
                            disclosure_pos.col,
                            false,
                            self.is_selection_disclosure(),
                        );
                    let v_idx = shaped
                        .row_metrics
                        .row_for_byte(target_byte)
                        .map_or(0, |r| r.row_idx);
                    return (v_idx, shaped.row_metrics.row_count().max(1));
                }
                return (0, 1);
            }
            let is_active_caret = self.is_active_disclosure_line(pos.line, window);
            let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
            let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
                pos.line,
                &spec,
                is_active_caret,
                &crate::theme::DEFAULT_THEME,
            );
            crate::editor::shaping::get_visual_line_info(
                pos.col,
                parsed,
                spec.font_size,
                spec.line_height,
                wrap_width,
                scx,
                window,
            )
        } else {
            (0, 1)
        }
    }

    /// Maps a target pixel `(x, visual_line_idx)` to the closest raw buffer column on the line.
    pub fn get_col_for_pixel_coords(
        &self,
        source_line: crate::buffer::SourceLine,
        goal_x: Pixels,
        visual_line_idx: usize,
        window: &mut Window,
    ) -> usize {
        let line_idx = source_line.index();
        if line_idx >= self.buffer.line_count() {
            return 0;
        }
        let layout = self.layout_snapshot();
        if let Some(row) = layout.parsed_lines.row(line_idx) {
            let parsed = &*row;
            if self.render_mode == RenderMode::LivePreview
                && let crate::markdown::BlockKind::Table {
                    is_header,
                    is_delimiter: false,
                    alignments,
                    cells,
                } = &parsed.kind
                && !cells.is_empty()
            {
                let viewport = self.viewport_bounds_val();
                let content_width = self.content_width(viewport.size.width);
                let container_x =
                    viewport.origin.x + (viewport.size.width - content_width).max(px(0.0)) / 2.0;
                let screen_x = container_x + goal_x;
                let row_w = crate::editor::shaping::effective_content_width(
                    layout.content_width,
                    parsed,
                    self.render_mode,
                    layout.indent_px(source_line),
                );
                let boxes = crate::editor::shaping::compute_table_cell_boxes(row_w, cells.len());
                let cell_idx = self
                    .find_table_cell_at_x(source_line, screen_x, cells.len())
                    .unwrap_or_else(|| {
                        crate::editor::shaping::table_cell_index_for_x(&boxes, goal_x)
                    });
                let cell = &cells[cell_idx];
                let disclosure_pos = self.disclosure_position();
                let is_disclosure_line = disclosure_pos.line == source_line;
                let is_disclosure_cell = is_disclosure_line
                    && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                        == cell_idx;
                if let Some(painted) =
                    self.painted_cell_geometry(source_line, cell_idx, is_disclosure_cell)
                {
                    let rows = painted.row_metrics.rows();
                    let target_row = &rows[visual_line_idx.min(rows.len().saturating_sub(1))];
                    let target_y = painted.origin.y + target_row.y_offset + target_row.height * 0.5;
                    return crate::editor::shaping::col_from_painted_text(
                        point(screen_x, target_y),
                        painted.as_text_geometry(),
                        &cell.spans,
                        cell.col_range.1,
                        false,
                        painted.is_disclosure_cell,
                        painted.disclosure_col,
                        painted.is_selection_disclosure,
                    )
                    .clamp(cell.col_range.0, cell.col_range.1);
                }
                let (cell_font_size, cell_line_h) =
                    crate::editor::shaping::table_cell_font_metrics_for(
                        *is_header,
                        self.font_size,
                        self.line_height,
                    );
                let align = crate::editor::shaping::table_alignment_to_text_align(
                    alignments
                        .get(cell_idx)
                        .copied()
                        .unwrap_or(crate::markdown::TableAlignment::None),
                );
                let scx = LineShapingContext::new(
                    &crate::theme::DEFAULT_THEME,
                    None,
                    false,
                    is_disclosure_cell,
                    disclosure_pos.col,
                )
                .with_selection_disclosure(self.is_selection_disclosure())
                .with_ime_preedit(self.ime_preedit_on_line(source_line));
                let lcx = crate::editor::shaping::SpanLayoutContext::new(
                    cell_font_size,
                    cell_line_h,
                    Some(boxes[cell_idx].inner_width),
                    align,
                    cell.col_range.1,
                    scx,
                );
                let in_cell_x = (goal_x - boxes[cell_idx].inner_x).max(px(0.0));
                return crate::editor::shaping::calculate_col_from_spans_on_visual_row(
                    in_cell_x,
                    visual_line_idx,
                    &cell.spans,
                    lcx,
                    window,
                )
                .clamp(cell.col_range.0, cell.col_range.1);
            }
            let is_active_caret = self.is_active_disclosure_line(source_line, window);
            let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
            let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
                source_line,
                &spec,
                is_active_caret,
                &crate::theme::DEFAULT_THEME,
            );
            let in_canvas_x = (goal_x - spec.left_offset).max(px(0.0));
            let mut col = calculate_col_from_point_on_visual_row(
                in_canvas_x,
                visual_line_idx,
                parsed,
                spec.font_size,
                spec.line_height,
                wrap_width,
                scx,
                window,
            );
            if self.render_mode != RenderMode::Source {
                let prefix_len = parsed.syntax_prefix_len();
                if col < prefix_len {
                    col = prefix_len.min(
                        self.buffer
                            .line_len(crate::buffer::SourceLine::new(line_idx)),
                    );
                }
            }
            col
        } else {
            0
        }
    }

    fn adjacent_live_navigation_line(
        &self,
        current_line: crate::buffer::SourceLine,
        is_down: bool,
    ) -> Option<crate::buffer::SourceLine> {
        let mut search_from_line = current_line;

        loop {
            let candidate_line = if is_down {
                self.display_map
                    .fold_map()
                    .next_visible_line(search_from_line, self.buffer.line_count())
            } else {
                self.display_map
                    .fold_map()
                    .prev_visible_line(search_from_line)
            }?;

            search_from_line = candidate_line;
            if crate::markdown::is_buffer_live_line_editable(&self.buffer, candidate_line) {
                return Some(candidate_line);
            }
        }
    }

    fn move_vertical_live(&mut self, is_shift: bool, is_down: bool, window: &mut Window) {
        let pos = self.buffer.cursor_pos();
        let goal_x = match self.pixel_column_goal {
            Some(x) => x,
            None => {
                let current_x = self.get_pixel_x_for_col(pos, window);
                self.pixel_column_goal = Some(current_x);
                current_x
            }
        };

        let (current_v_idx, total_v_lines) = self.get_visual_line_info(pos, window);

        if is_down {
            // Intra-line stepping down across soft wrapped visual lines
            if current_v_idx + 1 < total_v_lines {
                let col =
                    self.get_col_for_pixel_coords(pos.line, goal_x, current_v_idx + 1, window);
                let new_pos = Position::new(pos.line, col);
                self.buffer.update_cursor(is_shift, new_pos);
                return;
            }

            // Step to next physical line, respecting folds and visual blocks
            let next_line = self.adjacent_live_navigation_line(pos.line, true);

            if let Some(target_line) = next_line {
                let prefix = live_line_prefix_len(&self.buffer, target_line);
                let is_opening_fence = self
                    .buffer
                    .line_index()
                    .fence_range(target_line)
                    .is_some_and(|(open, _)| target_line == open);
                let col = if is_opening_fence {
                    self.buffer.line_len(target_line)
                } else {
                    let target_col = self.get_col_for_pixel_coords(target_line, goal_x, 0, window);
                    target_col
                        .max(prefix)
                        .min(self.buffer.line_len(target_line))
                };
                let new_pos = Position::new(target_line, col);
                self.buffer.update_cursor(is_shift, new_pos);
            } else if !is_shift
                && self.can_edit()
                && (self.buffer.is_in_code_fence(pos.line)
                    || self.buffer.is_closing_code_fence(pos.line))
            {
                self.pixel_column_goal = None;
                crate::markdown::LiveBuffer::new(&mut self.buffer)
                    .ensure_trailing_code_fence_newline();
            }
        } else {
            // Moving UP
            // Intra-line stepping up across soft wrapped visual lines
            if current_v_idx > 0 {
                let col =
                    self.get_col_for_pixel_coords(pos.line, goal_x, current_v_idx - 1, window);
                let new_pos = Position::new(pos.line, col);
                self.buffer.update_cursor(is_shift, new_pos);
                return;
            }

            // Step to previous physical line, respecting folds and visual blocks
            let prev_line = self.adjacent_live_navigation_line(pos.line, false);

            if let Some(target_line) = prev_line {
                let prefix = live_line_prefix_len(&self.buffer, target_line);
                let is_opening_fence = self
                    .buffer
                    .line_index()
                    .fence_range(target_line)
                    .is_some_and(|(open, _)| target_line == open);
                let col = if is_opening_fence {
                    self.buffer.line_len(target_line)
                } else {
                    let (_, target_total_v) = self
                        .get_visual_line_info(crate::buffer::Position::new(target_line, 0), window);
                    let target_v_idx = target_total_v.saturating_sub(1);
                    let target_col =
                        self.get_col_for_pixel_coords(target_line, goal_x, target_v_idx, window);
                    target_col
                        .max(prefix)
                        .min(self.buffer.line_len(target_line))
                };
                let new_pos = Position::new(target_line, col);
                self.buffer.update_cursor(is_shift, new_pos);
            } else {
                self.buffer.update_cursor(
                    is_shift,
                    Position::new(crate::buffer::SourceLine::new(0), 0),
                );
            }
        }
    }

    /// Moves cursor or selection head one line up, honoring Live Preview visual block tree
    pub fn move_up(&mut self, is_shift: bool, window: &mut Window) {
        if self.render_mode == RenderMode::Source {
            self.buffer.move_up(is_shift);
        } else {
            self.move_vertical_live(is_shift, false, window);
        }
    }

    /// Moves cursor or selection head one line down, honoring Live Preview visual block tree
    pub fn move_down(&mut self, is_shift: bool, window: &mut Window) {
        if self.render_mode == RenderMode::Source {
            self.buffer.move_down(is_shift);
        } else {
            self.move_vertical_live(is_shift, true, window);
        }
    }

    /// Computes the scroll-relative vertical range `(caret_top, caret_bottom)` of the
    /// active cursor's visual line.
    ///
    /// For ordinary single-line blocks this returns the logical line's `(line_top, line_bottom)`
    /// directly. For tall soft-wrapped lines and multi-line table rows it resolves the exact
    /// visual line containing the caret so autoscrolling follows the caret rather than yanking
    /// the viewport back to the top of a tall block.
    pub(crate) fn caret_scroll_y_range(&self) -> (Pixels, Pixels) {
        let cursor = self.buffer.cursor_pos();
        let (line_top, line_bottom) = self.line_scroll_y_range(cursor.line);
        let line_h = line_bottom - line_top;
        let base_line_h = px((self.font_size * self.line_height).round()).max(px(1.0));
        if line_h <= base_line_h * 1.5 {
            return (line_top, line_bottom);
        }

        let layout = self.layout_snapshot();
        let Some(row) = layout.parsed_lines.row(cursor.line.index()) else {
            return (line_top, line_bottom);
        };
        let parsed = &*row;
        let is_source = self.render_mode == RenderMode::Source;
        let disclosure_pos = self.disclosure_position();
        let is_selection_disclosure = self.is_selection_disclosure();
        let ime_preedit_cols = self.ime_preedit_on_line(cursor.line);
        let hovered_link_range = self
            .hovered_link
            .as_ref()
            .filter(|hl| hl.line == cursor.line)
            .map(|hl| hl.col_range);

        if !is_source
            && let crate::markdown::BlockKind::Table {
                is_header,
                is_delimiter: false,
                cells,
                ..
            } = &parsed.kind
            && !cells.is_empty()
        {
            let cell_idx = crate::markdown::table::get_cell_index_for_col(cells, cursor.col);
            let cell = &cells[cell_idx];
            let (cell_font_size, cell_line_h) = crate::editor::shaping::table_cell_font_metrics_for(
                *is_header,
                self.font_size,
                self.line_height,
            );
            let is_disclosure_cell = disclosure_pos.line == cursor.line
                && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                    == cell_idx;
            let row_w = crate::editor::shaping::effective_content_width(
                layout.content_width,
                parsed,
                self.render_mode,
                layout.indent_px(cursor.line),
            )
            .max(px(100.0));
            let inner_cell_w = crate::editor::shaping::compute_table_cell_boxes(row_w, cells.len())
                [cell_idx]
                .inner_width;
            let is_last_row = crate::markdown::table::is_last_table_row(&self.buffer, cursor.line);
            let quote_top = parsed
                .quote
                .filter(|q| q.is_start)
                .map_or(px(0.0), |_| crate::editor::shaping::QUOTE_EDGE_PADDING);
            let quote_bottom = parsed
                .quote
                .filter(|q| q.is_end)
                .map_or(px(0.0), |_| crate::editor::shaping::QUOTE_EDGE_PADDING);
            let (top_pad, row_inner_h) = crate::editor::shaping::table_row_content_rect(
                line_h,
                *is_header,
                is_last_row,
                quote_top,
                quote_bottom,
                self.font_size,
                cell_line_h,
            );

            let (caret_local_y, caret_row_h, total_text_h) = self
                .text_system
                .as_ref()
                .and_then(|ts| {
                    let scx = crate::editor::shaping::LineShapingContext::new(
                        &crate::theme::DEFAULT_THEME,
                        None,
                        false,
                        is_disclosure_cell,
                        disclosure_pos.col,
                    )
                    .with_selection_disclosure(is_selection_disclosure)
                    .with_ime_preedit(ime_preedit_cols);
                    crate::editor::shaping::caret_visual_y_in_spans_cached(
                        cursor.line.index(),
                        Some(cell_idx),
                        self.buffer.revision(),
                        &cell.spans,
                        cursor.col,
                        cell_font_size,
                        cell_line_h,
                        Some(inner_cell_w),
                        None,
                        scx,
                        hovered_link_range,
                        ts,
                        Some(&self.shaped_rows),
                    )
                })
                .unwrap_or_else(|| {
                    let cell_len = cell.col_range.1.saturating_sub(cell.col_range.0).max(1);
                    let rel_col = cursor.col.saturating_sub(cell.col_range.0).min(cell_len);
                    let est_lines = (f32::from(row_inner_h) / f32::from(cell_line_h))
                        .floor()
                        .max(1.0) as usize;
                    let v_idx = ((rel_col as f32 / cell_len as f32)
                        * (est_lines.saturating_sub(1) as f32))
                        .round() as usize;
                    (
                        cell_line_h * (v_idx as f32),
                        cell_line_h,
                        cell_line_h * (est_lines as f32),
                    )
                });

            let cards_h = if is_disclosure_cell && crate::markdown::has_inline_images(&cell.spans) {
                let cards_sum = crate::markdown::collect_inline_images(&cell.spans)
                    .iter()
                    .map(|img| {
                        crate::editor::render::image::image_card_total_height_with_hint(
                            &img.url,
                            self.buffer.file_path(),
                            inner_cell_w,
                            self.font_size,
                            img.size_hint,
                        )
                    })
                    .fold(px(0.0), |acc, h| acc + h);
                crate::editor::geometry::IMAGE_SOURCE_GAP + cards_sum
            } else {
                px(0.0)
            };
            let cell_origin_y =
                line_top + top_pad + (row_inner_h - (total_text_h + cards_h)).max(px(0.0)) / 2.0;
            let caret_top = (cell_origin_y + caret_local_y)
                .clamp(line_top, (line_bottom - caret_row_h).max(line_top));
            return (caret_top, (caret_top + caret_row_h).min(line_bottom));
        }

        let spec = self.line_text_spec(parsed, &crate::theme::DEFAULT_THEME);
        if spec.line_height <= px(0.0) || spec.fixed_height.is_some() {
            return (line_top, line_bottom);
        }
        let vis_line_h = spec.line_height;
        let is_active_caret = !is_source && disclosure_pos.line == cursor.line;
        let (wrap_width, scx) = self.line_shaping_from_spec_on_line(
            cursor.line,
            &spec,
            is_active_caret,
            &crate::theme::DEFAULT_THEME,
        );
        let (caret_local_y, caret_row_h) = self
            .text_system
            .as_ref()
            .and_then(|ts| {
                crate::editor::shaping::caret_visual_y_in_spans_cached(
                    cursor.line.index(),
                    None,
                    self.buffer.revision(),
                    &parsed.spans,
                    cursor.col,
                    spec.font_size,
                    vis_line_h,
                    wrap_width,
                    spec.override_color,
                    scx,
                    hovered_link_range,
                    ts,
                    Some(&self.shaped_rows),
                )
                .map(|(y, row_h, _)| (y, row_h))
            })
            .unwrap_or_else(|| {
                let raw_len = parsed.raw_text.chars().count().max(1);
                let rel_col = cursor.col.min(raw_len);
                let avail_h = (line_h - spec.top_offset).max(vis_line_h);
                let est_lines = (f32::from(avail_h) / f32::from(vis_line_h))
                    .floor()
                    .max(1.0) as usize;
                let v_idx = ((rel_col as f32 / raw_len as f32)
                    * (est_lines.saturating_sub(1) as f32))
                    .round() as usize;
                (vis_line_h * (v_idx as f32), vis_line_h)
            });

        let caret_top = (line_top + spec.top_offset + caret_local_y)
            .clamp(line_top, (line_bottom - caret_row_h).max(line_top));
        (caret_top, (caret_top + caret_row_h).min(line_bottom))
    }

    /// Automatically adjusts the scroll viewport to keep the active cursor comfortably within view (Autoscroll).
    pub fn scroll_to_cursor(&mut self) {
        self.scroll_to_cursor_with_margin(px(56.0));
    }

    /// Scrolls the viewport minimally so the active caret's visual line is inside
    /// `[scroll_top + margin, scroll_top + viewport_height - margin]`.
    pub(crate) fn scroll_to_cursor_with_margin(&mut self, margin: Pixels) {
        self.prepare_viewport_layout();
        let (caret_top, caret_bottom) = self.caret_scroll_y_range();

        let viewport_height = self.viewport_height();
        let caret_height = (caret_bottom - caret_top).max(px(0.0));
        let effective_margin = margin.min((viewport_height - caret_height).max(px(0.0)) / 2.0);
        let scroll_top = self.scroll.target_scroll_top;

        let mut new_scroll_top = scroll_top;

        if caret_top < scroll_top + effective_margin {
            // Caret visual line is above the top visible comfort boundary -> scroll UP
            new_scroll_top = (caret_top - effective_margin).max(self.scroll.min_scroll_top);
        } else if caret_bottom > scroll_top + viewport_height - effective_margin {
            // Caret visual line is below the bottom visible comfort boundary -> scroll DOWN
            if caret_height > viewport_height {
                new_scroll_top = caret_top.max(self.scroll.min_scroll_top);
            } else {
                new_scroll_top = (caret_bottom + effective_margin - viewport_height)
                    .max(self.scroll.min_scroll_top);
            }
        }

        let max_scroll = self.get_max_scroll_top();
        self.scroll
            .set_target_scroll_top(new_scroll_top, max_scroll);
    }
}
