use super::indent::{
    bare_quote_prefix_len, canonical_quote_prefix, canonical_quote_prefix_with_depth,
    quote_prefix_len, quote_prefix_len_for_depth,
};
use super::prefix::{
    BlockPrefix, get_block_prefix_len, get_smart_continuation_prefix, is_thematic_break,
    parse_block_prefix, parse_heading_prefix,
};
use super::projection::{
    ProjectedBlock, ProjectedBlockKind, adjacent_buffer_live_editable_line, block_at_buffer,
};
use super::table::{
    TableMetadata, build_empty_table_row, get_cell_index_for_col, get_table_metadata,
    parse_source_table_row_cells,
};
use crate::buffer::{
    LineSource, Position, Selection, SourceLine, TextBuffer, char_col_to_byte_offset,
    remove_char_at_col,
};

fn buffer_line_quote_prefix_bytes(buffer: &TextBuffer, line: SourceLine, text: &str) -> usize {
    if quote_prefix_len(text) == 0 && bare_quote_prefix_len(text) == 0 {
        return 0;
    }
    buffer
        .line_index()
        .structure()
        .quote_prefix(line)
        .min(text.len())
}

/// Returns the character column where editable content begins on `line` in Live Preview,
/// combining any active outer blockquote prefix with the inner block prefix.
pub(crate) fn live_line_prefix_len(buffer: &TextBuffer, line: SourceLine) -> usize {
    let text = buffer.line_text(line).unwrap_or_default();
    let quote_bytes = buffer_line_quote_prefix_bytes(buffer, line, &text);
    let in_code_body = buffer
        .line_index()
        .fence_range(line)
        .is_some_and(|(open, _)| line > open);
    let inner_prefix = if in_code_body {
        0
    } else {
        get_block_prefix_len(&text[quote_bytes..])
    };
    let total_bytes = (quote_bytes + inner_prefix).min(text.len());
    text[..total_bytes].chars().count()
}

/// Live Preview editing and structural cursor policy over a [`TextBuffer`].
///
/// Separates Markdown block-boundary rules (delimiter protection, block
/// prefix degeneration, fenced/math/table containment, smart continuation) from
/// pure Rope source primitives in `buffer`.
pub struct LiveBuffer<'a> {
    buffer: &'a mut TextBuffer,
    allow_trailing_fence_newline: bool,
}

impl<'a> LiveBuffer<'a> {
    pub fn new(buffer: &'a mut TextBuffer) -> Self {
        Self {
            buffer,
            allow_trailing_fence_newline: true,
        }
    }

    pub fn allow_trailing_fence_newline(mut self, allow: bool) -> Self {
        self.allow_trailing_fence_newline = allow;
        self
    }

    fn block_at(&self, line: SourceLine) -> Option<ProjectedBlock> {
        block_at_buffer(self.buffer, line)
    }

    fn line_block_prefix_len(&self, line: SourceLine) -> usize {
        live_line_prefix_len(self.buffer, line)
    }

    fn line_quote_prefix_bytes(&self, line: SourceLine, text: &str) -> usize {
        buffer_line_quote_prefix_bytes(self.buffer, line, text)
    }

    fn is_blank_at_depth(&self, line: SourceLine, depth: usize) -> bool {
        if line.index() >= self.buffer.line_count() {
            return false;
        }
        let index = self.buffer.line_index();
        let structure = index.structure();
        if structure.quote_depth(line) != depth {
            return false;
        }
        let text = self.buffer.source_line(line);
        let quote_bytes = structure.quote_prefix(line).min(text.len());
        text[quote_bytes..].trim().is_empty()
    }

    fn is_separator_at_depth(&self, line: SourceLine, depth: usize) -> bool {
        if line.index() >= self.buffer.line_count() {
            return false;
        }
        self.block_at(line).is_some_and(|b| {
            matches!(b.kind, ProjectedBlockKind::BlankSeparator) && b.quote_depth == depth
        })
    }

    fn adjacent_editable(&self, from_line: SourceLine, forward: bool) -> Option<SourceLine> {
        adjacent_buffer_live_editable_line(self.buffer, from_line, forward)
    }

    fn is_next_math_boundary(&self, line: SourceLine) -> bool {
        let line_count = self.buffer.line_count();
        let next = line + 1;
        if next.index() >= line_count {
            return false;
        }
        let Some(next_block) = self.block_at(next) else {
            return false;
        };
        if next_block.is_math_delimiter(next) {
            return true;
        }
        matches!(next_block.kind, ProjectedBlockKind::BlankSeparator)
            && (next + 1).index() < line_count
            && self
                .block_at(next + 1)
                .is_some_and(|after| after.is_math_delimiter(next + 1))
    }

    fn is_prev_math_boundary(&self, line: SourceLine) -> bool {
        if line.index() == 0 {
            return false;
        }
        let prev = line - 1;
        let Some(prev_block) = self.block_at(prev) else {
            return false;
        };
        if prev_block.is_math_delimiter(prev) {
            return true;
        }
        matches!(prev_block.kind, ProjectedBlockKind::BlankSeparator)
            && prev.index() > 0
            && self
                .block_at(prev - 1)
                .is_some_and(|before| before.is_math_delimiter(prev - 1))
    }

    pub fn move_left(&mut self, select: bool) {
        self.buffer.set_column_goal(None);

        if !select && !self.buffer.selection().is_empty() {
            self.buffer
                .set_selection_direct(Selection::cursor(self.buffer.selection().start()));
            return;
        }

        let pos = self.buffer.selection().head;
        if let Some(block) = self.block_at(pos.line)
            && block.is_math_delimiter(pos.line)
        {
            let start = block.source_range.start;
            let end = block.source_range.end - 1;
            let target = if pos.line == start {
                self.adjacent_editable(start, false)
                    .map(|line| Position::new(line, self.buffer.line_len(line)))
                    .unwrap_or(Position::new(start + 1, 0))
            } else if end.index() > start.index() + 1 {
                Position::new(end - 1, self.buffer.line_len(end - 1))
            } else {
                self.adjacent_editable(start, false)
                    .map(|line| Position::new(line, self.buffer.line_len(line)))
                    .unwrap_or(Position::new(start, 0))
            };
            self.buffer.update_cursor(select, target);
            return;
        }

        let new_pos = if let Some(meta) = get_table_metadata(self.buffer, pos.line) {
            let cells =
                parse_source_table_row_cells(&self.buffer.line_text(pos.line).unwrap_or_default());
            let cell_idx = get_cell_index_for_col(&cells, pos.col);
            if let Some(cell) = cells.get(cell_idx) {
                if pos.col > cell.col_range.1 {
                    Position::new(pos.line, cell.col_range.1)
                } else if pos.col > cell.col_range.0 {
                    Position::new(pos.line, pos.col - 1)
                } else if cell_idx > 0 {
                    Position::new(pos.line, cells[cell_idx - 1].col_range.1)
                } else if pos.line.index() == meta.delimiter_line.index() + 1 {
                    let header_cells = parse_source_table_row_cells(
                        &self.buffer.line_text(meta.header_line).unwrap_or_default(),
                    );
                    let col = header_cells.last().map(|c| c.col_range.1).unwrap_or(2);
                    Position::new(meta.header_line, col)
                } else if pos.line.index() > meta.delimiter_line.index() + 1 {
                    let prev_row = pos.line - 1;
                    let prev_cells = parse_source_table_row_cells(
                        &self.buffer.line_text(prev_row).unwrap_or_default(),
                    );
                    let col = prev_cells.last().map(|c| c.col_range.1).unwrap_or(2);
                    Position::new(prev_row, col)
                } else if let Some(prev_line) = self.adjacent_editable(meta.header_line, false) {
                    Position::new(prev_line, self.buffer.line_len(prev_line))
                } else {
                    pos
                }
            } else {
                pos
            }
        } else {
            let prefix_len = self.line_block_prefix_len(pos.line);

            if pos.col <= prefix_len {
                if let Some(prev_line) = self.adjacent_editable(pos.line, false) {
                    Position::new(prev_line, self.buffer.line_len(prev_line))
                } else {
                    Position::new(pos.line, prefix_len)
                }
            } else if pos.col > 0 {
                Position::new(pos.line, pos.col - 1)
            } else if let Some(prev_line) = self.adjacent_editable(pos.line, false) {
                Position::new(prev_line, self.buffer.line_len(prev_line))
            } else {
                pos
            }
        };

        self.buffer.update_cursor(select, new_pos);
    }

