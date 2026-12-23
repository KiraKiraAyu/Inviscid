use std::collections::HashMap;

use crate::buffer::{LineSource, SourceLine};

/// A heading exposed by the document outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineItem {
    pub level: u8,
    pub title: String,
    pub source_line: SourceLine,
    pub anchor: String,
}

/// Scans Markdown source lines into the headings shown by the outline panel.
pub fn collect_outline(lines: &[String]) -> Vec<OutlineItem> {
    collect_outline_from_source(lines)
}

/// Parses a single heading line without running the full block/window scanner.
pub(crate) fn parse_heading_line(raw_line: &str, quote_prefix: usize) -> Option<(u8, String)> {
    let projected = raw_line.get(quote_prefix..)?;
    let trimmed = projected.trim_start_matches([' ', '\t']);
    let (level, prefix_len) = super::prefix::parse_heading_prefix(trimmed)?;
    let content = &trimmed[prefix_len..];

    if !content.bytes().any(|b| {
        matches!(
            b,
            b'\\' | b'`' | b'$' | b'!' | b'[' | b'<' | b'&' | b'*' | b'_' | b'~'
        )
    }) {
        return Some((level, clean_heading_title(content)));
    }

    let spans = super::inline::parse_inline_spans_with_render(content, 0, false);
    let visible = visible_heading_text(&spans);
    Some((level, clean_heading_title(&visible)))
}

fn visible_heading_text(spans: &[super::inline::InlineSpan]) -> String {
    let mut visible = String::new();
    for span in spans {
        if span.is_visible_for_selection(false, 0, false, false) {
            if let Some(math) = &span.math {
                visible.push_str(&math.source);
            } else if span.is_hard_break {
                visible.push(' ');
            } else if span.text_variant.is_some() {
                visible.push_str(span.display_text());
            } else {
                visible.push_str(&span.rendered_text(false, 0, false));
            }
        }
    }
    visible
}

/// Only headings need single-line parsing; body rows stay in the source Rope.
pub(crate) fn collect_outline_from_source(
    source: &(impl crate::buffer::LineSource + ?Sized),
) -> Vec<OutlineItem> {
    let source = source.source_snapshot();
    let index = source.structure_index();
    let total = index.heading_count();
    let mut anchor_counts = HashMap::<String, usize>::new();
    let mut items = Vec::with_capacity(total);

    for (source_line, quote_prefix) in index.heading_entries_in_range(0..total) {
        let raw_line = source.source_line(source_line);
        let Some((level, title)) = parse_heading_line(&raw_line, quote_prefix) else {
            continue;
        };
        let base_anchor = slugify(&title);
        let anchor = next_unique_anchor(&mut anchor_counts, base_anchor);
        items.push(OutlineItem {
            level,
            title,
            source_line,
            anchor,
        });
    }

    items
}

pub(crate) fn collect_indexed_headings<'a>(
    rows: impl Iterator<Item = (usize, &'a super::types::ParsedLine)>,
) -> Vec<OutlineItem> {
    let mut anchor_counts = HashMap::<String, usize>::new();

    rows.filter_map(|(index, parsed)| {
        let super::types::BlockKind::Heading { level } = parsed.kind else {
            return None;
        };

        let title = clean_heading_title(&visible_heading_text(&parsed.spans));
        let base_anchor = slugify(&title);
        let anchor = next_unique_anchor(&mut anchor_counts, base_anchor);

        Some(OutlineItem {
            level,
            title,
            source_line: SourceLine::new(index),
            anchor,
        })
    })
    .collect()
}

/// Assigns GitHub-style unique heading anchors: `slug`, `slug-1`, `slug-2`, ...
fn next_unique_anchor(anchor_counts: &mut HashMap<String, usize>, base_anchor: String) -> String {
    let count = anchor_counts.entry(base_anchor.clone()).or_insert(0);
    let anchor = if *count == 0 {
        base_anchor
    } else {
        format!("{base_anchor}-{}", *count)
    };
    *count += 1;
    anchor
}

