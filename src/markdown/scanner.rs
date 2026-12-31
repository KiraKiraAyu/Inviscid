use super::indent::leading_indent_len;
use super::inline::{InlineSpan, parse_inline_spans_with_render, unescape_ascii_punctuation_chars};
use super::prefix::{
    BlockPrefix, fence_info, is_closing_fence_for, is_thematic_break, parse_block_prefix,
    parse_fence_line,
};
use super::table::{
    is_table_delimiter_row, parse_table_alignments, parse_table_row_cells_with_render,
};
use super::types::{BlockKind, ParsedLine, QuoteContext, TableAlignment, TableCell};
use crate::buffer::{LineSource, SourceLine};

mod window;

const MAX_UI_MATH_BLOCK_LINES: usize = 64;
const MAX_UI_MATH_BLOCK_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum ScanResourcePolicy {
    /// Compute Mermaid diagrams and all LaTeX expressions eagerly.
    #[default]
    Full,
    /// UI fast path: read Mermaid from cache only, and render only lightweight math synchronously.
    UiDeferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct ScanOptions {
    pub policy: ScanResourcePolicy,
    pub is_dark_theme: bool,
}

impl ScanOptions {
    #[inline]
    pub const fn full(is_dark_theme: bool) -> Self {
        Self {
            policy: ScanResourcePolicy::Full,
            is_dark_theme,
        }
    }

    #[inline]
    pub const fn ui_deferred(is_dark_theme: bool) -> Self {
        Self {
            policy: ScanResourcePolicy::UiDeferred,
            is_dark_theme,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ScanRangeOptions<'a> {
    initial_in_code_fence: bool,
    initial_in_math_block: bool,
    allow_unclosed_blocks: bool,
    active_delimiters: Option<&'a [(bool, bool)]>,
    options: ScanOptions,
}

fn find_next_fence_from(
    lines: &[String],
    quote_prefixes: &[Option<usize>],
    active_delimiters: Option<&[(bool, bool)]>,
    from_idx: usize,
    opener_is_raw: bool,
    open_ticks: usize,
) -> Option<usize> {
    lines
        .get(from_idx..)?
        .iter()
        .enumerate()
        .find_map(|(offset, l)| {
            let idx = from_idx + offset;
            let matches_quote =
                !opener_is_raw || quote_prefixes.get(idx).copied().flatten().is_none();
            let allowed = active_delimiters.is_none_or(|delims| delims[idx].0);
            (matches_quote && allowed && is_closing_fence_for(l, open_ticks)).then_some(idx)
        })
}

fn is_math_delimiter(line: &str) -> bool {
    super::structure::classify(line).is_math_delim
}

/// Returns the lowercase diagram language when `line` opens a `mermaid` fence or a fence
/// handled by an active plugin block renderer.
pub(crate) fn diagram_fence_language(line: &str) -> Option<String> {
    let lang = fence_info(line)?
        .split_whitespace()
        .next()?
        .to_ascii_lowercase();
    if lang == "mermaid" {
        return Some(lang);
    }
    crate::plugins::block_render::has_block_renderer(&lang).then_some(lang)
}

pub(crate) fn is_diagram_fence(line: &str) -> bool {
    diagram_fence_language(line).is_some()
}

/// Immutable source projection; normalized text is borrowed or produced one row at a time.
#[derive(Clone, Debug)]
pub struct QuoteProjection {
    source: crate::buffer::SourceSnapshot,
    index: crate::buffer::StructureIndex,
}

impl Default for QuoteProjection {
    fn default() -> Self {
        Self::from_lines(&[])
    }
}

impl QuoteProjection {
    pub(crate) fn context_range(
        &self,
        mut range: std::ops::Range<usize>,
    ) -> std::ops::Range<usize> {
        if range.is_empty() {
            return range;
        }
        if let Some(blank) = self.index.blank_range(range.start) {
            range.start = blank.start;
        }
        if let Some(blank) = self.index.blank_range(range.end - 1) {
            range.end = blank.end;
        }
        while range.start > 0
            && self.normalized_line(range.start).contains('|')
            && self.normalized_line(range.start - 1).contains('|')
        {
            range.start -= 1;
        }
        while range.end < self.len()
            && self.normalized_line(range.end - 1).contains('|')
            && self.normalized_line(range.end).contains('|')
        {
            range.end += 1;
        }
        range.start.saturating_sub(1)..(range.end + 1).min(self.len())
    }

    pub(crate) fn block_pair(&self, row: usize) -> Option<(SourceLine, SourceLine)> {
        let line = SourceLine::new(row);
        self.index
            .fence_range(line)
            .or_else(|| self.index.math_range(line))
            .map(|(start, end)| {
                (
                    start,
                    end.unwrap_or_else(|| SourceLine::new(self.len().saturating_sub(1))),
                )
            })
    }

    pub(crate) fn quote_ranges(
        &self,
        requested: std::ops::Range<usize>,
    ) -> Vec<std::ops::Range<usize>> {
        let mut ranges = Vec::new();
        let mut row = requested.start;
        while row < requested.end {
            if self.quote_prefix(row).is_none() {
                row += 1;
                continue;
            }
            let mut start = row;
            while start > 0 && self.quote_prefix(start - 1).is_some() {
                start -= 1;
            }
            row += 1;
            while row < self.len() && self.quote_prefix(row).is_some() {
                row += 1;
            }
            ranges.push(start..row);
        }
        ranges
    }
    pub fn separator(&self, row: usize) -> bool {
        local_separator(&self.source, &self.index, row)
    }
    pub fn from_lines(lines: &[String]) -> Self {
        Self::from_source(lines)
    }

    pub fn from_source(source: &(impl LineSource + ?Sized)) -> Self {
        let snapshot = source.source_snapshot();
        Self {
            index: snapshot.structure_index(),
            source: snapshot,
        }
    }

    pub fn len(&self) -> usize {
        self.source.line_count()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn quote_prefix(&self, row: usize) -> Option<usize> {
        let prefix = self.index.quote_prefix(SourceLine::new(row));
        (prefix > 0).then_some(prefix)
    }

    pub fn normalized_line(&self, row: usize) -> std::borrow::Cow<'_, str> {
        let line = self.source.source_line(SourceLine::new(row));
        let prefix = self.quote_prefix(row).unwrap_or(0);
        match line {
            std::borrow::Cow::Borrowed(text) => std::borrow::Cow::Borrowed(&text[prefix..]),
            std::borrow::Cow::Owned(text) if prefix == 0 => std::borrow::Cow::Owned(text),
            std::borrow::Cow::Owned(text) => std::borrow::Cow::Owned(text[prefix..].to_owned()),
        }
    }

    #[cfg(test)]
    pub fn normalized_lines(&self) -> Vec<String> {
        (0..self.len())
            .map(|row| self.normalized_line(row).into_owned())
            .collect()
    }
    #[cfg(test)]
    pub fn quote_prefixes(&self) -> Vec<Option<usize>> {
        (0..self.len()).map(|row| self.quote_prefix(row)).collect()
    }
}

pub(crate) fn math_block_range_with_projection(
    projection: &QuoteProjection,
    target_line: SourceLine,
) -> Option<(SourceLine, SourceLine)> {
    let (start, Some(end)) = projection.index.math_range(target_line)? else {
        return None;
    };
    Some((start, end))
}

#[cfg(test)]
fn math_block_range_normalized(
    lines: &[String],
    target_line: SourceLine,
) -> Option<(SourceLine, SourceLine)> {
    let target_idx = target_line.index();
    let mut code_open_ticks: Option<usize> = None;
    let mut open_idx = None;

    for (idx, line) in lines.iter().enumerate() {
        if open_idx.is_none()
            && code_open_ticks.is_none()
            && let Some((ticks, _)) = parse_fence_line(line)
        {
            code_open_ticks = Some(ticks);
        } else if open_idx.is_none()
            && let Some(open_ticks) = code_open_ticks
            && is_closing_fence_for(line, open_ticks)
        {
            code_open_ticks = None;
        } else if code_open_ticks.is_none() && is_math_delimiter(line) {
            if let Some(start) = open_idx.take() {
                if start <= target_idx && target_idx <= idx {
                    return Some((SourceLine::new(start), SourceLine::new(idx)));
                }
                if idx >= target_idx {
                    return None;
                }
            } else {
                if idx > target_idx {
                    return None;
                }
                open_idx = Some(idx);
            }
        }

        if idx >= target_idx && open_idx.is_none() {
            return None;
        }
    }

    None
}

pub(crate) fn mermaid_block_range_with_projection(
    projection: &QuoteProjection,
    target_line: SourceLine,
) -> Option<(SourceLine, SourceLine)> {
    let (start, Some(end)) = projection.index.fence_range(target_line)? else {
        return None;
    };
    is_diagram_fence(&projection.normalized_line(start.index())).then_some((start, end))
}

#[cfg(test)]
fn math_block_state_before(projection: &QuoteProjection, end_idx: usize) -> bool {
    projection
        .index
        .math_range(SourceLine::new(end_idx))
        .is_some_and(|(start, _)| start.index() < end_idx)
}

fn highlight_fenced_slice(
    lines: &[String],
    open_fence_idx: Option<usize>,
    close_fence_idx: usize,
) -> (usize, Vec<Vec<InlineSpan>>) {
    let content_start = open_fence_idx.map(|i| i + 1).unwrap_or(0);
    let lang = open_fence_idx
        .and_then(|i| fence_info(&lines[i]))
        .unwrap_or("");
    let spans = if content_start < close_fence_idx {
        crate::syntax::highlight_code_block(lang, &lines[content_start..close_fence_idx])
    } else {
        Vec::new()
    };
    (content_start, spans)
}

#[cfg(test)]
thread_local! {
    pub(crate) static FULL_FENCE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn shift_spans(spans: &mut [InlineSpan], offset: usize) {
    for span in spans {
        span.shift(offset);
    }
}

fn parse_standalone_image(trimmed: &str) -> Option<(String, String)> {
    if !trimmed.starts_with("![") || !trimmed.ends_with(')') {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let (close_bracket, close_paren) = super::inline::parse_image_at(&chars, 0)?;
    if close_paren + 1 != chars.len() {
        return None;
    }
    Some((
        unescape_ascii_punctuation_chars(&chars[2..close_bracket]),
        unescape_ascii_punctuation_chars(&chars[(close_bracket + 2)..close_paren]),
    ))
}

fn char_byte_offsets(s: &str) -> Vec<usize> {
    s.char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(s.len()))
        .collect()
}

fn reassemble_table_row_spans(raw_line: &str, cells: &[TableCell]) -> Vec<InlineSpan> {
    let offsets = char_byte_offsets(raw_line);
    let total_chars = offsets.len().saturating_sub(1);
    let mut spans = Vec::with_capacity(cells.len() * 2 + 2);
    let mut cursor = 0usize;

    for cell in cells {
        let cell_start = cell.col_range.0.min(total_chars);
        let cell_end = cell.col_range.1.min(total_chars);
        if cell_start > cursor {
            spans.push(InlineSpan::plain(
                raw_line[offsets[cursor]..offsets[cell_start]].to_string(),
                (cursor, cell_start),
            ));
        }
        if !cell.spans.is_empty() {
            spans.extend(cell.spans.iter().cloned());
        } else if cell_end > cell_start {
            spans.push(InlineSpan::plain(
                raw_line[offsets[cell_start]..offsets[cell_end]].to_string(),
                (cell_start, cell_end),
            ));
        }
        cursor = cursor.max(cell_end);
    }

    if cursor < total_chars {
        spans.push(InlineSpan::plain(
            raw_line[offsets[cursor]..offsets[total_chars]].to_string(),
            (cursor, total_chars),
        ));
    }

    spans
}

pub struct MarkdownScanner;

#[cfg(test)]
mod window_tests {
    use super::*;
    use crate::buffer::TextBuffer;

    #[test]
    fn separator_queries_do_not_walk_long_blank_runs() {
        struct Counted {
            rows: Vec<String>,
            reads: std::cell::Cell<usize>,
        }
        impl LineSource for Counted {
            fn line_count(&self) -> usize {
                self.rows.len()
            }
            fn source_line(&self, line: SourceLine) -> std::borrow::Cow<'_, str> {
                self.reads.set(self.reads.get() + 1);
                std::borrow::Cow::Borrowed(&self.rows[line.index()])
            }
        }
        let mut rows = vec![String::new(); 100_000];
        rows[0] = "paragraph".into();
        let index = crate::buffer::StructureIndex::new(&rows);
        let source = Counted {
            rows,
            reads: std::cell::Cell::new(0),
        };
        assert!(local_separator(&source, &index, 99_999));
        assert!(
            source.reads.get() <= 2,
            "{} source reads",
            source.reads.get()
        );
    }

    #[test]
    fn local_separators_match_full_scan_after_fixed_seed_edits() {
        let mut seed = 0x9134_7182_u64;
        let tokens = [
            "",
            " ",
            "text",
            "> ",
            "> text",
            "```",
            "> ```",
            "$$",
            "# heading",
        ];
        let mut lines = vec![String::new(); 80];
        for _ in 0..200 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let row = (seed >> 32) as usize % lines.len();
            lines[row] = tokens[seed as usize % tokens.len()].to_owned();
            let projection = QuoteProjection::from_lines(&lines);
            let expected = compute_syntactic_separators(&lines);
            for (row, expected) in expected.into_iter().enumerate() {
                assert_eq!(projection.separator(row), expected, "{lines:?}, {row}");
            }
        }
    }

    #[test]
    fn source_projection_reads_rows_without_storing_normalized_strings() {
        let mut buffer = TextBuffer::from_str("before\n```\n> literal\n```\n> quoted", None);
        let projection = QuoteProjection::from_source(&buffer);
        assert_eq!(projection.normalized_line(2), "> literal");
        assert_eq!(projection.normalized_line(4), "quoted");
        assert_eq!(projection.quote_prefix(2), None);
        assert_eq!(projection.quote_prefix(4), Some(2));
        buffer.record_single_line_edit(SourceLine::new(3), |line, _| line.clear());
        let edited = QuoteProjection::from_source(&buffer);
        assert_eq!(edited.normalized_line(2), "literal");
        assert_eq!(edited.quote_prefix(2), Some(2));
        assert_eq!(projection.normalized_line(2), "> literal");
        assert_eq!(edited.normalized_line(4), "quoted");
        assert_eq!(edited.quote_prefix(4), Some(2));
        for row in 0..edited.len() {
            let line = SourceLine::new(row);
            assert_eq!(
                math_block_range_with_projection(&edited, line),
                math_block_range_normalized(&edited.normalized_lines(), line)
            );
        }
    }

    #[test]
    fn indexed_windows_match_whole_document_at_every_block_boundary() {
        for text in [
            "before\nplain\nafter\n",
            "before\n```rust\nlet a = 1;\n> literal\n```\nafter",
            "before\n> ```rust\n> let a = 1;\n> ```\n> tail\nafter",
            "before\n$$\nx + y\n$$\nafter",
            "before\n> $$\n> x + y\n> $$\nafter",
            "before\n| a | b |\n| --- | --- |\n| c | d |\n| e | f |\nafter",
            "before\n> | a | b |\n> | --- | --- |\n> | c | d |\nafter",
            "before\n```mermaid\ngraph TD\nA --> B\n```\nafter",
            "before\n> outer\n> > inner\n> \n> tail\nafter",
            "before\n```\n> unmatched\n$$\nx\n$$",
            "before\n$$\n```\nx\n$$\n```\n$$\nafter",
        ] {
            let buffer = TextBuffer::from_str(text, None);
            let whole = MarkdownScanner::scan_document(&buffer.lines());
            for start in 0..buffer.line_count() {
                for width in [1, 2, 4] {
                    let requested = start..(start + width).min(buffer.line_count());
                    let (range, parsed) = MarkdownScanner::scan_window(&buffer, requested.clone());
                    assert!(range.start <= requested.start && range.end >= requested.end);
                    assert_eq!(
                        parsed,
                        whole[range.clone()],
                        "{text:?}, {requested:?} => {range:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn ordinary_paragraph_window_does_not_expand_to_document_edges() {
        let buffer = TextBuffer::from_str(&"paragraph\n".repeat(20_000), None);
        let (range, parsed) = MarkdownScanner::scan_window(&buffer, 10_000..10_064);
        assert_eq!(range, 10_000..10_064);
        assert_eq!(parsed.len(), 64);
    }

    #[test]
    fn large_blockquote_window_does_not_expand_across_whole_quote() {
        let mut lines = vec!["> line".to_string(); 10_000];
        lines[0] = "> first".to_string();
        lines[9_999] = "> last".to_string();
        let buffer = TextBuffer::from_str(&lines.join("\n"), None);
        let (range, parsed) = MarkdownScanner::scan_window(&buffer, 5_000..5_064);
        assert_eq!(range, 5_000..5_064);
        assert_eq!(parsed.len(), 64);
        assert!(parsed.iter().all(|row| {
            row.quote
                .is_some_and(|q| !q.is_start && !q.is_end && q.depth == 1)
        }));
    }

    #[test]
    fn indexed_windows_match_fixed_seed_mixed_documents() {
        let mut seed = 0x7193_4a62_u64;
        let tokens = [
            "text",
            "",
            "```",
            "```rust",
            "$$",
            "x",
            "> text",
            ">",
            "> >",
            "> ```",
            "> $$",
            "| a | b |",
            "| --- | --- |",
            "# title",
            "- item",
            "---",
        ];
        for _ in 0..40 {
            let lines: Vec<String> = (0..30)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    tokens[(seed >> 32) as usize % tokens.len()].to_owned()
                })
                .collect();
            let buffer = TextBuffer::from_str(&lines.join("\n"), None);
            let whole = MarkdownScanner::scan_document(&lines);
            for row in 0..lines.len() {
                let (range, parsed) = MarkdownScanner::scan_window(&buffer, row..row + 1);
                for (offset, actual) in parsed.iter().enumerate() {
                    assert!(
                        actual == &whole[range.start + offset],
                        "source {lines:?}, request {row}, window {range:?}, mismatch {}: {:?} vs {:?}",
                        range.start + offset,
                        actual,
                        whole[range.start + offset]
                    );
                }
            }
        }
    }
}

impl MarkdownScanner {
    /// Synchronously scans an entire [`LineSource`] (`0..len`) through the production
    /// `StructureIndex` + `window::scan` pipeline.
    ///
    /// **Usage restriction**: Because this materializes and parses every line up front
    /// in a single pass, it must ONLY be used for whole-document export (HTML/PDF) and
    /// short, bounded read-only UI content (such as changelogs or notices).
    /// Interactive editor and large-document hot paths MUST use [`Self::scan_window`] or
    /// [`Self::scan_snapshot_window_with_options`] instead.
    pub(crate) fn scan_source(source: &(impl LineSource + ?Sized)) -> Vec<ParsedLine> {
        let snapshot = source.source_snapshot();
        let index = snapshot.structure_index();
        let len = snapshot.line_count();
        window::scan(&snapshot, &index, 0..len, ScanOptions::default()).1
    }

    pub fn scan_window(
        buffer: &crate::buffer::TextBuffer,
        range: std::ops::Range<usize>,
    ) -> (std::ops::Range<usize>, Vec<ParsedLine>) {
        let index = buffer.line_index().structure_snapshot();
        let (range, rows, _) = window::scan(buffer, &index, range, ScanOptions::default());
        (range, rows)
    }

    pub(crate) fn scan_snapshot_window_with_options(
        source: &crate::buffer::SourceSnapshot,
        index: &crate::buffer::StructureIndex,
        range: std::ops::Range<usize>,
        options: ScanOptions,
    ) -> (std::ops::Range<usize>, Vec<ParsedLine>, bool) {
        window::scan(source, index, range, options)
    }

    /// Test-only legacy unindexed full-document scanner retained solely as a reference
    /// oracle for windowed equivalence tests (`scan_window` vs full-document output).
    /// Feature tests and production code should use [`Self::scan_source`] or [`Self::scan_window`].
    #[cfg(test)]
    pub fn scan_document(lines: &[String]) -> Vec<ParsedLine> {
        let projection = QuoteProjection::from_lines(lines);
        Self::scan_document_with_projection(lines, &projection)
    }

    #[cfg(test)]
    pub(crate) fn scan_document_with_projection(
        lines: &(impl LineSource + ?Sized),
        projection: &QuoteProjection,
    ) -> Vec<ParsedLine> {
        Self::scan_range_with_projection_with_state(
            lines,
            projection,
            0..lines.line_count(),
            false,
            false,
        )
    }

    /// Test-only legacy partial-range scanner kept solely for verifying mid-block
    /// range scanning invariants in `markdown::tests`.
    #[cfg(test)]
    pub fn scan_range(
        lines: &[String],
        range: std::ops::Range<usize>,
        initial_in_code_fence: bool,
    ) -> Vec<ParsedLine> {
        let projection = QuoteProjection::from_lines(lines);
        let initial_in_math_block = if initial_in_code_fence {
            false
        } else {
            math_block_state_before(&projection, range.start)
        };
        Self::scan_range_with_projection_with_state(
            lines,
            &projection,
            range,
            initial_in_code_fence,
            initial_in_math_block,
        )
    }

    #[cfg(test)]
    pub(crate) fn scan_range_with_projection_with_state(
        lines: &(impl LineSource + ?Sized),
        projection: &QuoteProjection,
        range: std::ops::Range<usize>,
        initial_in_code_fence: bool,
        initial_in_math_block: bool,
    ) -> Vec<ParsedLine> {
        let normalized: Vec<String> = (0..projection.len())
            .map(|row| projection.normalized_line(row).into_owned())
            .collect();
        let prefixes: Vec<Option<usize>> = (0..projection.len())
            .map(|row| projection.quote_prefix(row))
            .collect();
        Self::scan_normalized_range_with_state_and_deferred(
            lines,
            &normalized,
            &prefixes,
            range,
            ScanRangeOptions {
                initial_in_code_fence,
                initial_in_math_block,
                allow_unclosed_blocks: false,
                active_delimiters: None,
                options: ScanOptions::default(),
            },
        )
        .0
    }

    fn scan_normalized_range_with_state_and_deferred(
        source_lines: &(impl LineSource + ?Sized),
        lines: &[String],
        quote_prefixes: &[Option<usize>],
        range: std::ops::Range<usize>,
        scan_options: ScanRangeOptions,
    ) -> (Vec<ParsedLine>, bool) {
        let allow_inline_math = true;
        let ScanRangeOptions {
            initial_in_code_fence,
            initial_in_math_block,
            allow_unclosed_blocks,
            active_delimiters,
            options,
        } = scan_options;
        let mut has_deferred = false;
        let render_diagram = |lang: &str,
                              slice: &[String],
                              deferred: &mut bool|
         -> Option<crate::mermaid::MermaidSvg> {
            if lang == "mermaid" {
                match options.policy {
                    ScanResourcePolicy::Full => crate::mermaid::prepare_mermaid_lines_for_theme(
                        slice,
                        options.is_dark_theme,
                    ),
                    ScanResourcePolicy::UiDeferred => {
                        if !crate::mermaid::is_mermaid_cached_for_theme(
                            slice,
                            options.is_dark_theme,
                        ) {
                            *deferred = true;
                        }
                        crate::mermaid::get_cached_mermaid_lines_for_theme(
                            slice,
                            options.is_dark_theme,
                        )
                    }
                }
            } else {
                match options.policy {
                    ScanResourcePolicy::Full => crate::plugins::block_render::render_block_sync(
                        lang,
                        slice,
                        options.is_dark_theme,
                    ),
                    ScanResourcePolicy::UiDeferred => {
                        if !crate::plugins::block_render::is_block_cached(
                            lang,
                            slice,
                            options.is_dark_theme,
                        ) {
                            crate::plugins::block_render::schedule_block_render(
                                lang,
                                slice,
                                options.is_dark_theme,
                            );
                        }
                        crate::plugins::block_render::get_cached_block(
                            lang,
                            slice,
                            options.is_dark_theme,
                        )
                    }
                }
            }
        };
        let mut result = Vec::with_capacity(range.len());
        let mut in_code_fence = initial_in_code_fence;
        let mut in_math_block = initial_in_math_block;
        let mut current_table_alignments: Option<Vec<TableAlignment>> = None;
        let mut code_opener_is_raw = false;
        let mut code_open_ticks: usize = 3;
        let (mut current_code_block_highlights, mut current_mermaid_preview) =
            if initial_in_code_fence && range.start < lines.len() {
                let mut active_open: Option<(usize, bool, usize)> = None;
                for (i, line) in lines[..range.start].iter().enumerate() {
                    if active_delimiters.is_some_and(|d| !d[i].0) {
                        continue;
                    }
                    let Some((ticks, info)) = parse_fence_line(line) else {
                        continue;
                    };
                    let line_is_raw = quote_prefixes.get(i).copied().flatten().is_none();
                    match active_open {
                        None => {
                            active_open = Some((i, line_is_raw, ticks));
                        }
                        Some((_, open_raw, open_ticks)) => {
                            if info.is_empty() && ticks >= open_ticks && (!open_raw || line_is_raw)
                            {
                                active_open = None;
                            }
                        }
                    }
                }
                let open_fence_idx = active_open.map(|(i, _, _)| i);
                code_opener_is_raw = active_open.is_none_or(|(_, is_raw, _)| is_raw);
                code_open_ticks = active_open.map_or(3, |(_, _, ticks)| ticks);
                let close_fence = find_next_fence_from(
                    lines,
                    quote_prefixes,
                    active_delimiters,
                    range.start,
                    code_opener_is_raw,
                    code_open_ticks,
                );
                let close_fence_idx = close_fence.unwrap_or(lines.len());
                let preview = open_fence_idx
                    .and_then(|open_idx| {
                        diagram_fence_language(&lines[open_idx]).map(|lang| (open_idx, lang))
                    })
                    .filter(|_| close_fence.is_some())
                    .and_then(|(open_idx, lang)| {
                        render_diagram(
                            &lang,
                            &lines[open_idx + 1..close_fence_idx],
                            &mut has_deferred,
                        )
                    });
                (
                    Some(highlight_fenced_slice(
                        lines,
                        open_fence_idx,
                        close_fence_idx,
                    )),
                    preview,
                )
            } else {
                (None, None)
            };

        for idx in range.clone() {
            let raw_line = &lines[idx];
            let trimmed = raw_line.trim_start();
            let leading_spaces = raw_line.len() - trimmed.len();

            if in_math_block {
                current_table_alignments = None;
                let allowed_math = active_delimiters.is_none_or(|d| d[idx].1);
                let is_close = allowed_math && is_math_delimiter(raw_line);
                let char_count = raw_line.chars().count();
                let (kind, spans) = if is_close {
                    in_math_block = false;
                    (
                        BlockKind::MathBlock { is_start: false },
                        vec![InlineSpan::hidden_marker(
                            raw_line.clone(),
                            (0, char_count),
                            (0, char_count),
                        )],
                    )
                } else {
                    (
                        BlockKind::MathBlockContent,
                        vec![InlineSpan::plain(raw_line.clone(), (0, char_count))],
                    )
                };
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind,
                    spans,
                    quote: None,
                });
                continue;
            }

            // Code fence blocks (```)
            let allowed_fence = active_delimiters.is_none_or(|d| d[idx].0);
            if allowed_fence && let Some((ticks, stripped)) = parse_fence_line(raw_line) {
                if !in_code_fence {
                    let opener_is_raw = quote_prefixes.get(idx).copied().flatten().is_none();
                    let close_fence = find_next_fence_from(
                        lines,
                        quote_prefixes,
                        active_delimiters,
                        idx + 1,
                        opener_is_raw,
                        ticks,
                    );
                    if close_fence.is_some() || allow_unclosed_blocks {
                        let close_idx = close_fence.unwrap_or(lines.len());
                        in_code_fence = true;
                        code_opener_is_raw = opener_is_raw;
                        code_open_ticks = ticks;
                        let lang_str = stripped.to_string();
                        let mermaid_preview = close_fence
                            .and_then(|_| diagram_fence_language(raw_line))
                            .and_then(|lang| {
                                render_diagram(&lang, &lines[idx + 1..close_idx], &mut has_deferred)
                            });
                        let is_mermaid = mermaid_preview.is_some();
                        current_mermaid_preview = mermaid_preview.clone();
                        current_code_block_highlights =
                            Some(highlight_fenced_slice(lines, Some(idx), close_idx));

                        let mut spans = Vec::new();
                        // Opening backticks (and any leading indentation) are hidden in Live Preview mode
                        let leading_chars = raw_line[..leading_spaces].chars().count();
                        let fence_end_col = leading_chars + ticks;
                        let raw_chars = raw_line.chars().count();
                        spans.push(InlineSpan::hidden_marker(
                            raw_line[..leading_spaces + ticks].to_string(),
                            (0, fence_end_col),
                            (0, fence_end_col),
                        ));
                        if !lang_str.is_empty() {
                            let actual_lang_byte = leading_spaces + ticks;
                            spans.push(InlineSpan::plain(
                                raw_line[actual_lang_byte..].to_string(),
                                (fence_end_col, raw_chars),
                            ));
                        }
                        if let Some(rendered) = mermaid_preview {
                            spans.push(InlineSpan::mermaid_diagram(rendered));
                        }
                        result.push(ParsedLine {
                            raw_text: raw_line.clone(),
                            kind: if is_mermaid {
                                BlockKind::MermaidBlock {
                                    is_fence_start: true,
                                }
                            } else {
                                BlockKind::CodeBlock {
                                    is_fence_start: true,
                                }
                            },
                            spans,
                            quote: None,
                        });
                        continue;
                    }
                } else if stripped.is_empty()
                    && ticks >= code_open_ticks
                    && (!code_opener_is_raw || quote_prefixes.get(idx).copied().flatten().is_none())
                {
                    in_code_fence = false;
                    code_open_ticks = 3;
                    current_code_block_highlights = None;
                    let is_mermaid = current_mermaid_preview.take().is_some();
                    let char_count = raw_line.chars().count();
                    result.push(ParsedLine {
                        raw_text: raw_line.clone(),
                        kind: if is_mermaid {
                            BlockKind::MermaidBlock {
                                is_fence_start: false,
                            }
                        } else {
                            BlockKind::CodeBlock {
                                is_fence_start: false,
                            }
                        },
                        spans: vec![InlineSpan::hidden_marker(
                            raw_line.clone(),
                            (0, char_count),
                            (0, char_count),
                        )],
                        quote: None,
                    });
                    continue;
                }
            }

            if in_code_fence {
                let spans = current_code_block_highlights
                    .as_ref()
                    .and_then(|(content_start, block_spans)| {
                        idx.checked_sub(*content_start)
                            .and_then(|rel_idx| block_spans.get(rel_idx).cloned())
                    })
                    .unwrap_or_else(|| {
                        let char_count = raw_line.chars().count();
                        vec![InlineSpan::plain(raw_line.clone(), (0, char_count))]
                    });
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind: if current_mermaid_preview.is_some() {
                        BlockKind::MermaidBlockContent
                    } else {
                        BlockKind::CodeBlockContent
                    },
                    spans,
                    quote: None,
                });
                continue;
            }

            let allowed_math = active_delimiters.is_none_or(|d| d[idx].1);
            if allowed_math && is_math_delimiter(raw_line) {
                let close_idx = lines
                    .get(idx + 1..)
                    .and_then(|rest| {
                        rest.iter().enumerate().position(|(off, line)| {
                            let line_idx = idx + 1 + off;
                            active_delimiters.is_none_or(|d| d[line_idx].1)
                                && is_math_delimiter(line)
                        })
                    })
                    .map(|offset| idx + 1 + offset);
                if close_idx.is_some() || allow_unclosed_blocks {
                    current_table_alignments = None;
                    in_math_block = true;
                    let open_start = leading_spaces;
                    let open_end = open_start + 2;
                    let open_start_col = raw_line[..open_start].chars().count();
                    let open_end_col = open_start_col + 2;
                    let raw_chars = raw_line.chars().count();
                    let mut spans = Vec::new();
                    if open_start > 0 {
                        spans.push(InlineSpan::plain(
                            raw_line[..open_start].to_string(),
                            (0, open_start_col),
                        ));
                    }
                    if let Some(rendered) = close_idx.and_then(|close_idx| {
                        let tex = lines[idx + 1..close_idx].join("\n");
                        let allow_sync = match options.policy {
                            ScanResourcePolicy::Full => true,
                            ScanResourcePolicy::UiDeferred => {
                                close_idx - idx <= MAX_UI_MATH_BLOCK_LINES
                                    && tex.len() <= MAX_UI_MATH_BLOCK_BYTES
                            }
                        };
                        let svg = if allow_sync {
                            crate::math::prepare_latex(&tex, true)
                        } else {
                            if !crate::math::is_latex_cached(&tex, true) {
                                has_deferred = true;
                            }
                            crate::math::get_cached_latex(&tex, true)
                        };
                        svg.map(|rendered| (tex, rendered))
                    }) {
                        spans.push(InlineSpan::math(
                            "$$",
                            rendered.0,
                            (open_start_col, open_end_col),
                            rendered.1,
                            true,
                        ));
                    } else {
                        spans.push(InlineSpan::hidden_marker(
                            "$$",
                            (open_start_col, open_end_col),
                            (open_start_col, open_end_col),
                        ));
                    }
                    if raw_line.len() > open_end {
                        spans.push(InlineSpan::plain(
                            raw_line[open_end..].to_string(),
                            (open_end_col, raw_chars),
                        ));
                    }
                    result.push(ParsedLine {
                        raw_text: raw_line.clone(),
                        kind: BlockKind::MathBlock { is_start: true },
                        spans,
                        quote: None,
                    });
                    continue;
                }
            }

            // Blank lines
            if trimmed.is_empty() {
                current_table_alignments = None;
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind: BlockKind::Paragraph,
                    spans: vec![InlineSpan::plain(
                        raw_line.clone(),
                        (0, raw_line.chars().count()),
                    )],
                    quote: None,
                });
                continue;
            }

            // Thematic break (--- / *** / ___)
            if is_thematic_break(trimmed) {
                let char_count = raw_line.chars().count();
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind: BlockKind::ThematicBreak,
                    spans: vec![InlineSpan::hidden_marker(
                        raw_line.clone(),
                        (0, char_count),
                        (0, char_count),
                    )],
                    quote: None,
                });
                continue;
            }

            if let Some(prefix) = parse_block_prefix(raw_line) {
                let kind = match prefix.kind {
                    BlockPrefix::Heading { level } => Some(BlockKind::Heading { level }),
                    BlockPrefix::Task { checked, .. } => Some(BlockKind::TaskList { checked }),
                    BlockPrefix::Bullet { .. } => Some(BlockKind::BulletList),
                    BlockPrefix::Ordered { num } => Some(BlockKind::OrderedList { num }),
                    BlockPrefix::Quote => None,
                    BlockPrefix::Fence { .. } => None,
                };

                if let Some(kind) = kind {
                    let actual_prefix_len = prefix.total_len;
                    let content = &raw_line[actual_prefix_len..];
                    let prefix_str = &raw_line[..actual_prefix_len];
                    let prefix_chars = prefix_str.chars().count();

                    let mut marker_span =
                        InlineSpan::hidden_marker(prefix_str, (0, prefix_chars), (0, prefix_chars));
                    if matches!(kind, BlockKind::Heading { .. }) {
                        marker_span.is_bold = true;
                    }
                    let mut inline_spans = vec![marker_span];
                    inline_spans.extend(parse_inline_spans_with_render(
                        content,
                        prefix_chars,
                        allow_inline_math,
                    ));

                    result.push(ParsedLine {
                        raw_text: raw_line.clone(),
                        kind,
                        spans: inline_spans,
                        quote: None,
                    });
                    continue;
                }
            }

            // Standalone image (![alt](url))
            if let Some((alt, url)) = parse_standalone_image(trimmed) {
                current_table_alignments = None;
                let inline_spans = parse_inline_spans_with_render(raw_line, 0, allow_inline_math);
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind: BlockKind::Image { alt, url },
                    spans: inline_spans,
                    quote: None,
                });
                continue;
            }

            // Table row or delimiter (GFM Table)
            if let Some(alignments) = &current_table_alignments
                && trimmed.contains('|')
            {
                let is_delimiter = is_table_delimiter_row(trimmed);
                let cells = parse_table_row_cells_with_render(raw_line, allow_inline_math);
                let inline_spans = if is_delimiter {
                    vec![InlineSpan::plain(
                        raw_line.clone(),
                        (0, raw_line.chars().count()),
                    )]
                } else {
                    reassemble_table_row_spans(raw_line, &cells)
                };
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind: BlockKind::Table {
                        is_header: false,
                        is_delimiter,
                        alignments: alignments.clone(),
                        cells,
                    },
                    spans: inline_spans,
                    quote: None,
                });
                continue;
            }

            if trimmed.contains('|')
                && idx + 1 < lines.len()
                && is_table_delimiter_row(&lines[idx + 1])
            {
                let alignments = parse_table_alignments(&lines[idx + 1]);
                let cells = parse_table_row_cells_with_render(raw_line, allow_inline_math);
                let inline_spans = reassemble_table_row_spans(raw_line, &cells);
                current_table_alignments = Some(alignments.clone());
                result.push(ParsedLine {
                    raw_text: raw_line.clone(),
                    kind: BlockKind::Table {
                        is_header: true,
                        is_delimiter: false,
                        alignments,
                        cells,
                    },
                    spans: inline_spans,
                    quote: None,
                });
                continue;
            }

            current_table_alignments = None;
            let inline_spans = parse_inline_spans_with_render(raw_line, 0, allow_inline_math);
            result.push(ParsedLine {
                raw_text: raw_line.clone(),
                kind: BlockKind::Paragraph,
                spans: inline_spans,
                quote: None,
            });
        }

        for (parsed, source_idx) in result.iter_mut().zip(range) {
            if let Some(prefix_bytes) = quote_prefixes.get(source_idx).copied().flatten() {
                let source = source_lines.source_line(SourceLine::new(source_idx));
                let prefix_chars = source[..prefix_bytes].chars().count();
                parsed.quote = Some(QuoteContext {
                    depth: source[..prefix_bytes]
                        .bytes()
                        .filter(|&b| b == b'>')
                        .count(),
                    content_indent: leading_indent_len(&lines[source_idx]),
                    is_start: source_idx == 0 || quote_prefixes[source_idx - 1].is_none(),
                    is_end: source_idx + 1 == source_lines.line_count()
                        || quote_prefixes[source_idx + 1].is_none(),
                });
                shift_spans(&mut parsed.spans, prefix_chars);
                if let BlockKind::Table { cells, .. } = &mut parsed.kind {
                    for cell in cells {
                        cell.col_range.0 += prefix_chars;
                        cell.col_range.1 += prefix_chars;
                        shift_spans(&mut cell.spans, prefix_chars);
                    }
                }
                parsed.spans.insert(
                    0,
                    InlineSpan::hidden_marker(
                        source[..prefix_bytes].to_string(),
                        (0, prefix_chars),
                        (0, prefix_chars),
                    ),
                );
                parsed.raw_text = source.into_owned();
            }
        }

        (result, has_deferred)
    }
}