    pub fn move_right(&mut self, select: bool) {
        self.buffer.set_column_goal(None);

        if !select && !self.buffer.selection().is_empty() {
            self.buffer
                .set_selection_direct(Selection::cursor(self.buffer.selection().end()));
            return;
        }

        let pos = self.buffer.selection().head;
        if let Some(block) = self.block_at(pos.line)
            && block.is_math_delimiter(pos.line)
        {
            let start = block.source_range.start;
            let end = block.source_range.end - 1;
            let target = if pos.line == start {
                if end.index() > start.index() + 1 {
                    Position::new(start + 1, 0)
                } else {
                    self.adjacent_editable(end, true)
                        .map(|line| Position::new(line, self.line_block_prefix_len(line)))
                        .unwrap_or(Position::new(end, 0))
                }
            } else {
                self.adjacent_editable(end, true)
                    .map(|line| Position::new(line, self.line_block_prefix_len(line)))
                    .unwrap_or(Position::new(end, 0))
            };
            self.buffer.update_cursor(select, target);
            return;
        }

        let line_len = self.buffer.line_len(pos.line);
        let new_pos = if let Some(meta) = get_table_metadata(self.buffer, pos.line) {
            let cells =
                parse_source_table_row_cells(&self.buffer.line_text(pos.line).unwrap_or_default());
            let cell_idx = get_cell_index_for_col(&cells, pos.col);
            if let Some(cell) = cells.get(cell_idx) {
                if pos.col < cell.col_range.0 {
                    Position::new(pos.line, cell.col_range.0)
                } else if pos.col < cell.col_range.1 {
                    Position::new(pos.line, pos.col + 1)
                } else if cell_idx + 1 < cells.len() {
                    Position::new(pos.line, cells[cell_idx + 1].col_range.0)
                } else if pos.line == meta.header_line {
                    let next_row = meta.delimiter_line.index() + 1;
                    if next_row < self.buffer.line_count()
                        && next_row <= meta.last_table_line.index()
                    {
                        let next_cells = parse_source_table_row_cells(
                            &self
                                .buffer
                                .line_text(SourceLine::new(next_row))
                                .unwrap_or_default(),
                        );
                        let col = next_cells.first().map(|c| c.col_range.0).unwrap_or(2);
                        Position::new(SourceLine::new(next_row), col)
                    } else {
                        pos
                    }
                } else if pos.line < meta.last_table_line {
                    let next_row = pos.line + 1;
                    let next_cells = parse_source_table_row_cells(
                        &self.buffer.line_text(next_row).unwrap_or_default(),
                    );
                    let col = next_cells.first().map(|c| c.col_range.0).unwrap_or(2);
                    Position::new(next_row, col)
                } else if let Some(next_line) = self.adjacent_editable(meta.last_table_line, true) {
                    Position::new(next_line, self.line_block_prefix_len(next_line))
                } else {
                    pos
                }
            } else {
                pos
            }
        } else {
            let prefix_len = self.line_block_prefix_len(pos.line);

            if pos.col < prefix_len {
                // Step over hidden prefix directly to right of first visible character
                Position::new(pos.line, (prefix_len + 1).min(line_len))
            } else if pos.col < line_len {
                Position::new(pos.line, pos.col + 1)
            } else if let Some(next_line) = self.adjacent_editable(pos.line, true) {
                let next_prefix = self.line_block_prefix_len(next_line);
                Position::new(next_line, next_prefix.min(self.buffer.line_len(next_line)))
            } else if !select
                && self.allow_trailing_fence_newline
                && (self.buffer.is_in_code_fence(pos.line)
                    || self.buffer.is_closing_code_fence(pos.line))
                && self.ensure_trailing_code_fence_newline().is_some()
            {
                return;
            } else {
                pos
            }
        };

        self.buffer.update_cursor(select, new_pos);
    }

    pub fn move_vertical(&mut self, is_down: bool, select: bool) {
        let pos = self.buffer.selection().head;
        let goal = match self.buffer.column_goal() {
            Some(g) => g,
            None => {
                let g = pos.col;
                self.buffer.set_column_goal(Some(g));
                g
            }
        };

        let target_line = self.adjacent_editable(pos.line, is_down);
        let new_pos = if let Some(target) = target_line {
            let prefix = self.line_block_prefix_len(target);
            let is_opening_fence = self
                .buffer
                .line_index()
                .fence_range(target)
                .is_some_and(|(open, _)| target == open);
            let col = if is_opening_fence {
                self.buffer.line_len(target)
            } else {
                goal.max(prefix).min(self.buffer.line_len(target))
            };
            Position::new(target, col)
        } else if is_down
            && !select
            && self.allow_trailing_fence_newline
            && (self.buffer.is_in_code_fence(pos.line)
                || self.buffer.is_closing_code_fence(pos.line))
            && self.ensure_trailing_code_fence_newline().is_some()
        {
            return;
        } else if is_down {
            Position::new(pos.line, self.buffer.line_len(pos.line))
        } else {
            Position::new(SourceLine::new(0), 0)
        };

        self.buffer.update_cursor(select, new_pos);
    }

    pub fn move_up(&mut self, select: bool) {
        self.move_vertical(false, select);
    }

    pub fn move_down(&mut self, select: bool) {
        self.move_vertical(true, select);
    }

    pub fn move_to_line_start(&mut self, select: bool) {
        self.buffer.set_column_goal(None);
        let pos = self.buffer.selection().head;
        let new_col = self.line_block_prefix_len(pos.line);
        self.buffer
            .update_cursor(select, Position::new(pos.line, new_col));
    }

    pub fn insert_newline(&mut self) {
        if self.buffer.selection().is_empty() {
            let pos = self.buffer.selection().head;
            let fence_hint = FenceHint::from_buffer(self.buffer, pos.line);
            let edit = newline_edit_in_container(self.buffer, fence_hint, pos.line, pos.col);
            self.buffer.replace_line_range(
                edit.start,
                edit.remove_count,
                edit.inserted,
                Selection::cursor(edit.cursor),
            );
            return;
        }

        // The selection is deleted and the newline inserted as one undo step.
        let (start, end) = self.buffer.selection().range();
        let (start, end) = (
            self.buffer.clamp_position(start),
            self.buffer.clamp_position(end),
        );
        let overlay = SelectionDeleted::new(self.buffer, start, end);
        let fence_hint = FenceHint::scan(&overlay, start.line);
        let edit = newline_edit_in_container(&overlay, fence_hint, start.line, start.col);
        let (from, remove_count, inserted) =
            overlay.compose(edit.start, edit.remove_count, edit.inserted);
        self.buffer.replace_line_range(
            from,
            remove_count,
            inserted,
            Selection::cursor(edit.cursor),
        );
    }

    pub fn insert_line_below_block(&mut self) {
        let pos = self.buffer.selection().head;
        let closing_idx = self
            .buffer
            .line_index()
            .fence_range(pos.line)
            .and_then(|(_, close)| close.map(|close| close.index()));

        let anchor = closing_idx.unwrap_or(pos.line.index().min(self.buffer.line_count() - 1));
        let has_blank_after = anchor + 1 < self.buffer.line_count()
            && self
                .buffer
                .line_text(SourceLine::new(anchor + 1))
                .is_some_and(|line| line.trim().is_empty());
        let (insert_at, inserted_count) = if has_blank_after {
            let has_second_blank = anchor + 2 < self.buffer.line_count()
                && self
                    .buffer
                    .line_text(SourceLine::new(anchor + 2))
                    .is_some_and(|line| line.trim().is_empty());
            (
                SourceLine::new(anchor + 2),
                usize::from(!has_second_blank) + 1,
            )
        } else {
            (SourceLine::new(anchor + 1), 2)
        };
        self.buffer.replace_line_range(
            insert_at,
            0,
            vec![String::new(); inserted_count],
            Selection::cursor(Position::new(SourceLine::new(anchor + 2), 0)),
        );
    }

