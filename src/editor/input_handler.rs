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
        if !is_source {
            crate::markdown::normalize_buffer_math_cursor(&mut self.buffer);
        }
        self.track_buffer_change(cx, |this| {
            if let Some((open, close)) = pair {
                this.buffer.surround_selection(open, close);
            } else if !is_source && crate::markdown::needs_quote_separator_space(&this.buffer, text)
            {
                let mut spaced = String::with_capacity(1 + text.len());
                spaced.push(' ');
                spaced.push_str(text);
                this.buffer.insert_text(&spaced);
            } else {
                this.buffer.insert_text(text);
            }
            // Committing IME text closes the composition as one undo step.
            this.buffer.end_composition();
        });
        if !is_source {
            crate::markdown::normalize_buffer_math_cursor(&mut self.buffer);
        }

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
            if this.render_mode == RenderMode::LivePreview && fallback_marked.is_none() {
                let range = this.buffer.select_utf16_range(range_utf16.clone(), None);
                if range.is_empty()
                    && crate::markdown::needs_quote_separator_space(&this.buffer, new_text)
                {
                    let mut combined = String::with_capacity(1 + new_text.len());
                    combined.push(' ');
                    combined.push_str(new_text);
                    this.buffer.insert_text(&combined);
                    let mark_start = range.start + 1;
                    let new_len_u16 = new_text.encode_utf16().count();
                    this.marked_range =
                        (new_len_u16 > 0).then(|| mark_start..(mark_start + new_len_u16));
                    if let Some(sel) = new_selected_range {
                        let sel = sel.start.min(new_len_u16)..sel.end.min(new_len_u16);
                        let sel_head = this.buffer.utf16_offset_to_pos(mark_start + sel.end);
                        let sel_anchor = this.buffer.utf16_offset_to_pos(mark_start + sel.start);
                        this.buffer.set_selection(crate::buffer::Selection {
                            anchor: sel_anchor.to_position(),
                            head: sel_head.to_position(),
                        });
                    }
                    return;
                }
            }
            this.marked_range = this.buffer.replace_and_mark_utf16(
                range_utf16,
                fallback_marked,
                new_text,
                new_selected_range,
            );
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

                let (text_bounds, origin, line_height, text_align, wrapped_line, disc_active, disc_col, sel_disc) =
                    if let Some(painted) = painted_cell {
                        (
                            painted.text_bounds,
                            painted.origin,
                            painted.line_height,
                            painted.text_align,
                            painted.wrapped_line,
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
                        let fallback_align = match alignments
                            .get(cell_idx)
                            .copied()
                            .unwrap_or(crate::markdown::TableAlignment::None)
                        {
                            crate::markdown::TableAlignment::Center => TextAlign::Center,
                            crate::markdown::TableAlignment::Right => TextAlign::Right,
                            _ => TextAlign::Left,
                        };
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
                            let col_w = row_bounds.size.width / (cells.len() as f32);
                            let pad_x = px(12.0);
                            let pad_y = px(6.0);
                            let cell_x = row_bounds.origin.x + col_w * (cell_idx as f32) + pad_x;
                            let cell_w = (col_w - pad_x * 2.0).max(px(1.0));
                            let cell_h = (row_bounds.size.height - pad_y * 2.0)
                                .max(fallback_line_height);
                            (
                                Bounds::new(
                                    point(cell_x, row_bounds.origin.y + pad_y),
                                    size(cell_w, cell_h),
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
                        let (line_str, runs) = crate::editor::shaping::build_line_runs(
                            &cell.spans,
                            scx,
                            None,
                            &window.text_style(),
                        );
                        let wrapped = if line_str.is_empty() {
                            None
                        } else {
                            window
                                .text_system()
                                .shape_text(
                                    SharedString::from(line_str),
                                    font_size,
                                    &runs,
                                    Some(cell_bounds.size.width),
                                    None,
                                )
                                .ok()
                                .and_then(|mut lines| lines.pop())
                                .map(std::sync::Arc::new)
                        };
                        let visual_lines = wrapped
                            .as_ref()
                            .map_or(1, |wl| wl.wrap_boundaries.len() + 1);
                        let total_text_h = line_height * (visual_lines as f32);
                        let origin_y = cell_bounds.origin.y
                            + (cell_bounds.size.height - total_text_h).max(px(0.0)) / 2.0;
                        (
                            cell_bounds,
                            point(cell_bounds.origin.x, origin_y),
                            line_height,
                            text_align,
                            wrapped,
                            is_disclosure_cell,
                            disc_col,
                            sel_disc,
                        )
                    };

                let pos_for_col = |col: usize| {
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
                            line_height,
                            origin,
                            text_bounds.size.width,
                            text_align,
                        )
                        .unwrap_or(origin)
                    } else {
                        point(
                            crate::editor::shaping::align_quad_origin_x(
                                origin.x,
                                text_bounds.size.width,
                                px(0.0),
                                text_align,
                            ),
                            origin.y,
                        )
                    }
                };
                let start_cursor_pos = pos_for_col(start_pos.col);
                let width = if !range_utf16.is_empty() {
                    let end_pos = self.buffer.utf16_offset_to_pos(range_utf16.end);
                    if end_pos.line == start_pos.line && end_pos.col >= start_pos.col {
                        let end_cursor_pos = pos_for_col(end_pos.col);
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
                let anchor = pos_for_col(anchor_pos.col);
                return Some(Bounds {
                    origin: anchor,
                    size: size(width, line_height),
                });
            }

            if element_bounds == self.viewport_bounds
                && let Some(painted) = self.painted_line_geometry(start_pos.line, is_active_caret)
            {
                let pos_for_col = |col: usize| {
                    let target_byte =
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            col,
                            &parsed.spans,
                            painted.is_active_caret,
                            painted.disclosure_col,
                            painted.is_source,
                            painted.is_selection_disclosure,
                        );
                    painted
                        .wrapped_line
                        .as_ref()
                        .and_then(|wl| wl.position_for_index(target_byte, painted.line_height))
                        .unwrap_or_default()
                };
                let start_cursor_pos = pos_for_col(start_pos.col);
                let width = if !range_utf16.is_empty() {
                    let end_pos = self.buffer.utf16_offset_to_pos(range_utf16.end);
                    if end_pos.line == start_pos.line && end_pos.col >= start_pos.col {
                        (pos_for_col(end_pos.col).x - start_cursor_pos.x)
                            .abs()
                            .max(px(1.5))
                    } else {
                        px(1.5)
                    }
                } else {
                    px(1.5)
                };
                let anchor = pos_for_col(anchor_pos.col);
                return Some(Bounds {
                    origin: point(
                        painted.text_bounds.origin.x + anchor.x,
                        painted.text_bounds.origin.y + anchor.y,
                    ),
                    size: size(width, painted.line_height),
                });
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

            let start_cursor_pos = crate::editor::shaping::calculate_pos_from_col(
                start_pos.col,
                parsed,
                font_size,
                line_height,
                wrap_width,
                scx,
                window,
            );

            let width = if !range_utf16.is_empty() {
                let end_pos = self.buffer.utf16_offset_to_pos(range_utf16.end);
                if end_pos.line == start_pos.line && end_pos.col >= start_pos.col {
                    let end_cursor_pos = crate::editor::shaping::calculate_pos_from_col(
                        end_pos.col,
                        parsed,
                        font_size,
                        line_height,
                        wrap_width,
                        scx,
                        window,
                    );
                    (end_cursor_pos.x - start_cursor_pos.x).abs().max(px(1.5))
                } else {
                    px(1.5)
                }
            } else {
                px(1.5)
            };

            let anchor = crate::editor::shaping::calculate_pos_from_col(
                anchor_pos.col,
                parsed,
                font_size,
                line_height,
                wrap_width,
                scx,
                window,
            );

            return Some(Bounds {
                origin: point(
                    line_bounds.origin.x + anchor.x,
                    line_bounds.origin.y + anchor.y + spec.top_offset,
                ),
                size: size(width, line_height),
            });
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
