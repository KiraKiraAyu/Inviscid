use gpui::*;
use std::ops::Range;

use super::{Editor, RenderMode};

impl Editor {
    pub(crate) fn is_selection_disclosure(&self) -> bool {
        self.marked_range.is_none()
            && self.render_mode != RenderMode::Source
            && !self.buffer.selection().is_empty()
    }

    /// Position used for markdown syntax-marker disclosure.
    pub(crate) fn disclosure_position(&self) -> crate::buffer::Position {
        match &self.marked_range {
            Some(marked) => self.buffer.utf16_offset_to_pos(marked.start).to_position(),
            None if self.is_selection_disclosure() => self.buffer.selection().anchor,
            None => self.buffer.cursor_pos(),
        }
    }

    pub(crate) fn disclosure_col(&self) -> usize {
        self.disclosure_position().col
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, adjusted) = self.buffer.text_for_utf16_range(range_utf16);
        *adjusted_range = Some(adjusted);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.buffer.selected_utf16_range();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            self.marked_range = None;
        }
        self.track_buffer_change(cx, |this| this.buffer.end_composition());
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit() {
            return;
        }
        let had_marked = self.marked_range.is_some();
        let fallback_marked = self.marked_range.take();
        self.buffer.select_utf16_range(range_utf16, fallback_marked);

        let pair = if !had_marked && !self.buffer.selection().is_empty() {
            match text {
                "(" | ")" => Some(("(", ")")),
                "[" | "]" => Some(("[", "]")),
                "{" | "}" => Some(("{", "}")),
                "\"" => Some(("\"", "\"")),
                "'" => Some(("'", "'")),
                "`" => Some(("`", "`")),
                "*" => Some(("*", "*")),
                "~" => Some(("~~", "~~")),
                "《" | "》" => Some(("《", "》")),
                "“" | "”" => Some(("“", "”")),
                "‘" | "’" => Some(("‘", "’")),
                "【" | "】" => Some(("【", "】")),
                "（" | "）" => Some(("（", "）")),
                _ => None,
            }
        } else {
            None
        };

        let is_source = self.render_mode == RenderMode::Source;
        self.track_buffer_change(cx, |this| {
            if is_source {
                if let Some((open, close)) = pair {
                    this.buffer.surround_selection(open, close);
                } else {
                    this.buffer.insert_text(text);
                }
            } else {
                let mut live = crate::markdown::LiveBuffer::new(&mut this.buffer);
                if let Some((open, close)) = pair {
                    live.surround_selection(open, close);
                } else {
                    live.insert_text(text);
                }
            }
            // Committing IME text closes the composition as one undo step.
            this.buffer.end_composition();
        });

        self.marked_range = None;
        self.pixel_column_goal = None;
        self.last_cursor_action = std::time::Instant::now();
        self.scroll_to_cursor();
        self.start_scroll_animation_if_needed(cx);
        self.reset_cursor_blink(cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit() {
            return;
        }
        let fallback_marked = self.marked_range.clone();
        if fallback_marked.is_none() {
            self.buffer.begin_composition();
        }

        self.track_buffer_change(cx, |this| {
            if this.render_mode == RenderMode::Source {
                this.marked_range = this.buffer.replace_and_mark_utf16(
                    range_utf16,
                    fallback_marked,
                    new_text,
                    new_selected_range,
                );
            } else {
                this.marked_range = crate::markdown::LiveBuffer::new(&mut this.buffer)
                    .replace_and_mark_utf16(
                        range_utf16,
                        fallback_marked,
                        new_text,
                        new_selected_range,
                    );
            }
        });
        if self.marked_range.is_none() {
            // Empty pre-edit text cancels the composition.
            self.track_buffer_change(cx, |this| this.buffer.end_composition());
        }

        self.pixel_column_goal = None;
        self.last_cursor_action = std::time::Instant::now();
        if self.marked_range.is_none() {
            self.scroll_to_cursor();
            self.start_scroll_animation_if_needed(cx);
        }
        self.reset_cursor_blink(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let start_pos = if range_utf16.is_empty() {
            crate::buffer::SourcePosition::from_position(self.buffer.cursor_pos())
        } else {
            self.buffer.utf16_offset_to_pos(range_utf16.start)
        };

        let layout = self.layout_snapshot();
        if let Some(row) = layout.parsed_lines.row(start_pos.line.index()) {
            let parsed = &*row;
            let is_active_caret = true;
            let anchor_pos = self
                .marked_range
                .as_ref()
                .map(|marked| self.buffer.utf16_offset_to_pos(marked.end))
                .filter(|pos| pos.line == start_pos.line)
                .unwrap_or(start_pos);
            let range_ime_bounds =
                |pos_for_col: &mut dyn FnMut(usize) -> (Point<Pixels>, Pixels)| {
                    let (start_cursor_pos, _) = pos_for_col(start_pos.col);
                    let width = if !range_utf16.is_empty() {
                        let end_pos = self.buffer.utf16_offset_to_pos(range_utf16.end);
                        if end_pos.line == start_pos.line && end_pos.col >= start_pos.col {
                            let (end_cursor_pos, _) = pos_for_col(end_pos.col);
                            if (end_cursor_pos.y - start_cursor_pos.y).abs() < px(1.0) {
                                (end_cursor_pos.x - start_cursor_pos.x).abs().max(px(1.5))
                            } else {
                                px(1.5)
                            }
                        } else {
                            px(1.5)
                        }
                    } else {
                        px(1.5)
                    };
                    let (anchor, anchor_row_h) = pos_for_col(anchor_pos.col);
                    Bounds {
                        origin: anchor,
                        size: size(width, anchor_row_h),
                    }
                };

            if self.render_mode == RenderMode::LivePreview
                && let crate::markdown::BlockKind::Table {
                    is_header,
                    is_delimiter: false,
                    alignments,
                    cells,
                } = &parsed.kind
                && !cells.is_empty()
            {
                let cell_idx =
                    crate::markdown::table::get_cell_index_for_col(cells, anchor_pos.col);
                let cell = &cells[cell_idx];
                let disclosure_pos = self.disclosure_position();
                let is_disclosure_cell = disclosure_pos.line == start_pos.line
                    && crate::markdown::table::get_cell_index_for_col(cells, disclosure_pos.col)
                        == cell_idx;

                let painted_cell = if element_bounds == self.viewport_bounds {
                    self.painted_cell_geometry(start_pos.line, cell_idx, is_disclosure_cell)
                } else {
                    None
                };

                let (
                    text_bounds,
                    origin,
                    line_height,
                    text_align,
                    wrapped_line,
                    row_metrics,
                    disc_active,
                    disc_col,
                    sel_disc,
                ) = if let Some(painted) = painted_cell {
                    (
                        painted.text_bounds,
                        painted.origin,
                        painted.line_height,
                        painted.text_align,
                        painted.wrapped_line,
                        painted.row_metrics,
                        painted.is_disclosure_cell,
                        painted.disclosure_col,
                        painted.is_selection_disclosure,
                    )
                } else {
                    let theme = cx
                        .try_global::<crate::theme::ThemeManager>()
                        .map(|m| m.theme())
                        .unwrap_or(&crate::theme::DEFAULT_THEME);
                    let (font_size, fallback_line_height) =
                        crate::editor::shaping::table_cell_font_metrics_for(
                            *is_header,
                            self.font_size,
                            self.line_height,
                        );
                    let fallback_align = crate::editor::shaping::table_alignment_to_text_align(
                        alignments
                            .get(cell_idx)
                            .copied()
                            .unwrap_or(crate::markdown::TableAlignment::None),
                    );
                    let (cell_bounds, text_align, line_height) = if element_bounds
                        == self.viewport_bounds
                        && let Some(hint) = self
                            .painted_lines
                            .borrow()
                            .cell_bounds_hint(start_pos.line, cell_idx)
                    {
                        hint
                    } else {
                        let row_bounds = self.line_screen_bounds(start_pos.line, element_bounds);
                        let cell_boxes = crate::editor::shaping::compute_table_cell_boxes(
                            row_bounds.size.width,
                            cells.len(),
                        );
                        let cell_box = cell_boxes[cell_idx];
                        let is_last_row =
                            crate::markdown::table::is_last_table_row(&self.buffer, start_pos.line);
                        let quote_top = parsed
                            .quote
                            .filter(|q| q.is_start)
                            .map_or(px(0.0), |_| crate::editor::shaping::QUOTE_EDGE_PADDING);
                        let quote_bottom = parsed
                            .quote
                            .filter(|q| q.is_end)
                            .map_or(px(0.0), |_| crate::editor::shaping::QUOTE_EDGE_PADDING);
                        let (top_pad, cell_h) = crate::editor::shaping::table_row_content_rect(
                            row_bounds.size.height,
                            *is_header,
                            is_last_row,
                            quote_top,
                            quote_bottom,
                            self.font_size,
                            fallback_line_height,
                        );
                        let cell_x = row_bounds.origin.x + cell_box.inner_x;
                        (
                            Bounds::new(
                                point(cell_x, row_bounds.origin.y + top_pad),
                                size(cell_box.inner_width, cell_h),
                            ),
                            fallback_align,
                            fallback_line_height,
                        )
                    };
                    let disc_col = self.disclosure_col();
                    let sel_disc = self.is_selection_disclosure();
                    let scx = crate::editor::shaping::LineShapingContext::new(
                        theme,
                        None,
                        false,
                        is_disclosure_cell,
                        disc_col,
                    )
                    .with_selection_disclosure(sel_disc)
                    .with_ime_preedit(self.ime_preedit_on_line(start_pos.line));
                    let hovered_link_range = self
                        .hovered_link
                        .as_ref()
                        .filter(|hl| hl.line == start_pos.line)
                        .map(|hl| hl.col_range);
                    let shaped = crate::editor::shaping::shape_table_cell_metrics(
                        &cell.spans,
                        scx,
                        hovered_link_range,
                        font_size,
                        line_height,
                        cell_bounds.size.width,
                        cell_bounds.origin.y,
                        cell_bounds.size.height,
                        Some(start_pos.line),
                        Some(cell_idx),
                        self.buffer.revision(),
                        Some(&self.shaped_rows),
                        window.text_system(),
                        &window.text_style(),
                    );
                    (
                        cell_bounds,
                        point(cell_bounds.origin.x, shaped.origin_y),
                        line_height,
                        text_align,
                        shaped.wrapped_line,
                        shaped.row_metrics,
                        is_disclosure_cell,
                        disc_col,
                        sel_disc,
                    )
                };

                let mut pos_for_col = |col: usize| {
                    if let Some(wl) = wrapped_line.as_ref() {
                        let target_byte =
                            crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                                col,
                                &cell.spans,
                                disc_active,
                                disc_col,
                                false,
                                sel_disc,
                            );
                        crate::editor::shaping::aligned_position_in_wrapped_line(
                            wl,
                            target_byte,
                            &row_metrics,
                            origin,
                            text_bounds.size.width,
                            text_align,
                        )
                        .unwrap_or((origin, line_height))
                    } else {
                        (
                            point(
                                crate::editor::shaping::align_quad_origin_x(
                                    origin.x,
                                    text_bounds.size.width,
                                    px(0.0),
                                    text_align,
                                ),
                                origin.y,
                            ),
                            line_height,
                        )
                    }
                };
                return Some(range_ime_bounds(&mut pos_for_col));
            }

            if element_bounds == self.viewport_bounds
                && let Some(painted) = self.painted_line_geometry(start_pos.line, is_active_caret)
            {
                let mut pos_for_col = |col: usize| {
                    let target_byte =
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            col,
                            &parsed.spans,
                            painted.is_active_caret,
                            painted.disclosure_col,
                            painted.is_source,
                            painted.is_selection_disclosure,
                        );
                    let local_pos = painted
                        .wrapped_line
                        .as_deref()
                        .and_then(|wl| painted.row_metrics.position_for_index(wl, target_byte))
                        .unwrap_or_default();
                    let row_h = painted
                        .row_metrics
                        .row_for_byte(target_byte)
                        .map_or(painted.line_height, |r| r.height);
                    (
                        point(
                            painted.text_bounds.origin.x + local_pos.x,
                            painted.text_bounds.origin.y + local_pos.y,
                        ),
                        row_h,
                    )
                };
                return Some(range_ime_bounds(&mut pos_for_col));
            }

            let line_bounds = self.line_screen_bounds(start_pos.line, element_bounds);
            let theme = cx
                .try_global::<crate::theme::ThemeManager>()
                .map(|m| m.theme())
                .unwrap_or(&crate::theme::DEFAULT_THEME);
            let spec = self.line_text_spec(parsed, theme);
            let (wrap_width, scx) =
                self.line_shaping_from_spec_on_line(start_pos.line, &spec, is_active_caret, theme);
            let font_size = spec.font_size;
            let line_height = spec.line_height;

            let mut pos_for_col = |col: usize| {
                let (pos, row_h) = crate::editor::shaping::calculate_pos_and_row_height_from_col(
                    col,
                    parsed,
                    font_size,
                    line_height,
                    wrap_width,
                    scx,
                    window,
                );
                (
                    point(
                        line_bounds.origin.x + pos.x,
                        line_bounds.origin.y + pos.y + spec.top_offset,
                    ),
                    row_h,
                )
            };
            return Some(range_ime_bounds(&mut pos_for_col));
        }

        None
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let pos = self.find_pos_for_mouse_point(point, window);
        Some(
            self.buffer
                .pos_to_utf16_offset(crate::buffer::SourcePosition::from_position(pos)),
        )
    }
}