/// Finds the source line matching a raw fragment (without leading `#`).
///
/// The fragment is percent-decoded once as UTF-8. Empty fragments return `None`.
/// Preserve indexed heading lookup first. Explicit HTML IDs are case-sensitive.
pub(crate) fn find_line_by_fragment(
    source: &(impl LineSource + ?Sized),
    raw_fragment: &str,
) -> Option<SourceLine> {
    let decoded = crate::http::percent_decode_utf8(raw_fragment)?;
    if decoded.is_empty() {
        return None;
    }

    let items = collect_outline_from_source(source);
    if let Some(item) = items.iter().find(|item| item.anchor == decoded) {
        return Some(item.source_line);
    }

    let lower = decoded.to_lowercase();
    items
        .iter()
        .find(|item| item.anchor == lower)
        .map(|item| item.source_line)
        .or_else(|| find_explicit_anchor(source, &decoded))
}

fn find_explicit_anchor(source: &(impl LineSource + ?Sized), id: &str) -> Option<SourceLine> {
    let index = source.source_snapshot().structure_index();
    for (row, raw) in source.source_lines().enumerate() {
        // Only parse possible matches, never the entire document on a link click.
        if !(raw.contains("</a>") || raw.contains("</A>")) || !raw.contains(id) {
            continue;
        }
        let line = SourceLine::new(row);
        if index.fence_range(line).is_some() || index.math_range(line).is_some() {
            continue;
        }
        if super::inline::parse_inline_spans_with_render(&raw, 0, false)
            .iter()
            .any(|span| span.anchor_id() == Some(id))
        {
            return Some(line);
        }
    }
    None
}

fn clean_heading_title(title: &str) -> String {
    let trimmed = title.trim();
    let mut end = trimmed.len();
    while let Some((index, character)) = trimmed[..end].char_indices().next_back() {
        if character == '#' {
            end = index;
        } else {
            break;
        }
    }

    if end < trimmed.len()
        && trimmed[..end]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
    {
        trimmed[..end].trim_end().to_string()
    } else {
        trimmed.to_string()
    }
}

fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut pending_separator = false;

    for character in title.chars() {
        if character.is_alphanumeric() {
            if pending_separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.extend(character.to_lowercase());
            pending_separator = false;
        } else if !slug.is_empty() {
            pending_separator = true;
        }
    }

    if slug.is_empty() {
        "heading".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn source_outline_matches_full_parser_with_quoted_and_hidden_headings() {
        let lines: Vec<String> =
            "# one\n> ## quoted\n```\n# hidden\n```\n$$\n# hidden math\n$$\n# one\n"
                .split('\n')
                .map(str::to_owned)
                .collect();
        let buffer = crate::buffer::TextBuffer::from_str(&lines.join("\n"), None);
        assert_eq!(
            super::collect_outline_from_source(&buffer),
            super::collect_outline(&lines)
        );
    }

    #[test]
    fn slugify_collapses_punctuation_and_whitespace() {
        assert_eq!(
            slugify("A title: with punctuation!"),
            "a-title-with-punctuation"
        );
        assert_eq!(slugify(""), "heading");
    }

    #[test]
    fn parse_heading_line_handles_plain_and_inline_syntax() {
        assert_eq!(
            super::parse_heading_line("  ## Plain title ###", 0),
            Some((2, "Plain title".to_string()))
        );
        assert_eq!(
            super::parse_heading_line(
                "> ### *Quoted* `code` [link](https://example.com) ~~old~~",
                2
            ),
            Some((3, "Quoted code link old".to_string()))
        );
        assert_eq!(
            super::parse_heading_line("# Math $x^2$ and ![alt](img.png)", 0),
            Some((1, "Math $x^2$ and alt".to_string()))
        );
        assert_eq!(
            super::parse_heading_line("# <https://example.com>", 0),
            Some((1, "https://example.com".to_string()))
        );
        assert_eq!(
            super::parse_heading_line(r"# Section 1\.2 \[draft\] \& notes", 0),
            Some((1, "Section 1.2 [draft] & notes".to_string()))
        );
        assert_eq!(super::parse_heading_line("# ", 0), Some((1, String::new())));
        assert_eq!(super::parse_heading_line("not a heading", 0), None);
    }

    #[test]
    fn source_outline_matches_full_scanner_across_inline_headings() {
        let lines: Vec<String> = vec![
            "# Plain Title".into(),
            "## *Bold* and `code` ##".into(),
            "> ### [Link](https://example.com) <user@example.com>".into(),
            "#### ~~Strike~~ and ![img](pic.png)".into(),
            "##### ".into(),
        ];
        let buffer = crate::buffer::TextBuffer::from_str(&lines.join("\n"), None);
        let parsed = crate::markdown::MarkdownScanner::scan_source(&lines);
        assert_eq!(
            super::collect_outline_from_source(&buffer),
            super::collect_indexed_headings(parsed.iter().enumerate())
        );
    }

    #[test]
    fn explicit_anchors_are_not_headings_or_code_examples() {
        let md = [
            "# Start",
            "```",
            "<a id=\"Target\"></a>",
            "```",
            "$$",
            "<a id=\"Target\"></a>",
            "$$",
            "`<a id=\"Target\"></a>`",
            r#"\<a id="Target"></a>"#,
            "<a id=\"Target\" onclick=\"bad()\"></a>",
            "<a id=\"Target\"></a>",
            "<a name='Target'></a>",
            "## <A NAME = '中文'></A>Section",
        ];
        let buffer = crate::buffer::TextBuffer::from_str(&md.join("\n"), None);
        let find = |id| super::find_line_by_fragment(&buffer, id).map(|line| line.index());
        assert_eq!(find("Target"), Some(10));
        assert_eq!(find("target"), None);
        assert_eq!(find("%E4%B8%AD%E6%96%87"), Some(12));
        assert_eq!(find("section"), Some(12));
        assert_eq!(super::collect_outline_from_source(&buffer).len(), 2);
    }

    #[test]
    fn find_line_by_fragment_supports_cjk_encoded_case_and_duplicates() {
        let md = [
            "## 摘要",
            "## 补充方法S3 过程pH关联与局部敏感性分析",
            "## Setup",
            "## Setup",
            "## Setup",
        ]
        .join("\n");
        let buffer = crate::buffer::TextBuffer::from_str(&md, None);

        assert_eq!(
            super::find_line_by_fragment(&buffer, "摘要"),
            Some(crate::buffer::SourceLine::new(0))
        );
        assert_eq!(
            super::find_line_by_fragment(&buffer, "%E6%91%98%E8%A6%81"),
            Some(crate::buffer::SourceLine::new(0))
        );
        assert_eq!(
            super::find_line_by_fragment(&buffer, "补充方法S3-过程pH关联与局部敏感性分析"),
            Some(crate::buffer::SourceLine::new(1))
        );
        assert_eq!(
            super::find_line_by_fragment(&buffer, "setup"),
            Some(crate::buffer::SourceLine::new(2))
        );
        assert_eq!(
            super::find_line_by_fragment(&buffer, "setup-1"),
            Some(crate::buffer::SourceLine::new(3))
        );
        assert_eq!(
            super::find_line_by_fragment(&buffer, "Setup-2"),
            Some(crate::buffer::SourceLine::new(4))
        );
        assert_eq!(super::find_line_by_fragment(&buffer, ""), None);
        assert_eq!(super::find_line_by_fragment(&buffer, "missing"), None);
        assert_eq!(super::find_line_by_fragment(&buffer, "%FF"), None);
    }

    #[test]
    fn outline_cleans_inline_html_tags_entities_and_comments() {
        let md = [
            "## H<sub>2</sub>O <!-- note -->",
            "## A &amp; B",
            r#"## <img src="dot.png" alt="dot">Icon"#,
        ]
        .join("\n");
        let buffer = crate::buffer::TextBuffer::from_str(&md, None);
        let items = super::collect_outline_from_source(&buffer);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].title, "H2O");
        assert_eq!(items[0].anchor, "h2o");
        assert_eq!(items[1].title, "A & B");
        assert_eq!(items[1].anchor, "a-b");
        assert_eq!(items[2].title, "Icon");
        assert_eq!(items[2].anchor, "icon");
    }
}