    pub(crate) fn ensure_math_block_content_line(
        &mut self,
        start_line: SourceLine,
    ) -> Option<Position> {
        let block = self.block_at(start_line)?;
        if !matches!(block.kind, ProjectedBlockKind::MathBlock) {
            return None;
        }
        let start = block.source_range.start;
        if start != start_line {
            return None;
        }
        let end = if block.is_enclosed_container {
            block.source_range.end - 1
        } else {
            block.source_range.end
        };
        if block.source_range.end.index()
            > start.index() + if block.is_enclosed_container { 2 } else { 1 }
        {
            return None;
        }

        let opener = self.buffer.line_text(start).unwrap_or_default();
        let quote_bytes = self.line_quote_prefix_bytes(start, &opener);
        let prefix = canonical_quote_prefix(&opener[..quote_bytes]);
        let col = prefix.chars().count();
        let pos = Position::new(end, col);
        self.buffer
            .replace_line_range(end, 0, vec![prefix], Selection::cursor(pos));
        Some(pos)
    }

    pub fn backspace(&mut self) {
        self.buffer.set_column_goal(None);
        if self.buffer.backspace_auto_pair() {
            return;
        }

        if !self.buffer.selection().is_empty() {
            self.buffer
                .replace_range(self.buffer.selection().range(), "");
            return;
        }

        let pos = self.buffer.selection().head;
        let block = self.block_at(pos.line);
        if block
            .as_ref()
            .is_some_and(|b| b.is_math_delimiter(pos.line))
        {
            return;
        }

        let line = self.buffer.line_text(pos.line).unwrap_or_default();
        let quote_bytes = self.line_quote_prefix_bytes(pos.line, &line);
        let quote_depth = self.buffer.line_index().structure().quote_depth(pos.line);
        let quote_chars = line[..quote_bytes].chars().count();
        let inner = &line[quote_bytes..];
        let inner_col = pos.col.saturating_sub(quote_chars);

        if quote_depth == 0 && pos.col == 0 && self.is_prev_math_boundary(pos.line) {
            return;
        }

        if block
            .as_ref()
            .is_some_and(|b| matches!(b.kind, ProjectedBlockKind::ThematicBreak))
        {
            if quote_depth == 0 {
                let blank_after = (pos.line + 1).index() < self.buffer.line_count()
                    && self.buffer.source_line(pos.line + 1).trim().is_empty();
                if pos.line.index() > 0 && self.buffer.source_line(pos.line - 1).trim().is_empty() {
                    self.buffer.replace_line_range(
                        pos.line,
                        1 + usize::from(blank_after),
                        vec![],
                        Selection::cursor(Position::new(pos.line - 1, 0)),
                    );
                } else {
                    self.buffer.replace_line_range(
                        pos.line,
                        1 + usize::from(blank_after),
                        vec![String::new()],
                        Selection::cursor(Position::new(pos.line, 0)),
                    );
                }
            } else {
                let canonical = canonical_quote_prefix(&line[..quote_bytes]);
                let canonical_chars = canonical.chars().count();
                self.buffer.replace_line_range(
                    pos.line,
                    1,
                    vec![canonical],
                    Selection::cursor(Position::new(pos.line, canonical_chars)),
                );
            }
            return;
        }

        if let Some(ref b) = block
            && matches!(b.kind, ProjectedBlockKind::CodeBlock { .. })
            && b.is_enclosed_container
            && pos.line == b.source_range.start
        {
            let min_col = b.editable_min_col(self.buffer, pos.line);
            if pos.col > min_col {
                self.buffer
                    .replace_range((Position::new(pos.line, pos.col - 1), pos), "");
            }
            return;
        }

        if let Some(ref b) = block
            && matches!(b.kind, ProjectedBlockKind::CodeBlock { .. })
            && b.is_enclosed_container
            && b.source_range.end.index() - b.source_range.start.index() == 3
            && pos.line == b.source_range.start + 1
            && inner.is_empty()
        {
            let start = pos.line - 1;
            let canonical = canonical_quote_prefix(&line[..quote_bytes]);
            let canonical_chars = canonical.chars().count();
            let blank_after = self.is_blank_at_depth(pos.line + 2, quote_depth);
            let blank_before =
                start.index() > 0 && self.is_blank_at_depth(start - 1, quote_depth);
            let target_line = if blank_before { start - 1 } else { start };
            let target_col = if blank_before {
                let prev = self.buffer.source_line(target_line);
                let prev_qb = self.line_quote_prefix_bytes(target_line, &prev);
                prev[..prev_qb].chars().count()
            } else {
                canonical_chars
            };
            self.buffer.replace_line_range(
                start,
                3 + usize::from(blank_after),
                vec![canonical; if blank_before { 1 } else { 2 }],
                Selection::cursor(Position::new(target_line, target_col)),
            );
            return;
        }

        let in_code_body = block.as_ref().is_some_and(|b| {
            matches!(b.kind, ProjectedBlockKind::CodeBlock { .. })
                && pos.line > b.source_range.start
        });
        let in_math_body = block.as_ref().is_some_and(|b| {
            matches!(b.kind, ProjectedBlockKind::MathBlock) && !b.is_math_delimiter(pos.line)
        });

        // Inside a quoted code or math body, Backspace at the start of the inner
        // content merges into the previous body line (or stops at the opening
        // delimiter) rather than stripping the outer blockquote marker.
        if quote_depth > 0 && pos.col <= quote_chars && (in_code_body || in_math_body) {
            let first_body = block
                .as_ref()
                .map_or(pos.line, |b| b.source_range.start + 1);
            if pos.line > first_body {
                let prev = pos.line - 1;
                self.buffer.replace_range(
                    (
                        Position::new(prev, self.buffer.line_len(prev)),
                        Position::new(pos.line, quote_chars),
                    ),
                    "",
                );
            }
            return;
        }

        let inner_leading_spaces = inner.chars().take_while(|c| *c == ' ').count();
        if inner_col >= 4 && inner_col <= inner_leading_spaces {
            let spaces = if inner_col % 4 == 0 { 4 } else { inner_col % 4 };
            self.buffer
                .replace_range((Position::new(pos.line, pos.col - spaces), pos), "");
            return;
        }

        // Layer 1: strip an inner block prefix (heading / list) while preserving
        // any outer blockquote prefix.
        if !in_code_body
            && !in_math_body
            && let Some(inner_prefix) = parse_block_prefix(inner)
            && !matches!(
                inner_prefix.kind,
                BlockPrefix::Fence { .. } | BlockPrefix::Quote
            )
            && inner_col <= inner_prefix.total_len
        {
            let split = char_col_to_byte_offset(inner, inner_prefix.total_len);
            let leading = char_col_to_byte_offset(inner, inner_prefix.leading_spaces);
            let orig_quote = &line[..quote_bytes];
            let content = format!("{orig_quote}{}{}", &inner[..leading], &inner[split..]);
            let is_list = matches!(
                inner_prefix.kind,
                BlockPrefix::Task { .. } | BlockPrefix::Bullet { .. } | BlockPrefix::Ordered { .. }
            );
            let sep = canonical_quote_prefix(orig_quote);
            let prev_has_same_container_content = pos.line.index() > 0 && {
                let prev = pos.line - 1;
                if quote_depth == 0 {
                    !self.buffer.source_line(prev).trim().is_empty()
                } else {
                    self.buffer.line_index().structure().quote_depth(prev) >= quote_depth
                        && !self.is_blank_at_depth(prev, quote_depth)
                }
            };
            let next_needs_sep = (pos.line + 1).index() >= self.buffer.line_count() || {
                let next = pos.line + 1;
                if quote_depth == 0 {
                    !self.buffer.source_line(next).trim().is_empty()
                } else {
                    self.buffer.line_index().structure().quote_depth(next) >= quote_depth
                        && !self.is_blank_at_depth(next, quote_depth)
                }
            };
            let (inserted, cursor_line) = if is_list && prev_has_same_container_content {
                let mut inserted = vec![sep.clone(), content];
                if next_needs_sep {
                    inserted.push(sep);
                }
                (inserted, pos.line + 1)
            } else {
                (vec![content], pos.line)
            };
            self.buffer.replace_line_range(
                pos.line,
                1,
                inserted,
                Selection::cursor(Position::new(
                    cursor_line,
                    quote_chars + inner_prefix.leading_spaces,
                )),
            );
            return;
        }

        // Layer 2: strip one outer blockquote layer (`> > ` -> `> `, `> ` -> ``),
        // absorbing adjacent same-depth BlankSeparators so no dangling `> ` lines remain.
        if quote_depth > 0 && pos.col <= quote_chars {
            let parent_depth = quote_depth - 1;
            let parent_prefix =
                canonical_quote_prefix_with_depth(&line[..quote_bytes], parent_depth);
            let parent_prefix_chars = parent_prefix.chars().count();
            let content = format!("{parent_prefix}{inner}");

            let prev_is_same_depth_sep =
                pos.line.index() > 0 && self.is_separator_at_depth(pos.line - 1, quote_depth);
            let next_is_same_depth_sep = (pos.line + 1).index() < self.buffer.line_count()
                && self.is_separator_at_depth(pos.line + 1, quote_depth);

            let replace_start = if prev_is_same_depth_sep {
                pos.line - 1
            } else {
                pos.line
            };
            let remove_count =
                1 + usize::from(prev_is_same_depth_sep) + usize::from(next_is_same_depth_sep);
            let after_idx = pos.line.index() + 1 + usize::from(next_is_same_depth_sep);

            let need_leading_sep = if prev_is_same_depth_sep {
                replace_start.index() > 0
                    && !self.is_blank_at_depth(replace_start - 1, parent_depth)
            } else {
                pos.line.index() > 0 && !self.is_blank_at_depth(pos.line - 1, parent_depth)
            };
            let need_trailing_sep = after_idx < self.buffer.line_count()
                && !self.is_blank_at_depth(SourceLine::new(after_idx), parent_depth);

            let mut inserted = Vec::with_capacity(3);
            if need_leading_sep {
                inserted.push(parent_prefix.clone());
            }
            let cursor_line = replace_start + inserted.len();
            inserted.push(content);
            if need_trailing_sep {
                inserted.push(parent_prefix);
            }

            self.buffer.replace_line_range(
                replace_start,
                remove_count,
                inserted,
                Selection::cursor(Position::new(cursor_line, parent_prefix_chars)),
            );
            return;
        }

        if pos.col > 0 {
            self.buffer
                .replace_range((Position::new(pos.line, pos.col - 1), pos), "");
        } else if pos.line.index() > 0 {
            if self
                .block_at(pos.line - 1)
                .is_some_and(|b| b.is_closing_fence(pos.line - 1))
            {
                let target = pos.line.saturating_sub(2);
                // A boundary jump is undoable even when it changes only the selection.
                self.buffer.replace_line_range(
                    pos.line,
                    usize::from(line.is_empty()),
                    vec![],
                    Selection::cursor(Position::new(target, self.buffer.line_len(target))),
                );
            } else if pos.line.index() >= 2
                && self.buffer.source_line(pos.line - 1).trim().is_empty()
                && self
                    .block_at(pos.line - 2)
                    .is_some_and(|b| b.is_closing_fence(pos.line - 2))
            {
                let target = pos.line.saturating_sub(3);
                self.buffer.replace_line_range(
                    pos.line - 1,
                    1,
                    vec![],
                    Selection::cursor(Position::new(target, self.buffer.line_len(target))),
                );
            } else {
                let previous = if pos.line.index() >= 2
                    && self.buffer.source_line(pos.line - 1).trim().is_empty()
                    && self
                        .block_at(pos.line - 2)
                        .is_some_and(|b| b.is_editable_line(pos.line - 2))
                {
                    pos.line - 2
                } else {
                    pos.line - 1
                };
                self.buffer.replace_range(
                    (Position::new(previous, self.buffer.line_len(previous)), pos),
                    "",
                );
            }
        }
    }

