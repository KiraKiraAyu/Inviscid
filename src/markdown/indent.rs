//! Markdown-aware indentation semantics.
//!
//! Nesting a list item under its parent requires indenting to the parent's
//! *content start column* (leading spaces + marker width) per CommonMark.
//! A fixed tab width cannot guarantee valid nesting — e.g. an `1. ` parent
//! needs 3 columns, so a 2-space tab would silently keep the item a loose
//! sibling. Indentation targets are therefore derived from the surrounding
//! lines, falling back to a plain `tab_size` step when no list parent exists.
//!
//! All columns are character columns. A list line's indent region starts at
//! its marker column (`  - x` → 2), looking through one level of blockquote
//! marker (`> - x` → 2). Plain lines indent at column 0.

use super::ParsedLine;
use super::prefix::{BlockPrefix, parse_block_prefix, parse_quote_prefix};

/// Count of leading ASCII indent characters (`' '` or `'\t'`).
/// Because both characters are single-byte ASCII, byte count equals character column count.
#[inline]
pub fn leading_indent_len(s: &str) -> usize {
    s.bytes().take_while(|&b| b == b' ' || b == b'\t').count()
}

/// Character columns of leading whitespace that Live Preview hides as part of a
/// block's syntax prefix (list markers, blockquote markers, heading hashes).
/// These columns are re-materialized as a layout offset so source nesting
/// stays visible in the rendered document.
#[inline]
pub fn line_visual_indent_chars(parsed: &ParsedLine) -> usize {
    if parsed.quote.is_some() || parsed.kind.has_syntax_prefix() {
        leading_indent_len(&parsed.raw_text)
    } else {
        0
    }
}

/// Total width of consecutive blockquote markers (`> `), including indentation
/// between markers. Returns `(0, 0)` when the line does not start with a blockquote.
pub(crate) fn quote_prefix_metrics(line: &str) -> (usize, usize) {
    let mut cursor = 0;
    let mut depth = 0;

    loop {
        let rest = &line[cursor..];
        let trimmed = rest.trim_start_matches([' ', '\t']);
        let leading = rest.len() - trimmed.len();
        let Some(prefix_len) = parse_quote_prefix(trimmed) else {
            break;
        };
        depth += 1;
        cursor += leading + prefix_len;
        if cursor >= line.len() {
            break;
        }
    }

    if depth == 0 { (0, 0) } else { (cursor, depth) }
}

pub fn quote_prefix_len(line: &str) -> usize {
    quote_prefix_metrics(line).0
}

/// Byte length and quote depth of a bare-quote-only line (one or more `>` markers
/// with optional spaces/tabs, ending in a `>` with no trailing space or non-quote
/// content), such as `>`, `  >`, `> >`, or `>>`.
///
/// Returns `(0, 0)` for lines that already end with a spaced quote marker (`> `),
/// contain non-quote content (`>text`), or are blank.
pub(crate) fn bare_quote_prefix_metrics(line: &str) -> (usize, usize) {
    let (base, base_depth) = quote_prefix_metrics(line);
    let rest = &line[base..];
    if rest.is_empty() {
        return (0, 0);
    }
    let mut extra_gt = 0;
    for b in rest.bytes() {
        match b {
            b'>' => extra_gt += 1,
            b' ' | b'\t' => {}
            _ => return (0, 0),
        }
    }
    if extra_gt > 0 {
        (line.len(), base_depth + extra_gt)
    } else {
        (0, 0)
    }
}

pub fn bare_quote_prefix_len(line: &str) -> usize {
    bare_quote_prefix_metrics(line).0
}

/// Normalizes a raw quote prefix slice (such as `">"`, `"  >"`, `"> >"`, `">>"`,
/// or `"  > > "`) into a canonical spaced quote prefix suitable for newly generated
/// lines (e.g. `"> "`, `"  > "`, `"> > "`, `"  > > "`).
pub fn canonical_quote_prefix(raw_prefix: &str) -> String {
    let leading = leading_indent_len(raw_prefix);
    let depth = raw_prefix.bytes().filter(|&b| b == b'>').count();
    if depth == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(leading + depth * 2);
    out.push_str(&raw_prefix[..leading]);
    for _ in 0..depth {
        out.push_str("> ");
    }
    out
}

/// Builds a canonical spaced quote prefix with the same leading indentation as
/// `raw_prefix` but `depth` quote markers (`""` when `depth == 0`).
pub fn canonical_quote_prefix_with_depth(raw_prefix: &str, depth: usize) -> String {
    if depth == 0 {
        return String::new();
    }
    let leading = leading_indent_len(raw_prefix);
    let mut out = String::with_capacity(leading + depth * 2);
    out.push_str(&raw_prefix[..leading]);
    for _ in 0..depth {
        out.push_str("> ");
    }
    out
}

/// Byte length of the leading blockquote prefix corresponding to `depth`
/// quote markers on `line`, supporting both spaced (`> `) and contextual bare
/// (`>`, `> >`, `>>`) quote lines.
pub fn quote_prefix_len_for_depth(line: &str, depth: usize) -> usize {
    if depth == 0 {
        return 0;
    }
    let bytes = line.as_bytes();
    let mut cursor = 0;
    let mut seen = 0;
    while cursor < bytes.len() && seen < depth {
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'>' {
            break;
        }
        cursor += 1;
        seen += 1;
        if cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
    }
    if seen == depth { cursor } else { 0 }
}

/// Number of consecutive blockquote containers at the start of a line.
#[inline]
pub fn quote_depth(line: &str) -> usize {
    quote_prefix_metrics(line).1
}

/// Returns the line content after all consecutive leading blockquote markers.
///
/// The returned slice borrows `line`, so callers that only need to inspect
/// block structure can avoid allocating a normalized copy.
#[inline]
pub fn strip_quote_prefix(line: &str) -> &str {
    &line[quote_prefix_len(line)..]
}

/// Parses `line` as a list item, looking through consecutive blockquote markers.
/// Returns `(marker_col, content_start)`: the column where the list marker
/// starts and the column where its content begins (the child indent unit).
pub fn list_marker(line: &str) -> Option<(usize, usize)> {
    let quote_len = quote_prefix_len(line);
    let prefix = parse_block_prefix(&line[quote_len..])?;
    let marker_col = quote_len + prefix.leading_spaces;
    match prefix.kind {
        BlockPrefix::Bullet { .. } | BlockPrefix::Task { .. } => Some((marker_col, marker_col + 2)),
        BlockPrefix::Ordered { .. } => Some((
            marker_col,
            marker_col + (prefix.total_len - prefix.leading_spaces),
        )),
        _ => None,
    }
}

/// Column where this line's indent region begins: the list marker column for
/// list items, 0 for everything else.
pub fn indent_col(line: &str) -> usize {
    list_marker(line).map_or(0, |(marker_col, _)| marker_col)
}

/// Current indent level of the line relative to its container (after quote prefix):
/// marker column for list items, leading-whitespace count for plain lines.
pub fn current_indent_relative(line: &str) -> usize {
    let quote_len = quote_prefix_len(line);
    list_marker(line).map_or_else(
        || leading_indent_len(&line[quote_len..]),
        |(marker_col, _)| marker_col.saturating_sub(quote_len),
    )
}
