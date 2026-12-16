use ropey::Rope;
#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

mod fingerprint;
#[cfg(test)]
mod fingerprint_loading_tests;
#[cfg(test)]
mod history_tests;
mod loading;
pub(crate) use loading::StreamingBuffer;
pub(crate) mod movement;
pub(crate) mod operations;
mod parser_summary;
pub(crate) mod primitives;
mod source;
mod structure_index;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use parser_summary::{BlockState, PrefixSummary};
pub use primitives::*;
pub use source::LineSource;
pub(crate) use source::SourceSnapshot;
pub(crate) use structure_index::StructureIndex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    #[inline]
    pub fn as_str(&self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    #[inline]
    pub fn detect(content: &str) -> Self {
        if content.contains("\r\n") {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditDelta {
    pub start_line: SourceLine,
    pub old_line_count: usize,
    pub new_line_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedBaseline {
    pub content_hash: u64,
    pub revision: u64,
    pub line_count: usize,
    pub char_count: usize,
    pub is_empty_doc: bool,
}

/// Document state captured when an IME composition starts.
#[derive(Clone, Debug)]
struct CompositionCheckpoint {
    rope: Rope,
    selection: Selection,
    version: usize,
    empty_doc: bool,
    line_count: usize,
    pending_trigger_before: Option<SourceLine>,
    /// Non-coalesced history steps pushed since the checkpoint.
    steps: usize,
    /// Lines before this index were untouched by every composition step.
    min_start: usize,
    /// Trailing lines untouched by every composition step.
    min_suffix: usize,
}

#[derive(Clone, Debug)]
pub struct TextBuffer {
    /// Normalized document text; line strings are materialized only on demand.
    pub(in crate::buffer) rope: Rope,
    pub(in crate::buffer) selection: Selection,
    pub(in crate::buffer) file_path: Option<PathBuf>,
    pub(in crate::buffer) line_ending: LineEnding,
    pub(in crate::buffer) last_saved_mtime: Option<SystemTime>,
    pub(in crate::buffer) is_dirty: bool,
    pub(in crate::buffer) column_goal: Option<usize>,

    undo_stack: VecDeque<UndoStep>,
    redo_stack: VecDeque<UndoStep>,

    saved_baseline: SavedBaseline,
    line_fingerprints: fingerprint::FingerprintState,
    pub(in crate::buffer) version: usize,
    pub(in crate::buffer) revision: u64,
    last_edit_time: Option<Instant>,
    is_empty_doc: bool,
    /// Active IME composition; its pre-edit history steps are squashed on end.
    composition: Option<CompositionCheckpoint>,

    pub(in crate::buffer) line_index_cache: RefCell<Option<movement::LineIndex>>,
    pub(in crate::buffer) last_edit_delta: Option<EditDelta>,
    pub(in crate::buffer) pending_block_trigger: Option<SourceLine>,
    pub(in crate::buffer) structure_epoch: u64,
    total_word_count: usize,
    #[cfg(test)]
    full_line_materializations: Cell<usize>,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new()
    }
}

pub fn compute_lines_hash(lines: &[String]) -> u64 {
    fingerprint::hash_lines(lines)
}

#[inline]
pub(crate) fn char_col_to_byte_offset(s: &str, char_col: usize) -> usize {
    s.char_indices()
        .nth(char_col)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[inline]
pub(crate) fn remove_char_at_col(line: &mut String, col: usize) {
    let b = char_col_to_byte_offset(line, col);
    if b < line.len() {
        line.remove(b);
    }
}

impl TextBuffer {
    fn replace_rope_lines(
        &mut self,
        start_line: SourceLine,
        old_line_count: usize,
        inserted_lines: &[String],
    ) {
        let start = start_line.index().min(self.rope.len_lines());
        let end_line = start.saturating_add(old_line_count);
        let mut start_char = self.rope.line_to_char(start);
        let end_char = if end_line < self.rope.len_lines() {
            self.rope.line_to_char(end_line)
        } else {
            self.rope.len_chars()
        };
        if end_line >= self.rope.len_lines() && inserted_lines.is_empty() && start > 0 {
            start_char -= 1;
        }
        let mut replacement = inserted_lines.join("\n");
        if end_line < self.rope.len_lines() && !inserted_lines.is_empty() {
            replacement.push('\n');
        } else if start == self.rope.len_lines()
            && old_line_count == 0
            && start > 0
            && !inserted_lines.is_empty()
        {
            replacement.insert(0, '\n');
        }
        self.rope.remove(start_char..end_char);
        self.rope.insert(start_char, &replacement);
    }

    pub fn new() -> Self {
        Self::from_str("", None)
    }

    pub fn from_str(content: &str, file_path: Option<PathBuf>) -> Self {
        let mut buffer =
            Self::from_bytes(content.as_bytes(), file_path).expect("str is valid UTF-8");
        let result = buffer.fingerprint_job().unwrap().run();
        buffer.install_fingerprints(result, buffer.revision);
        buffer
    }

    fn from_rope(
        rope: Rope,
        line_ending: LineEnding,
        total_word_count: usize,
        file_path: Option<PathBuf>,
    ) -> Self {
        let is_empty_doc = rope.len_chars() == 0;
        let line_fingerprints = fingerprint::FingerprintState::Pending {
            baseline: Some(rope.clone()),
        };
        let saved_line_count = if is_empty_doc { 2 } else { rope.len_lines() };
        let baseline_char_count = rope.len_chars();

        Self {
            rope,
            selection: Selection::cursor(Position::new(SourceLine::new(0), 0)),
            file_path,
            line_ending,
            last_saved_mtime: None,
            is_dirty: false,
            column_goal: None,
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            saved_baseline: SavedBaseline {
                content_hash: 0,
                revision: 0,
                line_count: saved_line_count,
                char_count: baseline_char_count,
                is_empty_doc,
            },
            line_fingerprints,
            version: 0,
            revision: 0,
            last_edit_time: None,
            is_empty_doc,
            composition: None,
            line_index_cache: RefCell::new(None),
            last_edit_delta: None,
            pending_block_trigger: None,
            structure_epoch: 0,
            total_word_count,
            #[cfg(test)]
            full_line_materializations: Cell::new(0),
        }
    }

    fn old_rope_lines(&self, start: usize, count: usize, empty_before: bool) -> Vec<String> {
        if empty_before || self.rope.len_chars() == 0 {
            return vec![String::new(); count];
        }
        (start..start + count)
            .map(|line_idx| {
                let mut line = self
                    .rope
                    .get_line(line_idx)
                    .map(|line| line.to_string())
                    .unwrap_or_default();
                if line.ends_with('\n') {
                    line.pop();
                }
                line
            })
            .collect()
    }

    fn position_to_rope_char(&self, pos: Position) -> usize {
        if self.is_empty_doc {
            return 0;
        }
        let line = pos
            .line
            .index()
            .min(self.rope.len_lines().saturating_sub(1));
        self.rope.line_to_char(line) + pos.col.min(self.line_len(SourceLine::new(line)))
    }

    fn rope_char_to_position(&self, char_idx: usize) -> Position {
        if self.rope.len_chars() == 0 {
            return Position::default();
        }
        let char_idx = char_idx.min(self.rope.len_chars());
        let line = self.rope.char_to_line(char_idx);
        let col = char_idx.saturating_sub(self.rope.line_to_char(line));
        Position::new(SourceLine::new(line), col)
    }

    fn replace_range_in_rope(&mut self, range: (Position, Position), text: &str) -> Position {
        let (start, end) = if range.0 <= range.1 {
            range
        } else {
            (range.1, range.0)
        };
        let start = self.clamp_position(start);
        let end = self.clamp_position(end);
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() && range.0 == range.1 {
            return self.clamp_position(range.0);
        }
        let cursor_before = self.selection;
        let version_before = self.version;
        let pending_trigger_before = self.pending_block_trigger;
        let old_empty = self.is_empty_doc;
        let old_document_line_count = self.line_count();
        let old_count = if old_empty {
            2
        } else {
            end.line.index().saturating_sub(start.line.index()) + 1
        };
        let old_lines = UndoLines::capture(&self.rope, start.line.index(), old_count, old_empty);
        let start_char = self.position_to_rope_char(start);
        let end_char = self.position_to_rope_char(end);
        let at_document_end = end_char == self.rope.len_chars();
        let old_has_trailing_newline = self
            .rope
            .len_chars()
            .checked_sub(1)
            .map(|idx| self.rope.char(idx) == '\n')
            .unwrap_or(false);
        self.rope.remove(start_char..end_char);

        let append_virtual_trailing_line = old_empty
            || (at_document_end && (old_has_trailing_newline || normalized.ends_with('\n')));
        let mut replacement = normalized.clone();
        if append_virtual_trailing_line && !replacement.ends_with('\n') && !replacement.is_empty() {
            replacement.push('\n');
        }
        self.rope.insert(start_char, &replacement);

        self.is_empty_doc = self.rope.len_chars() == 0;
        let new_cursor_char = start_char + normalized.chars().count();
        let new_cursor = self.rope_char_to_position(new_cursor_char);
        let new_count = if self.is_empty_doc {
            2
        } else {
            normalized.matches('\n').count()
                + 1
                + usize::from(append_virtual_trailing_line && !normalized.ends_with('\n'))
        };
        let new_lines =
            UndoLines::capture(&self.rope, start.line.index(), new_count, self.is_empty_doc);

        self.version = self.version.wrapping_add(1);
        self.finish_history_metrics(start.line, &old_lines, &new_lines);
        let step = UndoStep {
            start_line: start.line,
            old_lines,
            new_lines,
            old_empty_doc: old_empty,
            new_empty_doc: self.is_empty_doc,
            old_document_line_count,
            new_document_line_count: self.line_count(),
            cursor_before,
            cursor_after: Selection::cursor(new_cursor),
            version_before,
            version_after: self.version,
            pending_trigger_before,
            pending_trigger_after: self.pending_block_trigger,
        };
        self.selection = Selection::cursor(new_cursor);
        self.push_undo_step(step, false);
        new_cursor
    }

    #[inline]
    pub fn lines(&self) -> Vec<String> {
        self.to_lines()
    }

    #[inline]
    pub fn line(&self, source_line: SourceLine) -> Option<String> {
        if self.is_empty_doc {
            return (source_line.index() < 2).then(String::new);
        }
        self.line_text(source_line)
    }

    pub fn line_text(&self, source_line: SourceLine) -> Option<String> {
        if self.is_empty_doc {
            return (source_line.index() < 2).then(String::new);
        }
        if source_line.index() >= self.rope.len_lines() {
            return None;
        }
        let mut line = self.rope.line(source_line.index()).to_string();
        if line.ends_with('\n') {
            line.pop();
        }
        Some(line)
    }

    pub fn to_lines(&self) -> Vec<String> {
        #[cfg(test)]
        self.full_line_materializations
            .set(self.full_line_materializations.get() + 1);
        if self.is_empty_doc {
            return vec![String::new(), String::new()];
        }
        (0..self.rope.len_lines())
            .map(|line| self.line_text(SourceLine::new(line)).unwrap_or_default())
            .collect()
    }

    #[inline]
    pub fn line_count(&self) -> usize {
        if self.is_empty_doc {
            2
        } else {
            self.rope.len_lines()
        }
    }

    #[cfg(test)]
    pub(crate) fn full_line_materializations(&self) -> usize {
        self.full_line_materializations.get()
    }

    #[inline]
    fn has_only_empty_sentinel_lines(&self) -> bool {
        self.rope.len_chars() == 0
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.is_empty_doc && self.has_only_empty_sentinel_lines()
    }

    #[inline]
    pub fn selection(&self) -> Selection {
        self.selection
    }

    #[inline]
    pub fn cursor_pos(&self) -> Position {
        self.selection.head
    }

    #[inline]
    pub fn file_path(&self) -> Option<&Path> {
        self.file_path.as_deref()
    }

    #[inline]
    pub fn file_path_buf(&self) -> Option<PathBuf> {
        self.file_path.clone()
    }

    #[inline]
    pub fn set_file_path(&mut self, path: Option<PathBuf>) {
        self.file_path = path;
    }

    #[inline]
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    #[inline]
    pub fn set_last_saved_mtime(&mut self, mtime: Option<SystemTime>) {
        self.last_saved_mtime = mtime;
    }

    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.is_dirty
    }

    #[inline]
    pub fn version(&self) -> usize {
        self.version
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub fn structure_epoch(&self) -> u64 {
        self.structure_epoch
    }

    #[inline]
    pub fn pending_block_trigger(&self) -> Option<SourceLine> {
        self.pending_block_trigger
    }

    pub fn set_pending_block_trigger(&mut self, line: Option<SourceLine>) {
        let clamped = line.filter(|l| l.index() < self.line_count());
        if let Some(top) = self.undo_stack.back_mut()
            && top.version_after == self.version
        {
            top.pending_trigger_after = clamped;
        }
        if self.pending_block_trigger == clamped {
            return;
        }
        self.pending_block_trigger = clamped;
        self.structure_epoch = self.structure_epoch.wrapping_add(1);
    }

    #[inline]
    pub fn last_edit_delta(&self) -> Option<EditDelta> {
        self.last_edit_delta
    }

    pub fn line_len(&self, source_line: SourceLine) -> usize {
        if self.is_empty_doc {
            return 0;
        }
        self.rope.get_line(source_line.index()).map_or(0, |line| {
            line.len_chars()
                - usize::from(line.len_chars() > 0 && line.char(line.len_chars() - 1) == '\n')
        })
    }

    pub fn clamp_position(&self, pos: Position) -> Position {
        if self.line_count() == 0 {
            return Position::new(SourceLine::new(0), 0);
        }
        let line = pos
            .line
            .min(crate::buffer::SourceLine::new(self.line_count() - 1));
        let max_col = self.line_len(line);
        let col = pos.col.min(max_col);
        Position::new(line, col)
    }

    pub fn to_string_content(&self) -> String {
        if self.is_empty() {
            String::new()
        } else {
            self.rope
                .to_string()
                .replace('\n', self.line_ending.as_str())
        }
    }

    pub fn to_string_normalized(&self) -> String {
        if self.is_empty() {
            String::new()
        } else {
            self.rope.to_string()
        }
    }

    /// A cheap, immutable copy-on-write snapshot for background readers.
    pub fn text_snapshot(&self) -> Rope {
        self.rope.clone()
    }

    pub fn prepared_content_hash(&self) -> Option<u64> {
        match &self.line_fingerprints {
            fingerprint::FingerprintState::Ready(fingerprints) => Some(fingerprints.content_hash()),
            fingerprint::FingerprintState::Pending { .. } => None,
        }
    }

    pub fn compute_rope_content_hash(rope: &Rope) -> u64 {
        fingerprint::LineFingerprints::new(rope).content_hash()
    }

    pub fn word_count(&self) -> usize {
        self.total_word_count
    }

    #[inline]
    pub fn char_count(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn pos_to_utf16_offset(&self, pos: SourcePosition) -> usize {
        if self.is_empty_doc {
            // Preserve the editor's two virtual lines in an empty document.
            return pos.line.index().min(1);
        }
        let char_idx = self.position_to_rope_char(pos.to_position());
        self.rope.char_to_utf16_cu(char_idx)
    }

    pub fn utf16_offset_to_pos(&self, offset: usize) -> SourcePosition {
        if self.is_empty_doc {
            return SourcePosition::new(SourceLine::new(usize::from(offset > 0)), 0);
        }
        let offset = offset.min(self.rope.len_utf16_cu());
        let char_idx = self.rope.utf16_cu_to_char(offset);
        SourcePosition::from_position(self.rope_char_to_position(char_idx))
    }

    pub fn selected_utf16_range(&self) -> (Range<usize>, bool) {
        let head_offset =
            self.pos_to_utf16_offset(SourcePosition::from_position(self.cursor_pos()));
        let anchor_offset =
            self.pos_to_utf16_offset(SourcePosition::from_position(self.selection.anchor));
        if anchor_offset <= head_offset {
            (anchor_offset..head_offset, false)
        } else {
            (head_offset..anchor_offset, true)
        }
    }

    pub fn text_for_utf16_range(&self, range_utf16: Range<usize>) -> (String, Range<usize>) {
        if self.line_count() == 0 {
            return (String::new(), 0..0);
        }

        let start_pos = self.utf16_offset_to_pos(range_utf16.start);
        let end_pos = self.utf16_offset_to_pos(range_utf16.end);
        let actual_start_utf16 = self.pos_to_utf16_offset(start_pos);
        let actual_end_utf16 = self.pos_to_utf16_offset(end_pos);
        let adjusted = actual_start_utf16..actual_end_utf16;

        if start_pos.line == end_pos.line {
            if start_pos.line.index() >= self.line_count() {
                return (String::new(), adjusted);
            }
            let line = self.line(start_pos.line).unwrap_or_default();
            let char_count = end_pos.col.saturating_sub(start_pos.col);
            let text: String = line.chars().skip(start_pos.col).take(char_count).collect();
            (text, adjusted)
        } else {
            let mut result = Vec::new();
            let start_line = start_pos.line.index();
            let end_line = end_pos
                .line
                .index()
                .min(self.line_count().saturating_sub(1));
            for idx in start_line..=end_line {
                let line = self
                    .line(crate::buffer::SourceLine::new(idx))
                    .unwrap_or_default();
                if idx == start_line {
                    result.push(line.chars().skip(start_pos.col).collect::<String>());
                } else if idx == end_pos.line.index() {
                    result.push(line.chars().take(end_pos.col).collect::<String>());
                } else {
                    result.push(line.to_string());
                }
            }
            (result.join("\n"), adjusted)
        }
    }

    pub fn select_utf16_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        fallback_marked: Option<Range<usize>>,
    ) -> Range<usize> {
        let range = range_utf16
            .or(fallback_marked)
            .unwrap_or_else(|| self.selected_utf16_range().0);
        let start_pos = self.utf16_offset_to_pos(range.start);
        let end_pos = self.utf16_offset_to_pos(range.end);
        self.set_selection(Selection {
            anchor: start_pos.to_position(),
            head: end_pos.to_position(),
        });
        range
    }

    pub fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        fallback_marked: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
    ) -> Option<Range<usize>> {
        let range = self.select_utf16_range(range_utf16, fallback_marked);
        self.insert_text(new_text);
        let new_len_u16 = new_text.encode_utf16().count();
        let marked_range = (new_len_u16 > 0).then(|| range.start..(range.start + new_len_u16));

        if let Some(sel) = new_selected_range {
            let sel = sel.start.min(new_len_u16)..sel.end.min(new_len_u16);
            let sel_head = self.utf16_offset_to_pos(range.start + sel.end);
            let sel_anchor = self.utf16_offset_to_pos(range.start + sel.start);
            self.set_selection(Selection {
                anchor: sel_anchor.to_position(),
                head: sel_head.to_position(),
            });
        }

        marked_range
    }

    pub fn saved_baseline_snapshot(&self) -> SavedBaseline {
        SavedBaseline {
            content_hash: self.compute_content_hash(),
            revision: self.revision,
            line_count: self.line_count(),
            char_count: self.char_count(),
            is_empty_doc: self.is_empty(),
        }
    }

    pub fn mark_saved_as(&mut self, baseline: SavedBaseline) {
        if let fingerprint::FingerprintState::Pending { baseline } = &mut self.line_fingerprints {
            *baseline = None;
        }
        self.saved_baseline = baseline;
        self.update_dirty_state();
    }

    pub fn mark_as_saved(&mut self) {
        let baseline = self.saved_baseline_snapshot();
        self.mark_saved_as(baseline);
    }

    #[inline]
    fn update_empty_doc_state(&mut self) {
        self.is_empty_doc = self.has_only_empty_sentinel_lines();
    }

    pub fn update_dirty_state(&mut self) {
        if self.revision == self.saved_baseline.revision {
            self.is_dirty = false;
            return;
        }

        if matches!(
            self.line_fingerprints,
            fingerprint::FingerprintState::Pending { .. }
        ) {
            self.is_dirty = true;
            return;
        }

        if self.line_count() != self.saved_baseline.line_count
            || self.char_count() != self.saved_baseline.char_count
            || self.is_empty_doc != self.saved_baseline.is_empty_doc
        {
            self.is_dirty = true;
            return;
        }

        let current_hash = self.compute_content_hash();
        self.is_dirty = current_hash != self.saved_baseline.content_hash;
    }

    fn compute_content_hash(&self) -> u64 {
        match &self.line_fingerprints {
            fingerprint::FingerprintState::Ready(fingerprints) => fingerprints.content_hash(),
            fingerprint::FingerprintState::Pending { .. } => {
                fingerprint::LineFingerprints::new(&self.rope).content_hash()
            }
        }
    }

    fn apply_content_metrics(
        &mut self,
        start_line: SourceLine,
        replaced_lines: &[String],
        inserted_lines: &[String],
    ) {
        if self.is_empty_doc {
            self.rope = Rope::new();
        } else {
            self.replace_rope_lines(start_line, replaced_lines.len(), inserted_lines);
        }

        self.finish_content_metrics(start_line, replaced_lines, inserted_lines);
    }

    pub(crate) fn replace_all_snapshot(&self) -> operations::ReplaceAllSnapshot {
        let structure = self
            .line_index_cache
            .borrow()
            .as_ref()
            .filter(|cached| cached.revision == self.revision)
            .map(|cached| cached.structure_snapshot());
        let fingerprints = match &self.line_fingerprints {
            fingerprint::FingerprintState::Ready(fp) => Some(fp.clone()),
            fingerprint::FingerprintState::Pending { .. } => None,
        };
        operations::ReplaceAllSnapshot {
            rope: self.rope.clone(),
            is_empty_doc: self.is_empty_doc,
            line_count: self.line_count(),
            revision: self.revision,
            structure,
            fingerprints,
        }
    }

    pub(crate) fn apply_prepared_replace(
        &mut self,
        prepared: operations::PreparedReplaceAll,
    ) -> usize {
        if self.revision != prepared.revision || prepared.count == 0 {
            return 0;
        }
        self.column_goal = None;
        let cursor_before = self.selection;
        let version_before = self.version;
        let pending_trigger_before = self.pending_block_trigger;
        let selection_after = Selection::cursor(Position::default());
        let content_changed =
            prepared.old_lines != prepared.new_lines || prepared.new_empty_doc != self.is_empty_doc;
        if !content_changed && cursor_before == selection_after {
            return prepared.count;
        }

        if content_changed {
            self.version = self.version.wrapping_add(1);
            self.rope = prepared.new_rope;
            self.is_empty_doc = prepared.new_empty_doc;
            if let Some(fp) = prepared.updated_fingerprints {
                if matches!(
                    self.line_fingerprints,
                    fingerprint::FingerprintState::Ready(_)
                ) {
                    self.line_fingerprints = fingerprint::FingerprintState::Ready(fp);
                }
            } else if let fingerprint::FingerprintState::Ready(fingerprints) =
                &mut self.line_fingerprints
            {
                fingerprints.update(&self.rope, prepared.start_line.index(), prepared.old_count);
            }
            self.record_content_delta(
                prepared.start_line,
                prepared.old_count,
                prepared.new_count,
                prepared.removed_words,
                prepared.inserted_words,
            );
            if let Some(structure) = prepared.updated_structure {
                *self.line_index_cache.borrow_mut() = Some(movement::LineIndex::from_structure(
                    self.revision,
                    structure,
                ));
            }
        }

        self.selection = selection_after;
        let step = UndoStep {
            start_line: prepared.start_line,
            old_lines: if content_changed {
                prepared.old_lines
            } else {
                UndoLines::capture(&self.rope, 0, 0, false)
            },
            new_lines: if content_changed {
                prepared.new_lines
            } else {
                UndoLines::capture(&self.rope, 0, 0, false)
            },
            old_empty_doc: prepared.old_empty_doc,
            new_empty_doc: self.is_empty_doc,
            old_document_line_count: prepared.old_document_line_count,
            new_document_line_count: self.line_count(),
            cursor_before,
            cursor_after: self.selection,
            version_before,
            version_after: self.version,
            pending_trigger_before,
            pending_trigger_after: self.pending_block_trigger,
        };
        self.push_undo_step(step, false);
        prepared.count
    }

    pub(in crate::buffer) fn apply_history_content(
        &mut self,
        start_line: SourceLine,
        replaced_lines: &UndoLines,
        inserted_lines: &UndoLines,
        target_empty_doc: bool,
        target_document_line_count: usize,
    ) {
        if target_empty_doc {
            self.rope = Rope::new();
        } else if self.is_empty_doc {
            let start = start_line.index();
            self.rope = Rope::from_str(&"\n".repeat(start));
            self.rope.append(inserted_lines.text.clone());
            let trailing = target_document_line_count - start - inserted_lines.len();
            self.rope
                .insert(self.rope.len_chars(), &"\n".repeat(trailing));
        } else {
            let start = start_line.index().min(self.rope.len_lines());
            let end_line = start + replaced_lines.len();
            let mut start_char = self.rope.line_to_char(start);
            let end_char = if end_line < self.rope.len_lines() {
                self.rope.line_to_char(end_line)
            } else {
                self.rope.len_chars()
            };
            if end_line >= self.rope.len_lines() && inserted_lines.is_empty() && start > 0 {
                start_char -= 1;
            }
            let mut replacement = inserted_lines.text.clone();
            if end_line < self.rope.len_lines() && !inserted_lines.is_empty() {
                replacement.insert(replacement.len_chars(), "\n");
            } else if start == self.rope.len_lines()
                && replaced_lines.is_empty()
                && start > 0
                && !inserted_lines.is_empty()
            {
                replacement.insert(0, "\n");
            }
            let suffix = self.rope.split_off(end_char);
            self.rope.remove(start_char..);
            self.rope.append(replacement);
            self.rope.append(suffix);
        }
        self.is_empty_doc = target_empty_doc;
        self.finish_history_metrics(start_line, replaced_lines, inserted_lines);
    }

    /// Replaces a contiguous range of logical lines without materializing the document.
    pub fn replace_line_range(
        &mut self,
        start_line: SourceLine,
        old_line_count: usize,
        inserted_lines: Vec<String>,
        selection_after: Selection,
    ) {
        self.replace_line_range_inner(
            start_line,
            old_line_count,
            inserted_lines,
            selection_after,
            None,
        );
    }

    /// Replaces a contiguous range of logical lines and explicitly sets `pending_block_trigger`
    /// as part of the same atomic undo step.
    pub(crate) fn replace_line_range_with_trigger(
        &mut self,
        start_line: SourceLine,
        old_line_count: usize,
        inserted_lines: Vec<String>,
        selection_after: Selection,
        next_trigger: Option<SourceLine>,
    ) {
        self.replace_line_range_inner(
            start_line,
            old_line_count,
            inserted_lines,
            selection_after,
            Some(next_trigger),
        );
    }

    fn replace_line_range_inner(
        &mut self,
        start_line: SourceLine,
        old_line_count: usize,
        inserted_lines: Vec<String>,
        selection_after: Selection,
        explicit_next_trigger: Option<Option<SourceLine>>,
    ) {
        self.column_goal = None;
        let cursor_before = self.selection;
        let version_before = self.version;
        let pending_trigger_before = self.pending_block_trigger;
        let old_empty_doc = self.is_empty_doc;
        let old_rope = self.rope.clone();
        let line_count_before = self.line_count();
        let mut start = start_line.index().min(line_count_before);
        let old_count = old_line_count.min(line_count_before.saturating_sub(start));
        debug_assert!(
            inserted_lines
                .iter()
                .all(|line| !line.contains('\n') && !line.contains('\r'))
        );

        let mut old_lines = self.old_rope_lines(start, old_count, old_empty_doc);
        let mut new_lines = inserted_lines;
        let new_empty_doc;

        if old_empty_doc {
            let mut resulting_lines = vec![String::new(), String::new()];
            resulting_lines.splice(start..start + old_count, new_lines);
            if resulting_lines.is_empty()
                || (resulting_lines.len() == 1 && resulting_lines[0].is_empty())
            {
                resulting_lines = vec![String::new(), String::new()];
            }
            new_empty_doc =
                resulting_lines.len() == 2 && resulting_lines.iter().all(String::is_empty);
            old_lines = vec![String::new(), String::new()];
            new_lines = resulting_lines;
            start = 0;
        } else {
            // Zero, one or two empty logical lines normalize to two sentinels.
            // At most two unchanged lines need inspecting.
            new_empty_doc = line_count_before - old_count + new_lines.len() <= 2
                && new_lines.iter().all(String::is_empty)
                && (0..start)
                    .chain(start + old_count..line_count_before)
                    .all(|line| self.line_len(SourceLine::new(line)) == 0);
            if new_empty_doc {
                if start != 0 || old_count != line_count_before {
                    old_lines = self.old_rope_lines(0, line_count_before, false);
                }
                start = 0;
                new_lines = vec![String::new(), String::new()];
            }
        }

        let content_changed = old_lines != new_lines;
        let trigger_would_change =
            explicit_next_trigger.is_some_and(|next| next != pending_trigger_before);
        if !content_changed && cursor_before == selection_after && !trigger_would_change {
            return;
        }
        if !content_changed {
            old_lines.clear();
            new_lines.clear();
        }

        if content_changed {
            self.version = self.version.wrapping_add(1);
            if new_empty_doc {
                self.rope = Rope::new();
            } else if old_empty_doc {
                self.rope = Rope::from_str(&new_lines.join("\n"));
            } else {
                self.replace_rope_lines(SourceLine::new(start), old_count, &new_lines);
            }
            self.is_empty_doc = new_empty_doc;
            self.finish_content_metrics(SourceLine::new(start), &old_lines, &new_lines);
        }
        if let Some(next_trigger) = explicit_next_trigger {
            let clamped = next_trigger.filter(|l| l.index() < self.line_count());
            if self.pending_block_trigger != clamped {
                self.pending_block_trigger = clamped;
                self.structure_epoch = self.structure_epoch.wrapping_add(1);
            }
        }

        self.selection = Selection {
            anchor: self.clamp_position(selection_after.anchor),
            head: self.clamp_position(selection_after.head),
        };

        let is_single_char_insert = old_lines.len() == 1
            && new_lines.len() == 1
            && cursor_before.is_empty()
            && self.selection.is_empty()
            && self.selection.head.line == cursor_before.head.line
            && self.selection.head.col == cursor_before.head.col + 1
            && !new_lines[0].ends_with(' ')
            && !new_lines[0].ends_with('\t')
            && !trigger_would_change;
        let step = UndoStep {
            start_line: SourceLine::new(start),
            old_lines: UndoLines::capture(&old_rope, start, old_lines.len(), old_empty_doc),
            new_lines: UndoLines::capture(&self.rope, start, new_lines.len(), self.is_empty_doc),
            old_empty_doc,
            new_empty_doc: self.is_empty_doc,
            old_document_line_count: line_count_before,
            new_document_line_count: self.line_count(),
            cursor_before,
            cursor_after: self.selection,
            version_before,
            version_after: self.version,
            pending_trigger_before,
            pending_trigger_after: self.pending_block_trigger,
        };
        self.push_undo_step(step, is_single_char_insert);
    }

    fn finish_content_metrics(
        &mut self,
        start_line: SourceLine,
        replaced_lines: &[String],
        inserted_lines: &[String],
    ) {
        let removed_words: usize = replaced_lines
            .iter()
            .map(|line| line.split_whitespace().count())
            .sum();
        let inserted_words: usize = inserted_lines
            .iter()
            .map(|line| line.split_whitespace().count())
            .sum();
        self.finish_content_metrics_counts(
            start_line,
            replaced_lines.len(),
            inserted_lines.len(),
            removed_words,
            inserted_words,
        );
    }

    fn finish_history_metrics(&mut self, start: SourceLine, old: &UndoLines, new: &UndoLines) {
        self.finish_content_metrics_counts(
            start,
            old.len(),
            new.len(),
            old.word_count(),
            new.word_count(),
        );
    }

    fn finish_content_metrics_counts(
        &mut self,
        start_line: SourceLine,
        old_line_count: usize,
        new_line_count: usize,
        removed_words: usize,
        inserted_words: usize,
    ) {
        if let fingerprint::FingerprintState::Ready(fingerprints) = &mut self.line_fingerprints {
            fingerprints.update(&self.rope, start_line.index(), old_line_count);
        }
        self.record_content_delta(
            start_line,
            old_line_count,
            new_line_count,
            removed_words,
            inserted_words,
        );
    }

    fn record_content_delta(
        &mut self,
        start_line: SourceLine,
        old_line_count: usize,
        new_line_count: usize,
        removed_words: usize,
        inserted_words: usize,
    ) {
        self.total_word_count = self.total_word_count - removed_words + inserted_words;
        self.revision = self.revision.wrapping_add(1);
        self.last_edit_delta = Some(EditDelta {
            start_line,
            old_line_count,
            new_line_count,
        });
        if let Some(trigger) = self.pending_block_trigger {
            let start = start_line.index();
            let old_end = start + old_line_count;
            if trigger.index() >= old_end {
                let delta_lines = new_line_count as isize - old_line_count as isize;
                let next_idx = (trigger.index() as isize + delta_lines).max(0) as usize;
                self.pending_block_trigger = Some(SourceLine::new(next_idx));
                self.structure_epoch = self.structure_epoch.wrapping_add(1);
            } else if trigger.index() >= start && (old_line_count != 1 || new_line_count != 1) {
                self.pending_block_trigger = None;
                self.structure_epoch = self.structure_epoch.wrapping_add(1);
            }
        }
        self.update_empty_doc_state();
    }

    fn push_undo_step(&mut self, step: UndoStep, is_single_char_insert: bool) {
        let now = Instant::now();
        let time_ok = self
            .last_edit_time
            .map(|t| now.duration_since(t).as_millis() < 800)
            .unwrap_or(false);

        // A new edit after clearing the document starts a distinct history step.
        // Never merge a composition's first step into history that predates it.
        let opens_composition = self.composition.as_ref().is_some_and(|c| c.steps == 0);
        let coalesced =
            if is_single_char_insert && time_ok && !step.old_empty_doc && !opens_composition {
                if let Some(top) = self.undo_stack.back_mut() {
                    top.try_coalesce_single_char(
                        step.start_line,
                        step.new_lines.clone(),
                        step.cursor_after,
                        step.version_after,
                        step.pending_trigger_after,
                    )
                } else {
                    false
                }
            } else {
                false
            };

        if let Some(composition) = self.composition.as_mut() {
            composition.steps += usize::from(!coalesced);
            composition.min_start = composition.min_start.min(step.start_line.index());
            let suffix = step
                .new_document_line_count
                .saturating_sub(step.start_line.index() + step.new_lines.len());
            composition.min_suffix = composition.min_suffix.min(suffix);
        }

        if !coalesced {
            self.undo_stack.push_back(step);
            while self.undo_stack.len() > MAX_UNDO_STEPS {
                self.undo_stack.pop_front();
            }
        }

        self.last_edit_time = Some(now);
        self.redo_stack.clear();
        self.update_empty_doc_state();
        self.update_dirty_state();
    }

    pub fn record_single_line_edit<F>(&mut self, line_idx: SourceLine, f: F)
    where
        F: FnOnce(&mut String, &mut Selection),
    {
        if line_idx.index() >= self.line_count() {
            return;
        }

        self.column_goal = None;
        let cursor_before = self.selection;
        let version_before = self.version;
        let pending_trigger_before = self.pending_block_trigger;
        let was_empty_doc = self.is_empty_doc;
        let old_rope = self.rope.clone();
        let old_document_line_count = self.line_count();
        let old_line = self.line_text(line_idx).unwrap_or_default();
        let mut new_line = old_line.clone();
        f(&mut new_line, &mut self.selection);

        if was_empty_doc && !new_line.is_empty() {
            self.is_empty_doc = false;
        }

        let new_line_len = new_line.chars().count();
        let clamp_after_edit = |pos: Position| {
            if pos.line == line_idx {
                Position::new(line_idx, pos.col.min(new_line_len))
            } else {
                self.clamp_position(pos)
            }
        };
        let anchor = clamp_after_edit(self.selection.anchor);
        let head = clamp_after_edit(self.selection.head);
        self.selection.anchor = anchor;
        self.selection.head = head;

        if new_line != old_line || self.selection != cursor_before {
            let new_lines = vec![new_line];
            let old_lines = vec![old_line];
            let content_changed = new_lines[0] != old_lines[0];

            let version_after = if content_changed {
                self.version = self.version.wrapping_add(1);
                if was_empty_doc {
                    self.rope = Rope::from_str("\n");
                    self.replace_rope_lines(line_idx, old_lines.len(), &new_lines);
                    self.finish_content_metrics(line_idx, &old_lines, &new_lines);
                } else {
                    self.apply_content_metrics(line_idx, &old_lines, &new_lines);
                }
                self.version
            } else {
                version_before
            };

            let is_single_char_insert = content_changed
                && cursor_before.is_empty()
                && self.selection.is_empty()
                && self.selection.head.line == cursor_before.head.line
                && self.selection.head.col == cursor_before.head.col + 1
                && !new_lines[0].ends_with(' ')
                && !new_lines[0].ends_with('\t');

            let step = UndoStep {
                start_line: line_idx,
                old_lines: UndoLines::capture(
                    &old_rope,
                    line_idx.index(),
                    old_lines.len(),
                    was_empty_doc,
                ),
                new_lines: UndoLines::capture(
                    &self.rope,
                    line_idx.index(),
                    new_lines.len(),
                    self.is_empty_doc,
                ),
                old_empty_doc: was_empty_doc,
                new_empty_doc: self.is_empty_doc,
                old_document_line_count,
                new_document_line_count: self.line_count(),
                cursor_before,
                cursor_after: self.selection,
                version_before,
                version_after,
                pending_trigger_before,
                pending_trigger_after: self.pending_block_trigger,
            };

            self.push_undo_step(step, is_single_char_insert);
        }
    }

    pub fn set_cursor(&mut self, pos: Position) {
        self.column_goal = None;
        self.selection = Selection::cursor(self.clamp_position(pos));
    }

    pub fn set_selection(&mut self, sel: Selection) {
        self.column_goal = None;
        self.selection = Selection {
            anchor: self.clamp_position(sel.anchor),
            head: self.clamp_position(sel.head),
        };
    }

    pub(crate) fn set_selection_direct(&mut self, sel: Selection) {
        self.column_goal = None;
        self.selection = sel;
    }

    pub(crate) fn column_goal(&self) -> Option<usize> {
        self.column_goal
    }

    pub(crate) fn set_column_goal(&mut self, goal: Option<usize>) {
        self.column_goal = goal;
    }

    pub fn update_cursor(&mut self, select: bool, new_pos: Position) {
        if select {
            self.selection.head = new_pos;
        } else {
            self.selection = Selection::cursor(new_pos);
        }
    }

    pub fn text_in_range(&self, (start, end): (Position, Position)) -> String {
        if self.is_empty_doc {
            return String::new();
        }
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let start = self.clamp_position(start);
        let end = self.clamp_position(end);
        let start_char = self.rope.line_to_char(start.line.index()) + start.col;
        let end_char = self.rope.line_to_char(end.line.index()) + end.col;
        self.rope.slice(start_char..end_char).to_string()
    }

    pub fn selected_text(&self) -> Option<String> {
        if self.selection.is_empty() {
            None
        } else {
            Some(self.text_in_range(self.selection.range()))
        }
    }

    /// Starts grouping edits as one IME composition (marked/pre-edit text).
    pub fn begin_composition(&mut self) {
        if self.composition.is_some() {
            return;
        }
        // The first pre-edit character must not coalesce into earlier typing.
        self.last_edit_time = None;
        self.composition = Some(CompositionCheckpoint {
            rope: self.rope.clone(),
            selection: self.selection,
            version: self.version,
            empty_doc: self.is_empty_doc,
            line_count: self.line_count(),
            pending_trigger_before: self.pending_block_trigger,
            steps: 0,
            min_start: usize::MAX,
            min_suffix: usize::MAX,
        });
    }

    /// Squashes every history step since `begin_composition` into a single step
    /// from the pre-composition state to the current state, so undo never
    /// restores intermediate pre-edit text. A cancelled composition leaves no step.
    pub fn end_composition(&mut self) {
        let Some(checkpoint) = self.composition.take() else {
            return;
        };
        let squashed = checkpoint.steps.min(self.undo_stack.len());
        if squashed == 0 {
            return;
        }
        self.undo_stack.truncate(self.undo_stack.len() - squashed);

        let old_doc_lines = checkpoint.line_count;
        let new_doc_lines = self.line_count();
        let (start, old_count, new_count) = if checkpoint.empty_doc || self.is_empty_doc {
            (0, old_doc_lines, new_doc_lines)
        } else {
            let start = checkpoint.min_start.min(old_doc_lines).min(new_doc_lines);
            let suffix = checkpoint
                .min_suffix
                .min(old_doc_lines - start)
                .min(new_doc_lines - start);
            (
                start,
                old_doc_lines - start - suffix,
                new_doc_lines - start - suffix,
            )
        };
        let old_lines =
            UndoLines::capture(&checkpoint.rope, start, old_count, checkpoint.empty_doc);
        let new_lines = UndoLines::capture(&self.rope, start, new_count, self.is_empty_doc);

        if old_lines != new_lines || checkpoint.empty_doc != self.is_empty_doc {
            self.undo_stack.push_back(UndoStep {
                start_line: SourceLine::new(start),
                old_lines,
                new_lines,
                old_empty_doc: checkpoint.empty_doc,
                new_empty_doc: self.is_empty_doc,
                old_document_line_count: old_doc_lines,
                new_document_line_count: new_doc_lines,
                cursor_before: checkpoint.selection,
                cursor_after: self.selection,
                version_before: checkpoint.version,
                version_after: self.version,
                pending_trigger_before: checkpoint.pending_trigger_before,
                pending_trigger_after: self.pending_block_trigger,
            });
            while self.undo_stack.len() > MAX_UNDO_STEPS {
                self.undo_stack.pop_front();
            }
        }
        self.update_empty_doc_state();
        self.update_dirty_state();
    }

    pub fn undo(&mut self) {
        self.end_composition();
        self.column_goal = None;
        self.last_edit_time = None;
        if let Some(step) = self.undo_stack.pop_back() {
            self.selection = step.cursor_before;
            self.version = step.version_before;
            if !step.new_lines.is_empty() || !step.old_lines.is_empty() {
                self.apply_history_content(
                    step.start_line,
                    &step.new_lines,
                    &step.old_lines,
                    step.old_empty_doc,
                    step.old_document_line_count,
                );
            }
            if self.pending_block_trigger != step.pending_trigger_before {
                self.pending_block_trigger = step.pending_trigger_before;
                self.structure_epoch = self.structure_epoch.wrapping_add(1);
            }

            self.redo_stack.push_back(step);
            self.update_empty_doc_state();
            self.update_dirty_state();
        }
    }

    pub fn redo(&mut self) {
        self.end_composition();
        self.column_goal = None;
        self.last_edit_time = None;
        if let Some(step) = self.redo_stack.pop_back() {
            self.selection = step.cursor_after;
            self.version = step.version_after;
            if !step.old_lines.is_empty() || !step.new_lines.is_empty() {
                self.apply_history_content(
                    step.start_line,
                    &step.old_lines,
                    &step.new_lines,
                    step.new_empty_doc,
                    step.new_document_line_count,
                );
            }
            if self.pending_block_trigger != step.pending_trigger_after {
                self.pending_block_trigger = step.pending_trigger_after;
                self.structure_epoch = self.structure_epoch.wrapping_add(1);
            }

            self.undo_stack.push_back(step);
            self.update_empty_doc_state();
            self.update_dirty_state();
        }
    }
}