    pub fn delete_forward(&mut self) {
        self.buffer.set_column_goal(None);
        if !self.buffer.selection().is_empty() {
            self.buffer
                .replace_range(self.buffer.selection().range(), "");
            return;
        }

        let pos = self.buffer.selection().head;
        let Some(block) = self.block_at(pos.line) else {
            return;
        };
        if block.is_math_delimiter(pos.line)
            || (block.is_enclosed_container && !block.is_editable_line(pos.line))
        {
            return;
        }

        if matches!(block.kind, ProjectedBlockKind::ThematicBreak) {
            let line = self.buffer.line_text(pos.line).unwrap_or_default();
            let quote_bytes = self.line_quote_prefix_bytes(pos.line, &line);
            let replacement = canonical_quote_prefix(&line[..quote_bytes]);
            let col = replacement.chars().count();
            self.buffer.replace_line_range(
                pos.line,
                1,
                vec![replacement],
                Selection::cursor(Position::new(pos.line, col)),
            );
            return;
        }

        let line_len = self.buffer.line_len(pos.line);
        if pos.col < line_len {
            self.buffer
                .replace_range((pos, Position::new(pos.line, pos.col + 1)), "");
            return;
        }

        if (pos.line + 1).index() >= self.buffer.line_count() {
            return;
        }

        let allow_merge = if block.is_enclosed_container {
            block.next_intra_block_editable_line(pos.line).is_some()
        } else {
            !self.is_next_math_boundary(pos.line)
        };
        if allow_merge {
            let next_line = pos.line + 1;
            if block.quote_depth > 0 {
                if self.is_separator_at_depth(next_line, block.quote_depth) {
                    self.buffer
                        .replace_line_range(next_line, 1, vec![], Selection::cursor(pos));
                    return;
                }
                if self.buffer.line_index().structure().quote_depth(next_line) >= block.quote_depth
                {
                    let next_text = self.buffer.source_line(next_line);
                    let strip =
                        quote_prefix_len_for_depth(&next_text, block.quote_depth).min(next_text.len());
                    let next_col = next_text[..strip].chars().count();
                    self.buffer
                        .replace_range((pos, Position::new(next_line, next_col)), "");
                    return;
                }
            }
            self.buffer
                .replace_range((pos, Position::new(next_line, 0)), "");
        }
    }

    fn table_navigate_or_insert_next_row(
        &mut self,
        meta: &TableMetadata,
        target_cell_idx: Option<usize>,
    ) {
        let pos = self.buffer.selection().head;
        let resolve_col = |cells: &[super::TableCell]| match target_cell_idx {
            Some(idx) => cells.get(idx).map(|c| c.col_range.1).unwrap_or(2),
            None => cells.first().map(|c| c.col_range.1).unwrap_or(2),
        };
        let build_row_with_quote = || {
            let header = self.buffer.line_text(meta.header_line).unwrap_or_default();
            let qlen = quote_prefix_len(&header);
            format!(
                "{}{}",
                &header[..qlen],
                build_empty_table_row(meta.num_columns)
            )
        };

        if pos.line == meta.header_line {
            let next_row = meta.delimiter_line.index() + 1;
            if next_row < self.buffer.line_count() && next_row <= meta.last_table_line.index() {
                let next_cells = parse_source_table_row_cells(
                    &self
                        .buffer
                        .line_text(SourceLine::new(next_row))
                        .unwrap_or_default(),
                );
                let target_col = resolve_col(&next_cells);
                self.buffer
                    .set_selection_direct(Selection::cursor(Position::new(
                        SourceLine::new(next_row),
                        target_col,
                    )));
                return;
            }
            let new_row = build_row_with_quote();
            let cells = parse_source_table_row_cells(&new_row);
            let col = resolve_col(&cells);
            self.buffer.replace_line_range(
                meta.delimiter_line + 1,
                0,
                vec![new_row],
                Selection::cursor(Position::new(meta.delimiter_line + 1, col)),
            );
            return;
        }

        if pos.line < meta.last_table_line {
            let next_row = pos.line + 1;
            let next_cells =
                parse_source_table_row_cells(&self.buffer.line_text(next_row).unwrap_or_default());
            let target_col = resolve_col(&next_cells);
            self.buffer
                .set_selection_direct(Selection::cursor(Position::new(next_row, target_col)));
            return;
        }

        let new_row = build_row_with_quote();
        let insert_idx = meta.last_table_line.index() + 1;
        let cells = parse_source_table_row_cells(&new_row);
        let col = resolve_col(&cells);
        self.buffer.replace_line_range(
            SourceLine::new(insert_idx),
            0,
            vec![new_row],
            Selection::cursor(Position::new(SourceLine::new(insert_idx), col)),
        );
    }