#[cfg(test)]
fn step_separator_state(
    index: usize,
    raw_line: &str,
    suppressed: bool,
    state: &mut crate::buffer::BlockState,
    in_quote: &mut bool,
    prev_quote_depth: &mut usize,
    active_open: &mut Option<usize>,
    previous_nonempty: &mut bool,
    previous_separator: &mut bool,
) -> bool {
    let mut raw = super::structure::classify(raw_line);
    let mut projected = super::structure::classify(&raw_line[raw.quote_prefix..]);
    if suppressed {
        raw.is_fence = false;
        raw.is_math_delim = false;
        projected.is_fence = false;
        projected.is_math_delim = false;
    }
    let (qp, depth) = if state.is_raw_code() || raw.is_fence {
        (0, 0)
    } else if raw.bare_quote_prefix > 0 && *in_quote {
        (raw.bare_quote_prefix, raw.bare_quote_depth)
    } else {
        (raw.quote_prefix, raw.quote_depth)
    };
    *in_quote = qp > 0;
    let is_blank = if state.is_raw_code() {
        raw.is_blank
    } else if raw.bare_quote_prefix > 0 && !raw.is_fence {
        qp == raw.bare_quote_prefix
    } else {
        projected.is_blank
    };
    let next_state = crate::buffer::PrefixSummary::line(raw, projected).0[*state as usize].exit;
    if *state == crate::buffer::BlockState::Outside
        && next_state != crate::buffer::BlockState::Outside
    {
        *active_open = Some(index);
    } else if *state != crate::buffer::BlockState::Outside
        && next_state == crate::buffer::BlockState::Outside
    {
        *active_open = None;
    }
    *state = next_state;
    let container_start = index == 0 || depth > *prev_quote_depth;
    let effective_prev_nonempty = if container_start {
        false
    } else if depth < *prev_quote_depth {
        true
    } else {
        *previous_nonempty
    };
    let effective_prev_separator = if depth != *prev_quote_depth {
        false
    } else {
        *previous_separator
    };
    let is_sep = !container_start
        && is_blank
        && !state.is_code()
        && (effective_prev_nonempty || !effective_prev_separator);
    *prev_quote_depth = depth;
    *previous_separator = is_sep;
    *previous_nonempty = !is_blank;
    is_sep
}