    pub fn table_tab_forward(&mut self) -> bool {
        let pos = self.buffer.selection().head;
        let Some(meta) = get_table_metadata(self.buffer, pos.line) else {
            return false;
        };

        let current_cells =
            parse_source_table_row_cells(&self.buffer.line_text(pos.line).unwrap_or_default());
        let cell_idx = get_cell_index_for_col(&current_cells, pos.col);

        if cell_idx + 1 < current_cells.len() {
            let target_col = current_cells[cell_idx + 1].col_range.1;
            self.buffer
                .set_selection_direct(Selection::cursor(Position::new(pos.line, target_col)));
            return true;
        }

        self.table_navigate_or_insert_next_row(&meta, None);
        true
    }

    pub fn table_tab_backward(&mut self) -> bool {
        let pos = self.buffer.selection().head;
        let Some(meta) = get_table_metadata(self.buffer, pos.line) else {
            return false;
        };

        let current_cells =
            parse_source_table_row_cells(&self.buffer.line_text(pos.line).unwrap_or_default());
        let cell_idx = get_cell_index_for_col(&current_cells, pos.col);

        if cell_idx > 0 {
            let target_col = current_cells[cell_idx - 1].col_range.1;
            self.buffer
                .set_selection_direct(Selection::cursor(Position::new(pos.line, target_col)));
            return true;
        }

        if pos.line == meta.delimiter_line + 1 {
            let header_cells = parse_source_table_row_cells(
                &self.buffer.line_text(meta.header_line).unwrap_or_default(),
            );
            let target_col = header_cells.last().map(|c| c.col_range.1).unwrap_or(2);
            self.buffer
                .set_selection_direct(Selection::cursor(Position::new(
                    meta.header_line,
                    target_col,
                )));
            return true;
        }

        if pos.line > meta.delimiter_line + 1 {
            let prev_row = pos.line - 1;
            let prev_cells =
                parse_source_table_row_cells(&self.buffer.line_text(prev_row).unwrap_or_default());
            let target_col = prev_cells.last().map(|c| c.col_range.1).unwrap_or(2);
            self.buffer
                .set_selection_direct(Selection::cursor(Position::new(prev_row, target_col)));
            return true;
        }

        true
    }

    pub fn table_enter_next_row(&mut self) -> bool {
        let pos = self.buffer.selection().head;
        let Some(meta) = get_table_metadata(self.buffer, pos.line) else {
            return false;
        };

        let current_cells =
            parse_source_table_row_cells(&self.buffer.line_text(pos.line).unwrap_or_default());
        let cell_idx = get_cell_index_for_col(&current_cells, pos.col);

        self.table_navigate_or_insert_next_row(&meta, Some(cell_idx));
        true
    }

    pub fn table_backspace(&mut self) -> bool {
        let pos = self.buffer.selection().head;
        if get_table_metadata(self.buffer, pos.line).is_none() {
            return false;
        }

        if !self.buffer.selection().is_empty() {
            self.buffer.insert_text("");
            return true;
        }

        let current_cells =
            parse_source_table_row_cells(&self.buffer.line_text(pos.line).unwrap_or_default());
        let cell_idx = get_cell_index_for_col(&current_cells, pos.col);
        if let Some(cell) = current_cells.get(cell_idx) {
            if pos.col <= cell.col_range.0 {
                return true;
            }

            self.buffer.record_single_line_edit(pos.line, |line, sel| {
                if pos.col > 0 {
                    remove_char_at_col(line, pos.col - 1);
                    *sel = Selection::cursor(Position::new(pos.line, pos.col - 1));
                }
            });
            return true;
        }

        true
    }

    pub fn ensure_trailing_code_fence_newline(&mut self) -> Option<Position> {
        let last_idx = self.buffer.line_count().saturating_sub(1);
        let last_line = SourceLine::new(last_idx);
        if self.buffer.is_in_code_fence(last_line) || self.buffer.is_closing_code_fence(last_line) {
            let closing = self.buffer.is_closing_code_fence(last_line);
            let inserted = if closing {
                vec![String::new(), String::new()]
            } else {
                vec!["```".to_string(), String::new()]
            };
            self.buffer.replace_line_range(
                SourceLine::new(self.buffer.line_count()),
                0,
                inserted,
                Selection::cursor(Position::new(
                    SourceLine::new(self.buffer.line_count() + 1),
                    0,
                )),
            );
            Some(self.buffer.selection().head)
        } else if last_idx > 0
            && (self.buffer.is_in_code_fence(SourceLine::new(last_idx - 1))
                || self
                    .buffer
                    .is_closing_code_fence(SourceLine::new(last_idx - 1)))
            && self
                .buffer
                .line_text(last_line)
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            self.buffer.replace_line_range(
                SourceLine::new(self.buffer.line_count()),
                0,
                vec![String::new()],
                Selection::cursor(Position::new(SourceLine::new(self.buffer.line_count()), 0)),
            );
            Some(self.buffer.selection().head)
        } else {
            None
        }
    }
}

/// Inserts an empty block before an unfenced block. Each empty block occupies
/// an editable source line followed by its own blank separator, regardless of
/// whether the following block is a heading or a paragraph. Enter at the start
/// of that block leaves the caret on `following_line`, the block the user was
/// already editing.
struct PrependBlockPlan {
    inserted_line_count: usize,
    following_line: SourceLine,
}

fn prepend_block_plan(
    lines: &(impl LineSource + ?Sized),
    block_line: SourceLine,
) -> PrependBlockPlan {
    let has_separator_before = super::blank_run_before_ends_with_separator(lines, block_line);
    // Insert [empty block, separator] when the preceding source already has
    // its separator. Otherwise insert [separator, empty block, separator].
    let editable_offset = usize::from(block_line.index() > 0 && !has_separator_before);
    let inserted_line_count = editable_offset + 2;
    PrependBlockPlan {
        inserted_line_count,
        following_line: block_line + inserted_line_count,
    }
}

/// A newline edit expressed as a line-range replacement, so both the rope path
/// and the materialized-selection path apply one decision.
struct NewlineEdit {
    start: SourceLine,
    remove_count: usize,
    inserted: Vec<String>,
    cursor: Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MathDelimiterState {
    Unclosed,
    OpenerEmpty,
    OpenerNonEmpty,
    Closer,
}

fn math_delimiter_state(
    line: SourceLine,
    math_range: Option<(SourceLine, Option<SourceLine>)>,
) -> MathDelimiterState {
    let Some((start, Some(end))) = math_range else {
        return MathDelimiterState::Unclosed;
    };
    if start != line {
        MathDelimiterState::Closer
    } else if end.index() == start.index() + 1 {
        MathDelimiterState::OpenerEmpty
    } else {
        MathDelimiterState::OpenerNonEmpty
    }
}

#[derive(Clone, Copy)]
struct FenceHint {
    in_fence_body: bool,
    fence_has_close: bool,
    in_math_body: bool,
    math_delimiter: MathDelimiterState,
    quote_bytes: usize,
    quote_depth: usize,
    container_start: SourceLine,
    container_end: SourceLine,
}

impl FenceHint {
    fn from_buffer(buffer: &TextBuffer, line: SourceLine) -> Self {
        let index = buffer.line_index();
        let structure = index.structure();
        let fence = structure.fence_range(line);
        let math_range = structure.math_range(line);
        let text = buffer.line_text(line).unwrap_or_default();
        let quote_bytes = structure.quote_prefix(line).min(text.len());
        let quote_depth = structure.quote_depth(line);
        let line_count = buffer.line_count();

        let (container_start, container_end) = if quote_depth == 0 {
            (SourceLine::new(0), SourceLine::new(line_count))
        } else {
            let start = if line.index() == 0 {
                0
            } else if let Some((blank_range, preceded_by_content)) =
                structure.container_blank_range(line.index() - 1)
                && structure.quote_depth(line - 1) == quote_depth
            {
                if preceded_by_content {
                    blank_range.start - 1
                } else {
                    blank_range.start
                }
            } else if structure.quote_depth(line - 1) >= quote_depth {
                line.index() - 1
            } else {
                line.index()
            };
            let mut end = (line.index() + 1).min(line_count);
            let limit = (line.index() + 3).min(line_count);
            while end < limit && structure.quote_depth(SourceLine::new(end)) >= quote_depth {
                end += 1;
            }
            (SourceLine::new(start), SourceLine::new(end))
        };

        Self {
            in_fence_body: fence.is_some_and(|(open, _)| line > open),
            fence_has_close: fence.is_some_and(|(_, close)| close.is_some()),
            in_math_body: math_range.is_some_and(|(open, _)| line > open),
            math_delimiter: math_delimiter_state(line, math_range),
            quote_bytes,
            quote_depth,
            container_start,
            container_end,
        }
    }

    fn scan(lines: &(impl LineSource + ?Sized), line: SourceLine) -> Self {
        let target = line.index();
        let line_count = lines.line_count();
        let mut suppressed = Vec::new();

        let (target_fence, math_range, quote_bytes, quote_depth, container_start, container_end) = loop {
            let mut in_raw_code = false;
            let mut in_quoted_code = false;
            let mut in_math = false;
            let mut in_quote = false;
            let mut active_fence: Option<usize> = None;
            let mut active_math: Option<usize> = None;
            let mut target_fence: Option<(usize, bool)> = None;
            let mut math_range: Option<(SourceLine, Option<SourceLine>)> = None;
            let mut target_qp = 0usize;
            let mut target_depth = 0usize;
            let mut container_start = 0usize;
            let mut container_end = line_count;
            let mut prev_depth = 0usize;
            let mut prev_is_blank = false;
            let mut blank_run_start = 0usize;
            let mut blank_run_preceded = false;

            for idx in 0..line_count {
                let text = lines.source_line(SourceLine::new(idx));
                let mut raw = super::structure::classify(&text);
                let mut projected = super::structure::classify(&text[raw.quote_prefix..]);
                if suppressed.contains(&idx) {
                    raw.is_fence = false;
                    raw.is_math_delim = false;
                    projected.is_fence = false;
                    projected.is_math_delim = false;
                }
                let (qp, depth) = if in_raw_code || raw.is_fence {
                    (0, 0)
                } else if raw.bare_quote_prefix > 0 && in_quote {
                    (raw.bare_quote_prefix, raw.bare_quote_depth)
                } else {
                    (raw.quote_prefix, raw.quote_depth)
                };
                let is_blank = if in_raw_code {
                    raw.is_blank
                } else if raw.bare_quote_prefix > 0 && !raw.is_fence {
                    qp == raw.bare_quote_prefix
                } else {
                    projected.is_blank
                };

                if idx == target {
                    target_qp = qp;
                    target_depth = depth;
                    if depth > 0 {
                        container_start = if target == 0 {
                            0
                        } else if prev_is_blank && prev_depth == depth {
                            if blank_run_preceded {
                                blank_run_start - 1
                            } else {
                                blank_run_start
                            }
                        } else if prev_depth >= depth {
                            target - 1
                        } else {
                            target
                        };
                        container_end = (target + 1).min(line_count);
                    }
                } else if idx > target
                    && idx < target + 3
                    && target_depth > 0
                    && container_end == idx
                    && depth >= target_depth
                {
                    container_end = idx + 1;
                }

                if is_blank {
                    if idx == 0 || !prev_is_blank || depth != prev_depth {
                        blank_run_start = idx;
                        blank_run_preceded = idx > 0 && prev_depth >= depth;
                    }
                }
                prev_depth = depth;
                prev_is_blank = is_blank;
                in_quote = qp > 0;

                if in_raw_code {
                    if raw.is_fence {
                        if let Some(open) = active_fence.take()
                            && (open..=idx).contains(&target)
                        {
                            target_fence = Some((open, true));
                        }
                        in_raw_code = false;
                    }
                } else if in_quoted_code {
                    if projected.is_fence {
                        if let Some(open) = active_fence.take()
                            && (open..=idx).contains(&target)
                        {
                            target_fence = Some((open, true));
                        }
                        in_quoted_code = false;
                    }
                } else if in_math {
                    if projected.is_math_delim {
                        if let Some(open) = active_math.take()
                            && (open..=idx).contains(&target)
                        {
                            math_range = Some((SourceLine::new(open), Some(SourceLine::new(idx))));
                        }
                        in_math = false;
                    }
                } else if raw.is_fence {
                    in_raw_code = true;
                    active_fence = Some(idx);
                } else if projected.is_fence {
                    in_quoted_code = true;
                    active_fence = Some(idx);
                } else if projected.is_math_delim {
                    in_math = true;
                    active_math = Some(idx);
                }

                if idx >= target + 2 && active_fence.is_none() && active_math.is_none() {
                    break;
                }
            }

            if let Some(unclosed) = active_fence.or(active_math) {
                suppressed.push(unclosed);
            } else {
                break (
                    target_fence,
                    math_range,
                    target_qp,
                    target_depth,
                    SourceLine::new(container_start),
                    SourceLine::new(container_end),
                );
            }
        };

        let in_fence_body = target_fence.is_some_and(|(open, _)| target > open);
        let fence_has_close = target_fence.is_some_and(|(_, closed)| closed);
        let in_math_body = math_range.is_some_and(|(open, _)| line > open);

        Self {
            in_fence_body,
            fence_has_close,
            in_math_body,
            math_delimiter: math_delimiter_state(line, math_range),
            quote_bytes,
            quote_depth,
            container_start,
            container_end,
        }
    }
}

/// View over a contiguous blockquote container slice `[start, end)` with the
/// outer `depth` blockquote markers stripped from every line, allowing inner
/// Markdown newline rules to execute identically to top-level Markdown.
struct QuotedContainerSlice<'a, L: LineSource + ?Sized> {
    lines: &'a L,
    start: SourceLine,
    end: SourceLine,
    depth: usize,
}

impl<L: LineSource + ?Sized> LineSource for QuotedContainerSlice<'_, L> {
    fn line_count(&self) -> usize {
        self.end.index().saturating_sub(self.start.index())
    }

    fn source_line(&self, line: SourceLine) -> std::borrow::Cow<'_, str> {
        let orig_line = self.start + line.index();
        let raw = self.lines.source_line(orig_line);
        let strip = quote_prefix_len_for_depth(&raw, self.depth).min(raw.len());
        match raw {
            std::borrow::Cow::Borrowed(text) => std::borrow::Cow::Borrowed(&text[strip..]),
            std::borrow::Cow::Owned(text) if strip == 0 => std::borrow::Cow::Owned(text),
            std::borrow::Cow::Owned(text) => std::borrow::Cow::Owned(text[strip..].to_owned()),
        }
    }
}