#[cfg(test)]
pub fn compute_syntactic_separators(lines: &(impl LineSource + ?Sized)) -> Vec<bool> {
    let mut separators = vec![false; lines.line_count()];
    if lines.line_count() == 0 {
        return separators;
    }

    let mut suppressed = vec![false; lines.line_count()];
    loop {
        let mut state = crate::buffer::BlockState::Outside;
        let mut in_quote = false;
        let mut prev_quote_depth = 0;
        let mut active_open = None;
        let mut previous_nonempty = false;
        let mut prev_is_separator = false;

        for (i, separator) in separators.iter_mut().enumerate() {
            let raw_line = lines.source_line(SourceLine::new(i));
            *separator = step_separator_state(
                i,
                &raw_line,
                suppressed[i],
                &mut state,
                &mut in_quote,
                &mut prev_quote_depth,
                &mut active_open,
                &mut previous_nonempty,
                &mut prev_is_separator,
            );
        }

        if let Some(open) = active_open {
            suppressed[open] = true;
        } else {
            break;
        }
    }

    separators
}

/// Returns whether the blank run directly before `block_line` ends with a
/// syntactic separator according to the source projection's alternating rule.
///
/// Expects `lines` to be in the coordinate space of the active container
/// (top-level lines, or already stripped of the outer blockquote prefix).
pub(crate) fn blank_run_before_ends_with_separator(
    lines: &(impl LineSource + ?Sized),
    block_line: SourceLine,
) -> bool {
    let mut run_start = block_line.index();
    while run_start > 0 {
        let line = lines.source_line(SourceLine::new(run_start - 1));
        if line.trim().is_empty() {
            run_start -= 1;
            continue;
        }
        break;
    }

    let mut previous_nonempty = run_start > 0;
    let mut previous_separator = false;
    for index in run_start..block_line.index() {
        previous_separator =
            is_separator_line(index, true, false, previous_nonempty, previous_separator);
        previous_nonempty = false;
    }
    previous_separator
}

fn is_separator_line(
    index: usize,
    is_blank: bool,
    in_fence: bool,
    previous_nonempty: bool,
    previous_separator: bool,
) -> bool {
    index != 0 && is_blank && !in_fence && (previous_nonempty || !previous_separator)
}

pub fn is_syntactic_separator(lines: &(impl LineSource + ?Sized), source_line: SourceLine) -> bool {
    let idx = source_line.index();
    if idx == 0 || idx >= lines.line_count() {
        return false;
    }

    let index = crate::buffer::StructureIndex::new(lines);
    local_separator(lines, &index, idx)
}

pub(crate) fn local_separator(
    source: &(impl LineSource + ?Sized),
    index: &crate::buffer::StructureIndex,
    row: usize,
) -> bool {
    if row == 0 || row >= source.line_count() {
        return false;
    }
    if index.is_in_code_block_after(SourceLine::new(row)) {
        return false;
    }
    let Some((range, preceded_by_content)) = index.container_blank_range(row) else {
        return false;
    };
    let offset = row - range.start;
    if preceded_by_content {
        offset.is_multiple_of(2)
    } else {
        offset % 2 == 1
    }
}