fn newline_edit_in_container(
    lines: &(impl LineSource + ?Sized),
    fence_hint: FenceHint,
    line: SourceLine,
    col: usize,
) -> NewlineEdit {
    if fence_hint.quote_depth == 0 {
        return newline_edit(lines, fence_hint, line, col);
    }

    let raw_line = lines.source_line(line).into_owned();
    let quote_bytes = fence_hint.quote_bytes.min(raw_line.len());
    let quote_chars = raw_line[..quote_bytes].chars().count();
    let orig_prefix = &raw_line[..quote_bytes];
    let canonical = canonical_quote_prefix(orig_prefix);
    let preserve_orig_prefix = orig_prefix.ends_with([' ', '\t']);

    let slice = QuotedContainerSlice {
        lines,
        start: fence_hint.container_start,
        end: fence_hint.container_end,
        depth: fence_hint.quote_depth,
    };
    let inner_line = SourceLine::new(line.index() - fence_hint.container_start.index());
    let inner_col = col.saturating_sub(quote_chars);
    let inner_edit = newline_edit(&slice, fence_hint, inner_line, inner_col);

    let prefix_for = |idx: usize, inner_text: &str| -> &str {
        if preserve_orig_prefix
            && idx == 0
            && inner_edit.start == inner_line
            && inner_edit.remove_count > 0
            && !inner_text.is_empty()
        {
            orig_prefix
        } else {
            &canonical
        }
    };

    let inserted: Vec<String> = inner_edit
        .inserted
        .iter()
        .enumerate()
        .map(|(idx, inner_text)| format!("{}{inner_text}", prefix_for(idx, inner_text)))
        .collect();

    let edit_start_idx = inner_edit.start.index();
    let cursor_inner_idx = inner_edit.cursor.line.index();
    let cursor_quote_chars =
        if cursor_inner_idx >= edit_start_idx && cursor_inner_idx < edit_start_idx + inserted.len()
        {
            let inserted_idx = cursor_inner_idx - edit_start_idx;
            prefix_for(inserted_idx, &inner_edit.inserted[inserted_idx])
                .chars()
                .count()
        } else {
            let orig_idx = if cursor_inner_idx < edit_start_idx {
                fence_hint.container_start.index() + cursor_inner_idx
            } else {
                fence_hint.container_start.index() + cursor_inner_idx + inner_edit.remove_count
                    - inserted.len()
            };
            let orig = lines.source_line(SourceLine::new(orig_idx));
            let strip = quote_prefix_len_for_depth(&orig, fence_hint.quote_depth).min(orig.len());
            orig[..strip].chars().count()
        };

    NewlineEdit {
        start: fence_hint.container_start + edit_start_idx,
        remove_count: inner_edit.remove_count,
        inserted,
        cursor: Position::new(
            fence_hint.container_start + cursor_inner_idx,
            cursor_quote_chars + inner_edit.cursor.col,
        ),
    }
}

/// A document with a selection already removed, computed lazily so a newline
/// over a selection does not materialize the untouched lines.
struct SelectionDeleted<'a> {
    buffer: &'a TextBuffer,
    start: Position,
    end: Position,
    joined: String,
}

impl<'a> SelectionDeleted<'a> {
    fn new(buffer: &'a TextBuffer, start: Position, end: Position) -> Self {
        let start_line = buffer.line_text(start.line).unwrap_or_default();
        let start_byte = char_col_to_byte_offset(&start_line, start.col);
        let end_line = if start.line == end.line {
            start_line.clone()
        } else {
            buffer.line_text(end.line).unwrap_or_default()
        };
        let end_byte = char_col_to_byte_offset(&end_line, end.col);
        Self {
            buffer,
            start,
            end,
            joined: format!("{}{}", &start_line[..start_byte], &end_line[end_byte..]),
        }
    }

    fn raw_count(&self) -> usize {
        self.buffer.line_count() - self.end.line.index() + self.start.line.index()
    }

    fn padded(&self) -> bool {
        self.raw_count() == 1 && self.joined.is_empty()
    }

    fn compose(
        &self,
        edit_start: SourceLine,
        remove_count: usize,
        mut inserted: Vec<String>,
    ) -> (SourceLine, usize, Vec<String>) {
        let join = self.start.line.index();
        let collapsed = self.end.line.index() - join;
        let edit_at = edit_start.index();
        let edit_end = edit_at + remove_count;
        let view_lo = edit_at.min(join);
        let view_hi = edit_end.max(join + 1);

        let mut lines = Vec::new();
        for idx in view_lo..edit_at {
            lines.push(self.source_line(SourceLine::new(idx)).into_owned());
        }
        lines.append(&mut inserted);
        for idx in edit_end..view_hi {
            lines.push(self.source_line(SourceLine::new(idx)).into_owned());
        }

        let map_end = |index: usize| {
            if index <= join {
                index
            } else {
                index + collapsed
            }
        };
        let original_end = map_end(view_hi.min(self.raw_count()));
        (SourceLine::new(view_lo), original_end - view_lo, lines)
    }
}

impl LineSource for SelectionDeleted<'_> {
    fn line_count(&self) -> usize {
        self.raw_count() + usize::from(self.padded())
    }

    fn source_line(&self, line: SourceLine) -> std::borrow::Cow<'_, str> {
        let idx = line.index();
        if self.padded() && idx == self.raw_count() {
            return std::borrow::Cow::Borrowed("");
        }
        if idx == self.start.line.index() {
            return std::borrow::Cow::Borrowed(&self.joined);
        }
        let original = if idx < self.start.line.index() {
            idx
        } else {
            idx + self.end.line.index() - self.start.line.index()
        };
        self.buffer.source_line(SourceLine::new(original))
    }
}

fn newline_edit(
    lines: &(impl LineSource + ?Sized),
    fence_hint: FenceHint,
    line: SourceLine,
    col: usize,
) -> NewlineEdit {
    let line_count = lines.line_count();
    let current_line = lines.source_line(line).into_owned();
    let cursor_below = || NewlineEdit {
        start: line + 1,
        remove_count: 0,
        inserted: vec![String::new()],
        cursor: Position::new(line + 1, 0),
    };

    if current_line.is_empty() {
        let next_has_content =
            line.index() + 1 < line_count && !lines.source_line(line + 1).trim().is_empty();
        return if next_has_content {
            cursor_below()
        } else {
            appended_block(lines, line)
        };
    }

    let current_chars_len = current_line.chars().count();
    let col = col.min(current_chars_len);
    let trimmed = current_line.trim_start();
    let leading_spaces = current_line.len() - trimmed.len();
    let split_byte = char_col_to_byte_offset(&current_line, col);
    let left = current_line[..split_byte].to_string();
    let right = current_line[split_byte..].to_string();
    let split_here = || NewlineEdit {
        start: line,
        remove_count: 1,
        inserted: vec![left.clone(), right.clone()],
        cursor: Position::new(line + 1, 0),
    };

    if fence_hint.in_fence_body {
        return split_here();
    }

    if trimmed.starts_with("```") && !fence_hint.in_math_body {
        let mut inserted = vec![current_line];
        if !fence_hint.fence_has_close {
            inserted.extend([String::new(), "```".to_string(), String::new()]);
        }
        return NewlineEdit {
            start: line,
            remove_count: 1,
            inserted,
            cursor: Position::new(line + 1, 0),
        };
    }

    if trimmed == "$$" && col == current_chars_len {
        return math_delimiter_edit(lines, line, fence_hint.math_delimiter);
    }
    if is_thematic_break(trimmed) {
        return appended_block(lines, line);
    }

    if let Some((_level, prefix_len)) = parse_heading_prefix(trimmed) {
        let actual_prefix_len = leading_spaces + prefix_len;
        return if col <= actual_prefix_len {
            prepended_block(lines, line, actual_prefix_len)
        } else if col >= current_chars_len {
            appended_block(lines, line)
        } else {
            NewlineEdit {
                start: line,
                remove_count: 1,
                inserted: vec![left, String::new(), right],
                cursor: Position::new(line + 2, 0),
            }
        };
    }

    let empty_block_prefix = parse_block_prefix(&current_line).is_some_and(|prefix| {
        !matches!(
            prefix.kind,
            BlockPrefix::Heading { .. } | BlockPrefix::Fence { .. } | BlockPrefix::Quote
        ) && current_chars_len <= prefix.total_len
    });
    if empty_block_prefix {
        let next_is_blank =
            line.index() + 1 < line_count && lines.source_line(line + 1).trim().is_empty();
        let mut inserted = vec![String::new(), String::new()];
        if !next_is_blank {
            inserted.push(String::new());
        }
        return NewlineEdit {
            start: line,
            remove_count: 1,
            inserted,
            cursor: Position::new(line + 1, 0),
        };
    }

    if let Some(prefix) = get_smart_continuation_prefix(&current_line) {
        let prefix_len = prefix.chars().count();
        return NewlineEdit {
            start: line,
            remove_count: 1,
            inserted: vec![left, format!("{prefix}{right}")],
            cursor: Position::new(line + 1, prefix_len),
        };
    }

    if col == 0 {
        // Enter at the start of a block opens an empty block above it and
        // leaves the caret on the block the user was already editing.
        return prepended_block(lines, line, 0);
    }
    if col >= current_chars_len {
        return appended_block(lines, line);
    }
    NewlineEdit {
        start: line,
        remove_count: 1,
        inserted: vec![left, String::new(), right],
        cursor: Position::new(line + 2, 0),
    }
}

/// Enter at the end of a `$$` line. A closing delimiter of an existing math block
/// is ordinary text and falls through to the remaining rules.
fn math_delimiter_edit(
    lines: &(impl LineSource + ?Sized),
    line: SourceLine,
    state: MathDelimiterState,
) -> NewlineEdit {
    let cursor_below = || NewlineEdit {
        start: line + 1,
        remove_count: 0,
        inserted: vec![String::new()],
        cursor: Position::new(line + 1, 0),
    };
    match state {
        MathDelimiterState::Unclosed => NewlineEdit {
            start: line + 1,
            remove_count: 0,
            inserted: vec![String::new(), "$$".to_string(), String::new()],
            cursor: Position::new(line + 1, 0),
        },
        MathDelimiterState::Closer => NewlineEdit {
            start: line,
            remove_count: 1,
            inserted: vec![lines.source_line(line).into_owned(), String::new()],
            cursor: Position::new(line + 1, 0),
        },
        MathDelimiterState::OpenerEmpty => cursor_below(),
        MathDelimiterState::OpenerNonEmpty => NewlineEdit {
            start: line,
            remove_count: 0,
            inserted: Vec::new(),
            cursor: Position::new(line + 1, 0),
        },
    }
}

fn prepended_block(
    lines: &(impl LineSource + ?Sized),
    line: SourceLine,
    cursor_col: usize,
) -> NewlineEdit {
    let plan = prepend_block_plan(lines, line);
    NewlineEdit {
        start: line,
        remove_count: 0,
        inserted: vec![String::new(); plan.inserted_line_count],
        cursor: Position::new(plan.following_line, cursor_col),
    }
}

fn appended_block(lines: &(impl LineSource + ?Sized), line: SourceLine) -> NewlineEdit {
    let line_count = lines.line_count();
    let blank_at = |offset: usize| {
        line.index() + offset < line_count && lines.source_line(line + offset).trim().is_empty()
    };
    let (start_offset, inserted_count) = if blank_at(1) {
        (2, usize::from(!blank_at(2)) + 1)
    } else {
        (1, 2)
    };
    NewlineEdit {
        start: line + start_offset,
        remove_count: 0,
        inserted: vec![String::new(); inserted_count],
        cursor: Position::new(line + 2, 0),
    }
}

/// Returns true when typing non-whitespace `text` at a collapsed caret at the
/// end of a contextual bare quote line (`>`, `  >`, `> >`, `>>`) in Live Preview
/// needs an automatic separating space so the line becomes `> <text>` rather than
/// breaking out of the blockquote as `>text`.
pub fn needs_quote_separator_space(buffer: &TextBuffer, text: &str) -> bool {
    let Some(first) = text.chars().next() else {
        return false;
    };
    if matches!(first, ' ' | '\t' | '\n' | '\r') || !buffer.selection().is_empty() {
        return false;
    }
    let pos = buffer.cursor_pos();
    let Some(line) = buffer.line_text(pos.line) else {
        return false;
    };
    if bare_quote_prefix_len(&line) == 0 {
        return false;
    }
    let quote_bytes = buffer.line_index().structure().quote_prefix(pos.line);
    quote_bytes == line.len() && pos.col == line.chars().count()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageInsertionTarget {
    /// Insert before source line `0..=buffer.line_count()`.
    AtBoundary(usize),
    /// Replace an already-empty editable paragraph line with the image block(s).
    ReplaceEmptyLine(SourceLine),
}

/// Resolves where pasted images should be inserted relative to the current cursor,
/// placing them as an independent block below the current block rather than splitting prose.
pub fn resolve_paste_image_target(buffer: &TextBuffer) -> ImageInsertionTarget {
    let line = buffer.cursor_pos().line;
    let is_blank_line = buffer
        .line_text(line)
        .is_some_and(|text| text.trim().is_empty());
    let block = block_at_buffer(buffer, line);

    if is_blank_line
        && block
            .as_ref()
            .is_some_and(|b| matches!(b.kind, ProjectedBlockKind::Paragraph))
    {
        return ImageInsertionTarget::ReplaceEmptyLine(line);
    }

    match block {
        Some(b) => ImageInsertionTarget::AtBoundary(b.source_range.end.index()),
        None => ImageInsertionTarget::AtBoundary(buffer.line_count()),
    }
}

/// Inserts one or more standalone Markdown image lines as independent paragraph block(s).
pub fn insert_image_blocks(
    buffer: &mut TextBuffer,
    target: ImageInsertionTarget,
    image_lines: &[String],
) {
    if image_lines.is_empty() {
        return;
    }

    let mut block_body = Vec::with_capacity(image_lines.len() * 2 - 1);
    for (idx, line) in image_lines.iter().enumerate() {
        if idx > 0 {
            block_body.push(String::new());
        }
        block_body.push(line.clone());
    }
    let last_body_offset = block_body.len() - 1;
    let last_img_col = image_lines
        .last()
        .map_or(0, |line| line.chars().count());

    let line_count = buffer.line_count();
    let is_blank = |idx: usize| -> bool {
        buffer
            .line_text(SourceLine::new(idx))
            .is_some_and(|l| l.trim().is_empty())
    };

    if buffer.is_empty() || (line_count == 1 && is_blank(0)) {
        let last_line = SourceLine::new(last_body_offset);
        buffer.replace_line_range(
            SourceLine::new(0),
            line_count,
            block_body,
            Selection::cursor(Position::new(last_line, last_img_col)),
        );
        return;
    }

    match target {
        ImageInsertionTarget::ReplaceEmptyLine(line) if line.index() < line_count => {
            let line_idx = line.index();
            let need_leading_blank = line_idx > 0 && !is_blank(line_idx - 1);
            let need_trailing_blank = line_idx + 1 < line_count && !is_blank(line_idx + 1);

            let mut inserted = Vec::with_capacity(block_body.len() + 2);
            if need_leading_blank {
                inserted.push(String::new());
            }
            let first_body_offset = inserted.len();
            inserted.extend(block_body);
            if need_trailing_blank {
                inserted.push(String::new());
            }

            let last_line = SourceLine::new(line_idx + first_body_offset + last_body_offset);
            buffer.replace_line_range(
                line,
                1,
                inserted,
                Selection::cursor(Position::new(last_line, last_img_col)),
            );
        }
        ImageInsertionTarget::ReplaceEmptyLine(line) => {
            let before = line.index().min(line_count);
            let need_leading_blank = before > 0 && !is_blank(before - 1);
            let mut inserted = Vec::with_capacity(block_body.len() + 1);
            if need_leading_blank {
                inserted.push(String::new());
            }
            let first_body_offset = inserted.len();
            inserted.extend(block_body);
            let last_line = SourceLine::new(before + first_body_offset + last_body_offset);
            buffer.replace_line_range(
                SourceLine::new(before),
                0,
                inserted,
                Selection::cursor(Position::new(last_line, last_img_col)),
            );
        }
        ImageInsertionTarget::AtBoundary(before_line) => {
            let before = before_line.min(line_count);
            let replace_extra_blank =
                before < line_count && is_blank(before) && before > 0 && is_blank(before - 1);
            let remove_count = usize::from(replace_extra_blank);
            let need_leading_blank = !replace_extra_blank && before > 0 && !is_blank(before - 1);
            let need_trailing_blank =
                !replace_extra_blank && before < line_count && !is_blank(before);

            let mut inserted = Vec::with_capacity(block_body.len() + 2);
            if need_leading_blank {
                inserted.push(String::new());
            }
            let first_body_offset = inserted.len();
            inserted.extend(block_body);
            if need_trailing_blank {
                inserted.push(String::new());
            }

            let last_line = SourceLine::new(before + first_body_offset + last_body_offset);
            buffer.replace_line_range(
                SourceLine::new(before),
                remove_count,
                inserted,
                Selection::cursor(Position::new(last_line, last_img_col)),
            );
        }
    }
}
