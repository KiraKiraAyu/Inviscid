use super::projection::{ProjectedBlockKind, block_at_buffer, normalize_buffer_live_cursor};
use super::*;
use crate::buffer::{Position, SourceLine, TextBuffer};

#[test]
fn test_inline_focus_disclosure() {
    let lines = vec!["这是一段包含 **加粗文本** 的段落。".to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 1);

    let spans = &parsed[0].spans;
    for span in spans {
        if span.is_marker() {
            assert!(!span.is_visible(false, 0, false));
        }
    }

    let marker_open = &spans[1];
    assert_eq!(marker_open.text, "**");
    assert!(marker_open.is_visible(true, 10, false));
}

#[test]
fn unclosed_fence_stays_plain_paragraph() {
    let lines1 = vec!["```".to_string(), "hello".to_string()];
    let parsed1 = MarkdownScanner::scan_source(&lines1);
    assert_eq!(parsed1.len(), 2);
    assert_eq!(parsed1[0].kind, BlockKind::Paragraph);
    assert_eq!(parsed1[0].visible_text(false, 0, false), "```");
    assert_eq!(parsed1[1].kind, BlockKind::Paragraph);

    let lines2 = vec!["```rust".to_string(), "hello".to_string()];
    let parsed2 = MarkdownScanner::scan_source(&lines2);
    assert_eq!(parsed2.len(), 2);
    assert_eq!(parsed2[0].kind, BlockKind::Paragraph);
    assert_eq!(parsed2[0].visible_text(false, 0, false), "```rust");
    assert_eq!(parsed2[1].kind, BlockKind::Paragraph);
}

#[test]
fn blockquote_requires_trailing_space() {
    assert_eq!(super::prefix::parse_quote_prefix(">"), None);
    assert_eq!(super::prefix::parse_quote_prefix(">text"), None);
    assert_eq!(super::prefix::parse_quote_prefix("> "), Some(2));
    assert_eq!(super::prefix::parse_quote_prefix(">\t"), Some(2));
    assert_eq!(quote_depth(">"), 0);
    assert_eq!(quote_depth("> "), 1);
    assert_eq!(quote_depth("> >"), 1);
    assert_eq!(quote_depth("> > "), 2);

    let bare = MarkdownScanner::scan_source(&[">".to_string(), ">text".to_string()]);
    assert!(bare.iter().all(|line| line.quote.is_none()));

    let lines = vec!["> ".to_string(), "> hello".to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 2);
    assert!(matches!(parsed[0].kind, BlockKind::Paragraph));
    assert!(matches!(parsed[1].kind, BlockKind::Paragraph));
    assert!(parsed.iter().all(|line| line.quote.is_some()));
}

#[test]
fn quoted_fenced_code_is_parsed_as_a_code_block() {
    let lines = vec![
        "> ```rust".to_string(),
        "> fn example() {}".to_string(),
        "> ```".to_string(),
        "> **after**".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert!(matches!(
        parsed[0].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[1].kind, BlockKind::CodeBlockContent);
    assert_eq!(
        parsed[1]
            .spans
            .iter()
            .filter(|span| !span.is_marker())
            .map(|span| span.text.as_str())
            .collect::<String>(),
        "fn example() {}"
    );
    assert!(matches!(
        parsed[2].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));
    assert!(matches!(parsed[3].kind, BlockKind::Paragraph));
    assert!(parsed.iter().all(|line| line.quote.is_some()));
    assert!(
        parsed[3]
            .spans
            .iter()
            .any(|span| span.text == "after" && span.is_bold)
    );

    assert_eq!(
        MarkdownScanner::scan_range(&lines, 1..2, true),
        parsed[1..2]
    );
}

#[test]
fn quoted_markdown_uses_the_same_block_parsing_as_unquoted_markdown() {
    let lines = vec![
        "> # Heading".to_string(),
        "> - list item".to_string(),
        "> paragraph with **bold**".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert_eq!(parsed[0].kind, BlockKind::Heading { level: 1 });
    assert_eq!(parsed[1].kind, BlockKind::BulletList);
    assert_eq!(parsed[2].kind, BlockKind::Paragraph);
    assert!(parsed.iter().all(|line| line.quote.is_some()));
    assert!(
        parsed[0]
            .spans
            .iter()
            .any(|span| span.is_marker() && span.text == "# ")
    );
    assert!(
        parsed[1]
            .spans
            .iter()
            .any(|span| span.is_marker() && span.text == "- ")
    );
    assert!(
        parsed[2]
            .spans
            .iter()
            .any(|span| span.text == "bold" && span.is_bold)
    );
}

#[test]
fn nested_quote_uses_the_same_inner_block_parser() {
    let lines = vec![
        "> > # Nested heading".to_string(),
        "> > **bold**".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert_eq!(parsed[0].kind, BlockKind::Heading { level: 1 });
    assert_eq!(parsed[1].kind, BlockKind::Paragraph);
    assert!(parsed.iter().all(|line| line.quote.is_some()));
    assert!(
        parsed[0]
            .spans
            .iter()
            .any(|span| span.is_marker() && span.text == "> > ")
    );
    assert!(
        parsed[1]
            .spans
            .iter()
            .any(|span| span.text == "bold" && span.is_bold)
    );
}

#[test]
fn quote_context_carries_depth_indentation_and_continuous_group_edges() {
    let lines = vec![
        "outside".to_string(),
        "> # Heading".to_string(),
        "> > **nested**".to_string(),
        ">   - indented item".to_string(),
        "> final".to_string(),
        "after".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert_eq!(parsed[0].quote, None);
    assert_eq!(
        parsed[1].quote,
        Some(QuoteContext {
            depth: 1,
            content_indent: 0,
            is_start: true,
            is_end: false,
        })
    );
    assert_eq!(
        parsed[2].quote,
        Some(QuoteContext {
            depth: 2,
            content_indent: 0,
            is_start: false,
            is_end: false,
        })
    );
    assert_eq!(
        parsed[3].quote,
        Some(QuoteContext {
            depth: 1,
            content_indent: 2,
            is_start: false,
            is_end: false,
        })
    );
    assert_eq!(
        parsed[4].quote,
        Some(QuoteContext {
            depth: 1,
            content_indent: 0,
            is_start: false,
            is_end: true,
        })
    );
    assert_eq!(parsed[5].quote, None);
}

#[test]
fn projected_block_keeps_inner_blocks_inside_a_continuous_blockquote() {
    let lines = vec![
        "outside".to_string(),
        "> # Heading".to_string(),
        "> - list item".to_string(),
        "> ```rust".to_string(),
        "> let value = 1;".to_string(),
        "> ```".to_string(),
        "> paragraph with **bold**".to_string(),
        "after".to_string(),
    ];
    let buf = TextBuffer::from_str(&lines.join("\n"), None);

    assert_eq!(
        block_at_buffer(&buf, SourceLine::new(0)).unwrap().kind,
        ProjectedBlockKind::Paragraph
    );
    assert_eq!(
        block_at_buffer(&buf, SourceLine::new(1)).unwrap().kind,
        ProjectedBlockKind::Heading { level: 1 }
    );
    assert_eq!(
        block_at_buffer(&buf, SourceLine::new(2)).unwrap().kind,
        ProjectedBlockKind::ListItem
    );
    let quoted_code = block_at_buffer(&buf, SourceLine::new(4)).unwrap();
    assert_eq!(
        quoted_code.kind,
        ProjectedBlockKind::CodeBlock { is_mermaid: false }
    );
    assert_eq!(
        quoted_code.source_range,
        SourceLine::new(3)..SourceLine::new(6)
    );
    let quoted_para = block_at_buffer(&buf, SourceLine::new(6)).unwrap();
    assert_eq!(quoted_para.kind, ProjectedBlockKind::Paragraph);
    assert_eq!(quoted_para.quote_depth, 1);
    let plain_para = block_at_buffer(&buf, SourceLine::new(7)).unwrap();
    assert_eq!(plain_para.kind, ProjectedBlockKind::Paragraph);
    assert_eq!(plain_para.quote_depth, 0);
}

#[test]
fn test_hyperlink_parsing_and_focus_disclosure() {
    let lines = vec!["Check [GitHub](https://github.com) for more.".to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 1);

    let spans = &parsed[0].spans;
    assert_eq!(spans.len(), 5);

    assert_eq!(spans[0].text, "Check ");
    assert!(!spans[0].is_link);

    assert_eq!(spans[1].text, "[");
    assert!(spans[1].is_marker());
    assert!(spans[1].is_link);
    assert_eq!(spans[1].link_url, Some("https://github.com".to_string()));
    assert!(!spans[1].is_visible(false, 0, false));

    assert_eq!(spans[2].text, "GitHub");
    assert!(!spans[2].is_marker());
    assert!(spans[2].is_link);
    assert!(spans[2].is_visible(false, 0, false));

    assert_eq!(spans[3].text, "](https://github.com)");
    assert!(spans[3].is_marker());
    assert!(spans[3].is_link);
    assert!(!spans[3].is_visible(false, 0, false));

    assert!(spans[1].is_visible(true, 10, false));
    assert!(spans[3].is_visible(true, 10, false));
}

#[test]
fn empty_anchor_discloses_only_at_the_caret_or_in_source_mode() {
    let raw = r#"前<a id="top"></a>后"#;
    let parsed = MarkdownScanner::scan_source(&[raw.to_owned()]);
    let line = &parsed[0];
    assert_eq!(line.visible_text(false, 0, false), "前后");
    assert_eq!(line.visible_text(true, 0, false), "前后");
    assert_eq!(line.visible_text(true, 3, false), raw);
    assert_eq!(line.visible_text(false, 0, true), raw);
    assert_eq!(line.spans[1].anchor_id(), Some("top"));
    assert_eq!(line.spans[1].span_range, (1, raw.chars().count() - 1));

    for literal in [
        "<a href='x'></a>",
        "<a id=''></a>",
        "<a id='two words'></a>",
        "<a id='x'>text</a>",
        "<a id='x' class='y'></a>",
        "<a id='x'>",
    ] {
        let parsed = MarkdownScanner::scan_source(&[literal.to_owned()]);
        assert_eq!(parsed[0].visible_text(false, 0, false), literal);
    }
}

#[test]
fn html_breaks_preserve_source_text_and_skip_code_and_escapes() {
    let raw = "甲<br>乙<BR/>丙<br />丁";
    let parsed = MarkdownScanner::scan_source(&[raw.to_owned()]);
    let line = &parsed[0];
    assert_eq!(
        line.visible_text(false, 0, false),
        "甲\u{2028}乙\u{2028}丙\u{2028}丁"
    );
    assert_eq!(
        line.visible_text(true, 2, false),
        "甲<br>乙\u{2028}丙\u{2028}丁"
    );
    assert_eq!(line.visible_text(false, 0, true), raw);
    let literal = r#"`<br>` \<br> <br class="x"> <bravo> <br"#;
    let parsed = MarkdownScanner::scan_source(&[literal.to_owned()]);
    assert_eq!(
        parsed[0].visible_text(false, 0, false),
        r#"<br> <br> <br class="x"> <bravo> <br"#
    );
}

#[test]
fn test_autolink_parsing() {
    let lines = vec!["Visit <https://example.com> today.".to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 1);

    let spans = &parsed[0].spans;
    assert_eq!(spans[1].text, "<");
    assert_eq!(spans[2].text, "https://example.com");
    assert_eq!(spans[3].text, ">");
    assert!(spans[2].is_link);
    assert_eq!(spans[2].link_url, Some("https://example.com".to_string()));
}

#[test]
fn test_image_block_and_inline_parsing() {
    let lines = vec![
        "![Banner](https://example.com/banner.png)".to_string(),
        "Inline image ![icon](icon.png) in text".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 2);

    assert_eq!(
        parsed[0].kind,
        BlockKind::Image {
            alt: "Banner".to_string(),
            url: "https://example.com/banner.png".to_string()
        }
    );

    assert_eq!(parsed[1].kind, BlockKind::Paragraph);
    let inline_spans = &parsed[1].spans;
    let icon_span = inline_spans.iter().find(|s| s.text == "icon").unwrap();
    assert!(icon_span.is_image);
}

#[test]
fn test_gfm_table_scanning_and_alignments() {
    let lines = vec![
        "| Header 1 | Header 2 | Header 3 |".to_string(),
        "| :--- | :---: | ---: |".to_string(),
        "| Row 1 **Bold** | `Code` | [Link](https://example.com) |".to_string(),
        "| Row 2 | Center | Right |".to_string(),
    ];

    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 4);

    match &parsed[0].kind {
        BlockKind::Table {
            is_header,
            is_delimiter,
            alignments,
            cells,
        } => {
            assert!(*is_header);
            assert!(!*is_delimiter);
            assert_eq!(alignments.len(), 3);
            assert_eq!(alignments[0], TableAlignment::Left);
            assert_eq!(alignments[1], TableAlignment::Center);
            assert_eq!(alignments[2], TableAlignment::Right);
            assert_eq!(cells.len(), 3);
            assert_eq!(cells[0].raw_content, "Header 1");
            assert_eq!(cells[1].raw_content, "Header 2");
            assert_eq!(cells[2].raw_content, "Header 3");
        }
        _ => panic!("Expected Table Header row"),
    }

    match &parsed[1].kind {
        BlockKind::Table {
            is_header,
            is_delimiter,
            alignments,
            ..
        } => {
            assert!(!*is_header);
            assert!(*is_delimiter);
            assert_eq!(alignments[0], TableAlignment::Left);
            assert_eq!(alignments[1], TableAlignment::Center);
            assert_eq!(alignments[2], TableAlignment::Right);
        }
        _ => panic!("Expected Table Delimiter row"),
    }

    match &parsed[2].kind {
        BlockKind::Table {
            is_header,
            is_delimiter,
            cells,
            ..
        } => {
            assert!(!*is_header);
            assert!(!*is_delimiter);
            assert_eq!(cells.len(), 3);
            assert_eq!(cells[0].raw_content, "Row 1 **Bold**");
            let bold_span = cells[0].spans.iter().find(|s| s.text == "Bold");
            assert!(bold_span.is_some());
            assert!(bold_span.unwrap().is_bold);

            let code_span = cells[1].spans.iter().find(|s| s.is_code && !s.is_marker());
            assert!(code_span.is_some());
            assert_eq!(code_span.unwrap().text, "Code");

            let link_span = cells[2].spans.iter().find(|s| s.is_link && !s.is_marker());
            assert!(link_span.is_some());
            assert_eq!(
                link_span.unwrap().link_url,
                Some("https://example.com".to_string())
            );
        }
        _ => panic!("Expected Table Data row"),
    }
}

#[test]
fn test_bold_italic_parsing_and_combinations() {
    let lines1 = vec!["Here is ***Bold Italic*** text.".to_string()];
    let parsed1 = MarkdownScanner::scan_source(&lines1);
    assert_eq!(parsed1.len(), 1);
    let spans1 = &parsed1[0].spans;
    assert_eq!(spans1.len(), 5);
    assert_eq!(spans1[1].text, "***");
    assert!(spans1[1].is_marker());
    assert!(spans1[1].is_bold);
    assert!(spans1[1].is_italic);

    assert_eq!(spans1[2].text, "Bold Italic");
    assert!(!spans1[2].is_marker());
    assert!(spans1[2].is_bold);
    assert!(spans1[2].is_italic);

    assert_eq!(spans1[3].text, "***");
    assert!(spans1[3].is_marker());

    assert!(!spans1[1].is_visible(false, 0, false));
    assert!(spans1[2].is_visible(false, 0, false));
    assert!(spans1[1].is_visible(true, 12, false));

    let lines2 = vec!["Here is ___Underscore Bold Italic___ text.".to_string()];
    let parsed2 = MarkdownScanner::scan_source(&lines2);
    let spans2 = &parsed2[0].spans;
    let bi2 = spans2
        .iter()
        .find(|s| s.text == "Underscore Bold Italic")
        .unwrap();
    assert!(bi2.is_bold && bi2.is_italic && !bi2.is_marker());

    let lines3 = vec!["Combined **_Asterisk Under_** and _**Under Asterisk**_.".to_string()];
    let parsed3 = MarkdownScanner::scan_source(&lines3);
    let spans3 = &parsed3[0].spans;
    let bi3_1 = spans3.iter().find(|s| s.text == "Asterisk Under").unwrap();
    assert!(bi3_1.is_bold && bi3_1.is_italic && !bi3_1.is_marker());
    let bi3_2 = spans3.iter().find(|s| s.text == "Under Asterisk").unwrap();
    assert!(bi3_2.is_bold && bi3_2.is_italic && !bi3_2.is_marker());

    let lines4 = vec!["**Bold** and *Italic* and ***Bold Italic*** together.".to_string()];
    let parsed4 = MarkdownScanner::scan_source(&lines4);
    let spans4 = &parsed4[0].spans;
    let bold_span = spans4.iter().find(|s| s.text == "Bold").unwrap();
    assert!(bold_span.is_bold && !bold_span.is_italic);
    let italic_span = spans4.iter().find(|s| s.text == "Italic").unwrap();
    assert!(!italic_span.is_bold && italic_span.is_italic);
    let bi_span = spans4.iter().find(|s| s.text == "Bold Italic").unwrap();
    assert!(bi_span.is_bold && bi_span.is_italic);
}

#[test]
fn test_projected_block_ranges_and_position_normalization() {
    let empty_buf = TextBuffer::from_str("\n", None);
    assert_eq!(
        normalize_buffer_live_cursor(&empty_buf, Position::new(SourceLine::new(1), 0)),
        Position::new(SourceLine::new(0), 0)
    );

    let doc_lines = [
        "# Heading 1",
        "",
        "Paragraph text",
        "",
        "```rust",
        "fn main() {",
        "    0",
        "}",
        "```",
        "",
        "| A | B |",
        "|---|---|",
        "| 1 | 2 |",
        "",
        "1. List item 1",
        "2. List item 2",
        "",
        "---",
    ];
    let doc = TextBuffer::from_str(&doc_lines.join("\n"), None);

    assert_eq!(
        block_at_buffer(&doc, SourceLine::new(0)).unwrap().kind,
        ProjectedBlockKind::Heading { level: 1 }
    );
    assert_eq!(
        block_at_buffer(&doc, SourceLine::new(2)).unwrap().kind,
        ProjectedBlockKind::Paragraph
    );
    let code = block_at_buffer(&doc, SourceLine::new(6)).unwrap();
    assert_eq!(
        code.kind,
        ProjectedBlockKind::CodeBlock { is_mermaid: false }
    );
    assert_eq!(code.source_range, SourceLine::new(4)..SourceLine::new(9));
    assert_eq!(code.editable_lines, SourceLine::new(4)..SourceLine::new(8));

    let table = block_at_buffer(&doc, SourceLine::new(10)).unwrap();
    assert_eq!(
        table.kind,
        ProjectedBlockKind::Table {
            delimiter_line: SourceLine::new(11),
        }
    );
    assert_eq!(table.source_range, SourceLine::new(10)..SourceLine::new(13));
    assert_eq!(
        block_at_buffer(&doc, SourceLine::new(14)).unwrap().kind,
        ProjectedBlockKind::ListItem
    );
    assert_eq!(
        block_at_buffer(&doc, SourceLine::new(17)).unwrap().kind,
        ProjectedBlockKind::ThematicBreak
    );

    assert_eq!(
        normalize_buffer_live_cursor(&doc, Position::new(SourceLine::new(6), 4)),
        Position::new(SourceLine::new(6), 4)
    );
    assert_eq!(
        normalize_buffer_live_cursor(&doc, Position::new(SourceLine::new(8), 0)),
        Position::new(SourceLine::new(7), 1)
    );
    assert_eq!(
        normalize_buffer_live_cursor(&doc, Position::new(SourceLine::new(9), 0)),
        Position::new(SourceLine::new(7), 0)
    );
    assert_eq!(
        normalize_buffer_live_cursor(&doc, Position::new(SourceLine::new(10), 2)),
        Position::new(SourceLine::new(10), 2)
    );
    assert_eq!(
        normalize_buffer_live_cursor(&doc, Position::new(SourceLine::new(12), 3)),
        Position::new(SourceLine::new(12), 3)
    );
}

#[test]
fn test_scan_range_equivalence() {
    let doc_lines: Vec<String> = vec![
        "# Heading 1".to_string(),
        "".to_string(),
        "Paragraph line 1".to_string(),
        "Paragraph line 2 with **bold**".to_string(),
        "".to_string(),
        "```rust".to_string(),
        "fn hello() {}".to_string(),
        "```".to_string(),
        "".to_string(),
        "| Col 1 | Col 2 |".to_string(),
        "| --- | --- |".to_string(),
        "| Val 1 | Val 2 |".to_string(),
        "".to_string(),
        "- [x] Task 1".to_string(),
    ];

    let full_scan = MarkdownScanner::scan_document(&doc_lines);
    assert_eq!(full_scan.len(), doc_lines.len());

    let full_range = MarkdownScanner::scan_range(&doc_lines, 0..doc_lines.len(), false);
    assert_eq!(full_scan, full_range);

    let paragraph_range = MarkdownScanner::scan_range(&doc_lines, 2..4, false);
    assert_eq!(paragraph_range, full_scan[2..4].to_vec());

    let code_content_range = MarkdownScanner::scan_range(&doc_lines, 6..7, true);
    assert_eq!(code_content_range, full_scan[6..7].to_vec());
}

#[test]
fn inline_math_spans_preserve_tex_and_source_ranges() {
    let spans = parse_inline_spans(r"Energy $E = mc^2$ and $$\frac{1}{2}$$.", 4);
    let math_spans: Vec<_> = spans.iter().filter_map(|span| span.math.as_ref()).collect();

    assert_eq!(math_spans.len(), 2);
    assert_eq!(math_spans[0].tex, "E = mc^2");
    assert_eq!(math_spans[0].source, "$E = mc^2$");
    assert!(!math_spans[0].is_display);
    assert_eq!(math_spans[1].tex, r"\frac{1}{2}");
    assert_eq!(math_spans[1].source, r"$$\frac{1}{2}$$");
    assert!(math_spans[1].is_display);
    assert!(math_spans[0].rendered.asset_path.starts_with("math/"));
    assert_eq!(
        spans
            .iter()
            .find(|span| span.math.is_some())
            .unwrap()
            .group_range,
        (11, 21)
    );
}

#[test]
fn display_math_block_spans_keep_the_full_tex_source() {
    let lines = vec![
        "$$".to_string(),
        r"\frac{a}{b} = c".to_string(),
        "$$".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let math = parsed[0]
        .spans
        .iter()
        .find_map(|span| span.math.as_ref())
        .unwrap();

    assert_eq!(math.tex, r"\frac{a}{b} = c");
    assert_eq!(math.source, "$$");
    assert!(math.is_display);
    assert!(
        parsed[2]
            .spans
            .iter()
            .any(|span| span.is_marker() && span.text == "$$")
    );

    let empty_block = vec!["$$".to_string(), "".to_string(), "$$".to_string()];
    let empty_parsed = MarkdownScanner::scan_source(&empty_block);
    assert!(
        empty_parsed[0]
            .spans
            .iter()
            .any(|span| span.is_marker() && span.text == "$$")
    );
    assert!(
        empty_parsed[2]
            .spans
            .iter()
            .any(|span| span.is_marker() && span.text == "$$")
    );
}

#[test]
fn math_block_range_ignores_delimiters_inside_code_fences() {
    let lines = vec![
        "```md".to_string(),
        "$$".to_string(),
        "```".to_string(),
        "$$".to_string(),
        "x".to_string(),
        "$$".to_string(),
    ];
    let projection = QuoteProjection::from_lines(&lines);

    assert_eq!(
        math_block_range_with_projection(&projection, crate::buffer::SourceLine::new(3)),
        Some((
            crate::buffer::SourceLine::new(3),
            crate::buffer::SourceLine::new(5)
        ))
    );
    assert_eq!(
        math_block_range_with_projection(&projection, crate::buffer::SourceLine::new(4)),
        Some((
            crate::buffer::SourceLine::new(3),
            crate::buffer::SourceLine::new(5)
        ))
    );
    assert_eq!(
        math_block_range_with_projection(&projection, crate::buffer::SourceLine::new(1)),
        None
    );
}

#[test]
fn unclosed_math_delimiter_stays_plain_paragraph() {
    let lines = vec![
        "Before".to_string(),
        "$$".to_string(),
        "unfinished formula".to_string(),
    ];
    let full_scan = MarkdownScanner::scan_document(&lines);
    let partial_scan = MarkdownScanner::scan_range(&lines, 2..3, false);

    assert_eq!(full_scan[1].kind, BlockKind::Paragraph);
    assert_eq!(full_scan[1].visible_text(false, 0, false), "$$");
    assert_eq!(full_scan[2].kind, BlockKind::Paragraph);
    assert_eq!(partial_scan, full_scan[2..3]);
}

#[test]
fn test_nested_inline_code_inside_bold() {
    let lines = vec!["2. **创建 `app.js` 文件**:".to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 1);

    let spans = &parsed[0].spans;
    let code_span = spans.iter().find(|s| s.is_code && !s.is_marker());
    assert!(code_span.is_some());
    let code = code_span.unwrap();
    assert_eq!(code.text, "app.js");
    assert!(code.is_bold);

    let code_markers: Vec<&InlineSpan> = spans
        .iter()
        .filter(|s| s.is_code && s.is_marker())
        .collect();
    assert_eq!(code_markers.len(), 2);
}

#[test]
fn test_nested_formatting_combinations() {
    let l1 = vec!["*创建 `app.js` 文件*".to_string()];
    let p1 = MarkdownScanner::scan_source(&l1);
    let code1 = p1[0]
        .spans
        .iter()
        .find(|s| s.is_code && !s.is_marker())
        .unwrap();
    assert_eq!(code1.text, "app.js");
    assert!(code1.is_italic);

    let l2 = vec!["~~删除 `temp.js` 文件~~".to_string()];
    let p2 = MarkdownScanner::scan_source(&l2);
    let code2 = p2[0]
        .spans
        .iter()
        .find(|s| s.is_code && !s.is_marker())
        .unwrap();
    assert_eq!(code2.text, "temp.js");
    assert!(code2.is_strikethrough);

    let l3 = vec!["[查看 `README.md`](https://example.com)".to_string()];
    let p3 = MarkdownScanner::scan_source(&l3);
    let code3 = p3[0]
        .spans
        .iter()
        .find(|s| s.is_code && !s.is_marker())
        .unwrap();
    assert_eq!(code3.text, "README.md");
    assert!(code3.is_link);
    assert_eq!(code3.link_url, Some("https://example.com".to_string()));

    let l4 = vec!["**配置 `foo * bar` 项**".to_string()];
    let p4 = MarkdownScanner::scan_source(&l4);
    let code4 = p4[0]
        .spans
        .iter()
        .find(|s| s.is_code && !s.is_marker())
        .unwrap();
    assert_eq!(code4.text, "foo * bar");
    assert!(code4.is_bold);
}

#[test]
fn test_nested_focus_disclosure() {
    let line = "2. **创建 `app.js` 文件**:";
    let parsed = MarkdownScanner::scan_source(&[line.to_string()]);
    let spans = &parsed[0].spans;

    let bold_open = spans
        .iter()
        .find(|s| s.text == "**" && s.span_range.0 == 3)
        .unwrap();
    let code_open = spans
        .iter()
        .find(|s| s.text == "`" && s.span_range.0 == 8)
        .unwrap();
    let code_close = spans
        .iter()
        .find(|s| s.text == "`" && s.span_range.0 == 15)
        .unwrap();
    let bold_close = spans
        .iter()
        .find(|s| s.text == "**" && s.span_range.0 == 19)
        .unwrap();

    assert!(!bold_open.is_visible(false, 0, false));
    assert!(!code_open.is_visible(false, 0, false));
    assert!(!code_close.is_visible(false, 0, false));
    assert!(!bold_close.is_visible(false, 0, false));

    assert!(bold_open.is_visible(true, 18, false));
    assert!(!code_open.is_visible(true, 18, false));
    assert!(!code_close.is_visible(true, 18, false));
    assert!(bold_close.is_visible(true, 18, false));

    assert!(bold_open.is_visible(true, 12, false));
    assert!(code_open.is_visible(true, 12, false));
    assert!(code_close.is_visible(true, 12, false));
    assert!(bold_close.is_visible(true, 12, false));
}

#[test]
fn test_selection_disclosure_hides_markers_at_group_end() {
    let parsed = MarkdownScanner::scan_source(&["This is **bold** text.".to_string()]);
    let spans = &parsed[0].spans;
    let bold_open = spans
        .iter()
        .find(|span| span.text == "**" && span.span_range.0 == 8)
        .unwrap();

    assert_eq!(bold_open.group_range, (8, 16));
    assert!(bold_open.is_visible(true, 16, false));
    assert!(!bold_open.is_visible_for_selection(true, 16, false, true));
}

#[test]
fn test_block_prefix_parsing() {
    assert_eq!(
        parse_block_prefix("  # Title"),
        Some(ParsedPrefix {
            kind: BlockPrefix::Heading { level: 1 },
            total_len: 4,
            leading_spaces: 2,
        })
    );
    assert_eq!(
        parse_block_prefix("- [X] Done task"),
        Some(ParsedPrefix {
            kind: BlockPrefix::Task {
                checked: true,
                marker: '-'
            },
            total_len: 6,
            leading_spaces: 0,
        })
    );
    assert_eq!(
        parse_block_prefix("  * [ ] Todo"),
        Some(ParsedPrefix {
            kind: BlockPrefix::Task {
                checked: false,
                marker: '*'
            },
            total_len: 8,
            leading_spaces: 2,
        })
    );
    assert_eq!(
        parse_block_prefix("12. Ordered Item"),
        Some(ParsedPrefix {
            kind: BlockPrefix::Ordered { num: 12 },
            total_len: 4,
            leading_spaces: 0,
        })
    );
}

#[test]
fn test_continuation_and_toggle() {
    assert_eq!(
        get_smart_continuation_prefix("  - [X] Task"),
        Some("  - [ ] ".to_string())
    );
    assert_eq!(
        toggle_task_checkbox("- [ ] Task 1"),
        Some("- [x] Task 1".to_string())
    );
    assert_eq!(
        toggle_task_checkbox("- [X] Task 2"),
        Some("- [ ] Task 2".to_string())
    );
    assert_eq!(
        toggle_task_checkbox("  * [x] Task 3"),
        Some("  * [ ] Task 3".to_string())
    );
}

#[test]
fn test_fenced_code_block_wasm_syntax_highlighting_and_incremental_scan() {
    use crate::syntax::registry::register_global_wasm_grammar;
    use crate::syntax::token::SyntaxToken;

    let _syntax_lock = crate::syntax::registry::TEST_GLOBAL_SYNTAX_LOCK.write();
    let wasm_bytes = include_bytes!("../../tests/fixtures/tree-sitter-json.wasm");
    register_global_wasm_grammar("json", wasm_bytes, None)
        .expect("Failed to register JSON WASM grammar");

    let lines = vec![
        "# Config".to_string(),
        "```json".to_string(),
        "{\"port\": 8080,".to_string(),
        " \"enabled\": true}".to_string(),
        "```".to_string(),
    ];

    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 5);
    assert_eq!(parsed[2].kind, BlockKind::CodeBlockContent);
    assert_eq!(parsed[3].kind, BlockKind::CodeBlockContent);

    // Line 2: {"port": 8080,
    assert!(
        parsed[2]
            .spans
            .iter()
            .any(|s| { s.text == "\"port\"" && s.syntax_token == Some(SyntaxToken::Variable) })
    );
    assert!(
        parsed[2]
            .spans
            .iter()
            .any(|s| { s.text == "8080" && s.syntax_token == Some(SyntaxToken::Number) })
    );

    // Line 3:  "enabled": true}
    assert!(
        parsed[3]
            .spans
            .iter()
            .any(|s| { s.text == "\"enabled\"" && s.syntax_token == Some(SyntaxToken::Variable) })
    );
    assert!(
        parsed[3]
            .spans
            .iter()
            .any(|s| { s.text == "true" && s.syntax_token == Some(SyntaxToken::Number) })
    );

    // Incremental scan starting mid-block (initial_in_code_fence = true) must resolve
    // the enclosing ```json fence and preserve multi-line AST context.
    let mid_scan = MarkdownScanner::scan_range(&lines, 3..4, true);
    assert_eq!(mid_scan.len(), 1);
    assert_eq!(mid_scan[0].kind, BlockKind::CodeBlockContent);
    assert_eq!(mid_scan[0].spans, parsed[3].spans);
}

#[test]
fn unclosed_and_large_closed_code_blocks_preserve_windowed_syntax_highlighting() {
    use crate::syntax::registry::register_global_wasm_grammar;
    use crate::syntax::token::SyntaxToken;

    let _syntax_lock = crate::syntax::registry::TEST_GLOBAL_SYNTAX_LOCK.write();
    let wasm_bytes = include_bytes!("../../tests/fixtures/tree-sitter-json.wasm");
    register_global_wasm_grammar("json", wasm_bytes, None)
        .expect("Failed to register JSON WASM grammar");

    let unclosed = vec!["```json".to_string(), "{\"port\": 8080}".to_string()];
    let unclosed_parsed = MarkdownScanner::scan_source(&unclosed);
    assert_eq!(unclosed_parsed[0].kind, BlockKind::Paragraph);
    assert_eq!(unclosed_parsed[1].kind, BlockKind::Paragraph);

    let mut huge_closed = String::from("```json\n[\n");
    for i in 0..1200 {
        huge_closed.push_str(&format!("  {{\"id\": {i}}},\n"));
    }
    huge_closed.push_str("  {\"id\": 1200}\n]\n```");
    let buffer = TextBuffer::from_str(&huge_closed, None);
    let (range, window) = MarkdownScanner::scan_window(&buffer, 1100..1105);
    assert_eq!(range, 1100..1105);
    assert_eq!(window[0].kind, BlockKind::CodeBlockContent);
    assert!(
        window[0]
            .spans
            .iter()
            .any(|s| s.text == "\"id\"" && s.syntax_token == Some(SyntaxToken::Variable))
    );
    assert!(
        window[0]
            .spans
            .iter()
            .any(|s| s.text == "1098" && s.syntax_token == Some(SyntaxToken::Number))
    );
}

#[test]
fn outline_skips_headings_inside_closed_code_blocks_only() {
    let lines = vec![
        "# Top".to_string(),
        "```python".to_string(),
        "# hidden comment".to_string(),
        "```".to_string(),
        "## Real".to_string(),
        "```bash".to_string(),
        "# unclosed heading".to_string(),
    ];
    let items = collect_outline(&lines);
    let titles: Vec<_> = items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, vec!["Top", "Real", "unclosed heading"]);
}

#[test]
fn mermaid_fences_render_valid_diagrams_and_preserve_their_source() {
    let lines = [
        "Before".to_string(),
        "``` Mermaid ".to_string(),
        "flowchart LR".to_string(),
        "    A[Start] --> B[Done]".to_string(),
        "```".to_string(),
        "After".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert!(matches!(
        parsed[1].kind,
        BlockKind::MermaidBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[2].kind, BlockKind::MermaidBlockContent);
    assert_eq!(parsed[3].kind, BlockKind::MermaidBlockContent);
    assert!(matches!(
        parsed[4].kind,
        BlockKind::MermaidBlock {
            is_fence_start: false
        }
    ));
    assert!(parsed[1].spans.iter().any(|span| span.mermaid.is_some()));
    assert_eq!(
        parsed.iter().map(|line| &line.raw_text).collect::<Vec<_>>(),
        lines.iter().collect::<Vec<_>>()
    );
    let mid_scan = MarkdownScanner::scan_range(&lines, 2..3, true);
    assert_eq!(mid_scan[0].kind, BlockKind::MermaidBlockContent);
    assert_eq!(mid_scan[0].spans, parsed[2].spans);

    let buf = TextBuffer::from_str(&lines.join("\n"), None);
    let mermaid = block_at_buffer(&buf, SourceLine::new(2)).unwrap();
    assert_eq!(
        mermaid.kind,
        ProjectedBlockKind::CodeBlock { is_mermaid: true }
    );
    assert_eq!(mermaid.source_range, SourceLine::new(1)..SourceLine::new(5));
}

#[test]
fn invalid_mermaid_and_other_fenced_languages_remain_code_blocks() {
    let lines = [
        "```mermaid".to_string(),
        "not a diagram".to_string(),
        "```".to_string(),
        "```rust".to_string(),
        "fn main() {}".to_string(),
        "```".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert!(matches!(
        parsed[0].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[1].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        parsed[3].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[4].kind, BlockKind::CodeBlockContent);
}

#[test]
fn mermaid_block_range_includes_both_fences_but_excludes_neighboring_lines() {
    let lines = [
        "before".to_string(),
        "```mermaid".to_string(),
        "flowchart TD".to_string(),
        "A --> B".to_string(),
        "```".to_string(),
        "after".to_string(),
    ];
    let projection = QuoteProjection::from_lines(&lines);

    assert_eq!(
        mermaid_block_range_with_projection(&projection, crate::buffer::SourceLine::new(3)),
        Some((
            crate::buffer::SourceLine::new(1),
            crate::buffer::SourceLine::new(4)
        ))
    );
    assert_eq!(
        mermaid_block_range_with_projection(&projection, crate::buffer::SourceLine::new(5)),
        None
    );
}
#[test]
fn quote_projection_reads_source_sequentially_without_random_line_lookups() {
    use crate::buffer::{LineSource, SourceLine};
    use crate::markdown::QuoteProjection;
    use std::borrow::Cow;
    use std::cell::Cell;

    struct SequentialSource {
        lines: Vec<String>,
        lookups: Cell<usize>,
    }

    impl LineSource for SequentialSource {
        fn line_count(&self) -> usize {
            self.lines.len()
        }

        fn source_line(&self, line: SourceLine) -> Cow<'_, str> {
            self.lookups.set(self.lookups.get() + 1);
            Cow::Borrowed(&self.lines[line.index()])
        }

        fn source_lines(&self) -> impl Iterator<Item = Cow<'_, str>> {
            self.lines.iter().map(|line| Cow::Borrowed(line.as_str()))
        }
    }

    let source = SequentialSource {
        lines: [
            "> 引用🙂",
            "```text",
            "> 原样保留",
            "```",
            "> 尾部",
            "```",
            "> 未闭合",
        ]
        .map(String::from)
        .to_vec(),
        lookups: Cell::new(0),
    };
    let projection = QuoteProjection::from_source(&source);
    assert_eq!(
        projection.normalized_lines(),
        [
            "引用🙂",
            "```text",
            "> 原样保留",
            "```",
            "尾部",
            "```",
            "未闭合"
        ]
    );
    assert_eq!(
        projection.quote_prefixes(),
        &[Some(2), None, None, None, Some(2), None, Some(2)]
    );
    assert_eq!(source.lookups.get(), 0);
}

#[test]
fn quote_projection_local_update_reads_only_changed_lines_and_matches_rebuild() {
    use crate::buffer::{EditDelta, LineSource, SourceLine};
    use std::{borrow::Cow, cell::RefCell};

    struct TrackedSource {
        lines: Vec<String>,
        reads: RefCell<Vec<usize>>,
    }
    impl LineSource for TrackedSource {
        fn line_count(&self) -> usize {
            self.lines.len()
        }
        fn source_line(&self, line: SourceLine) -> Cow<'_, str> {
            self.reads.borrow_mut().push(line.index());
            Cow::Borrowed(&self.lines[line.index()])
        }
    }

    let mut source = TrackedSource {
        lines: [
            "before",
            "> quote",
            "```text",
            "> literal",
            "```",
            "> tail",
            "```",
            "> unmatched",
        ]
        .map(String::from)
        .to_vec(),
        reads: RefCell::new(Vec::new()),
    };
    let mut projection = QuoteProjection::from_source(&source);
    for (index, replacement) in [
        (1, "> > 中文🙂"),
        (3, "> literal changed"),
        (5, "plain"),
        (7, "> unmatched changed"),
    ] {
        source.lines[index] = replacement.to_string();
        source.reads.borrow_mut().clear();
        assert!(projection.try_update_source(
            &source,
            EditDelta {
                start_line: SourceLine::new(index),
                old_line_count: 1,
                new_line_count: 1,
            }
        ));
        assert_eq!(*source.reads.borrow(), vec![index]);
        let full = QuoteProjection::from_lines(&source.lines);
        assert_eq!(projection.normalized_lines(), full.normalized_lines());
        assert_eq!(projection.quote_prefixes(), full.quote_prefixes());
    }
}

#[test]
fn quote_projection_rejects_structural_edits_without_partial_changes() {
    use crate::buffer::{EditDelta, SourceLine};
    let original = ["first", "> quote", "```text", "content", "```"].map(String::from);
    let mut projection = QuoteProjection::from_lines(&original);
    let normalized_before = projection.normalized_lines().to_vec();
    for (start, old_count, replacement) in [
        (0, 2, vec!["changed", "```"]),
        (2, 1, vec!["```rust"]),
        (2, 1, vec!["plain"]),
        (1, 1, vec!["one", "two"]),
        (1, 1, vec![]),
    ] {
        let mut edited = original.to_vec();
        edited.splice(
            start..start + old_count,
            replacement.iter().map(|s| s.to_string()),
        );
        assert!(!projection.try_update_source(
            &edited,
            EditDelta {
                start_line: SourceLine::new(start),
                old_line_count: old_count,
                new_line_count: replacement.len(),
            }
        ));
        assert_eq!(projection.normalized_lines(), normalized_before);
        assert_eq!(
            projection.quote_prefixes(),
            &[None, Some(2), None, None, None]
        );
    }
}

#[test]
fn quote_projection_local_updates_match_rebuild_across_fence_and_quote_transitions() {
    use crate::buffer::{EditDelta, SourceLine};
    let variants = [
        "plain",
        "> quote",
        "> > nested",
        "> ```text",
        "```",
        "```rust",
        "",
        "中文🙂",
    ];
    for middle in variants {
        let original = ["before", "```", "> literal", "```", middle, "> tail"].map(String::from);
        for index in 0..original.len() {
            for replacement in variants {
                let mut projection = QuoteProjection::from_lines(&original);
                let before_lines = projection.normalized_lines().to_vec();
                let before_prefixes = projection.quote_prefixes().to_vec();
                let mut edited = original.to_vec();
                edited[index] = replacement.to_string();
                if projection.try_update_source(
                    &edited,
                    EditDelta {
                        start_line: SourceLine::new(index),
                        old_line_count: 1,
                        new_line_count: 1,
                    },
                ) {
                    let full = QuoteProjection::from_lines(&edited);
                    assert_eq!(projection.normalized_lines(), full.normalized_lines());
                    assert_eq!(projection.quote_prefixes(), full.quote_prefixes());
                } else {
                    assert_eq!(projection.normalized_lines(), before_lines);
                    assert_eq!(projection.quote_prefixes(), before_prefixes);
                }
            }
        }
    }
}
#[test]
fn blank_run_terminal_separator_classification_matches_projection() {
    use crate::buffer::SourceLine;

    for prefix in [
        "",
        "body\n",
        "body\n\n",
        "body\n\n\n",
        "\n",
        "\n\n",
        "\n\n\n",
    ] {
        for suffix in ["# heading", "paragraph", "## next"] {
            let source = format!("{prefix}{suffix}");
            let lines: Vec<String> = source.split('\n').map(str::to_owned).collect();
            let block_line = SourceLine::new(lines.len() - 1);
            let expected = if block_line.index() > 0 && lines[block_line.index() - 1].is_empty() {
                is_syntactic_separator(&lines, block_line - 1)
            } else {
                false
            };
            assert_eq!(
                blank_run_before_ends_with_separator(&lines, block_line),
                expected,
                "{source:?}",
            );
        }
    }
}
#[test]
fn code_fence_footer_projects_to_last_editable_line() {
    for text in ["```rust\nx\n```", "```rust\n```", "```rust\nx"] {
        let buf = TextBuffer::from_str(text, None);
        let last = SourceLine::new(buf.line_count() - 1);
        let position = normalize_buffer_live_cursor(&buf, Position::new(last, 0));
        let expected = if text.ends_with("```") {
            last - 1
        } else {
            last
        };
        assert_eq!(position.line, expected, "{text}");
    }
}

#[test]
fn projected_block_unifies_containers_separators_and_normalization() {
    use crate::buffer::{Position, SourceLine, StructureIndex, TextBuffer};

    let doc = [
        "# Title",
        "",
        "Paragraph",
        "```mermaid",
        "graph TD",
        "```",
        "> $$",
        "> x + y",
        "> $$",
        "| H1 | H2 |",
        "| --- | --- |",
        "| A | B |",
        "---",
    ]
    .join("\n");
    let buffer = TextBuffer::from_str(&doc, None);
    let index = StructureIndex::new(&buffer);

    let heading = super::projection::block_at(&buffer, &index, SourceLine::new(0)).unwrap();
    assert_eq!(
        heading.kind,
        super::projection::ProjectedBlockKind::Heading { level: 1 }
    );
    assert!(!heading.is_enclosed_container);
    assert_eq!(heading.editable_min_col(&buffer, SourceLine::new(0)), 2);

    let sep = super::projection::block_at(&buffer, &index, SourceLine::new(1)).unwrap();
    assert_eq!(
        sep.kind,
        super::projection::ProjectedBlockKind::BlankSeparator
    );
    assert!(!sep.is_editable_line(SourceLine::new(1)));

    let mermaid = super::projection::block_at(&buffer, &index, SourceLine::new(4)).unwrap();
    assert_eq!(
        mermaid.kind,
        super::projection::ProjectedBlockKind::CodeBlock { is_mermaid: true }
    );
    assert!(mermaid.is_enclosed_container);
    assert_eq!(mermaid.source_range, SourceLine::new(3)..SourceLine::new(6));
    assert_eq!(
        mermaid.editable_lines,
        SourceLine::new(3)..SourceLine::new(5)
    );
    assert!(!mermaid.is_editable_line(SourceLine::new(5)));
    assert_eq!(
        mermaid.next_intra_block_editable_line(SourceLine::new(4)),
        None
    );
    assert_eq!(mermaid.editable_min_col(&buffer, SourceLine::new(3)), 3);
    assert_eq!(mermaid.editable_min_col(&buffer, SourceLine::new(4)), 0);

    let math = super::projection::block_at(&buffer, &index, SourceLine::new(7)).unwrap();
    assert_eq!(math.kind, super::projection::ProjectedBlockKind::MathBlock);
    assert!(math.is_enclosed_container);
    assert!(!math.is_editable_line(SourceLine::new(6)));
    assert!(math.is_editable_line(SourceLine::new(7)));
    assert!(!math.is_editable_line(SourceLine::new(8)));
    assert_eq!(
        math.next_intra_block_editable_line(SourceLine::new(7)),
        None
    );
    assert_eq!(math.editable_min_col(&buffer, SourceLine::new(7)), 2);

    let table = super::projection::block_at(&buffer, &index, SourceLine::new(11)).unwrap();
    assert_eq!(
        table.kind,
        super::projection::ProjectedBlockKind::Table {
            delimiter_line: SourceLine::new(10),
        }
    );
    assert!(table.is_enclosed_container);
    assert!(!table.is_editable_line(SourceLine::new(10)));
    assert!(table.is_editable_line(SourceLine::new(11)));
    assert_eq!(
        table.next_intra_block_editable_line(SourceLine::new(9)),
        None
    );

    // Cursor normalization across closing fence, math delimiters, and separators.
    assert_eq!(
        super::projection::normalize_live_cursor(
            &buffer,
            &index,
            Position::new(SourceLine::new(5), 0),
        ),
        Position::new(SourceLine::new(4), 8)
    );
    assert_eq!(
        super::projection::normalize_live_cursor(
            &buffer,
            &index,
            Position::new(SourceLine::new(6), 0),
        ),
        Position::new(SourceLine::new(7), 2)
    );
    assert_eq!(
        super::projection::normalize_live_cursor(
            &buffer,
            &index,
            Position::new(SourceLine::new(8), 0),
        ),
        Position::new(SourceLine::new(7), 7)
    );
    assert_eq!(
        super::projection::normalize_live_cursor(
            &buffer,
            &index,
            Position::new(SourceLine::new(1), 0),
        ),
        Position::new(SourceLine::new(0), 2)
    );
    assert_eq!(
        super::projection::adjacent_live_editable_line(&buffer, &index, SourceLine::new(7), true,),
        Some(SourceLine::new(9))
    );
    assert_eq!(
        super::projection::adjacent_live_editable_line(&buffer, &index, SourceLine::new(11), false,),
        Some(SourceLine::new(9))
    );

    // Table delimiter row jumps to header backwards and data row forwards.
    let table = TextBuffer::from_str("| a | b |\n| --- | --- |\n| 1 | 2 |\n$$\n$$\nafter", None);
    let table_index = StructureIndex::new(&table);
    assert_eq!(
        super::projection::adjacent_live_editable_line(
            &table,
            &table_index,
            SourceLine::new(1),
            false
        ),
        Some(SourceLine::new(0))
    );
    assert_eq!(
        super::projection::adjacent_live_editable_line(
            &table,
            &table_index,
            SourceLine::new(1),
            true
        ),
        Some(SourceLine::new(2))
    );
    // Skipping across empty `$$\n$$` math block lands directly outside it.
    assert_eq!(
        super::projection::adjacent_live_editable_line(
            &table,
            &table_index,
            SourceLine::new(2),
            true
        ),
        Some(SourceLine::new(5))
    );
    assert_eq!(
        super::projection::adjacent_live_editable_line(
            &table,
            &table_index,
            SourceLine::new(5),
            false
        ),
        Some(SourceLine::new(2))
    );
}

#[test]
fn live_buffer_delete_forward_respects_container_boundaries_and_merges_inside() {
    use crate::buffer::{Position, SourceLine, TextBuffer};

    // Code block: opener header and last body line do not pull adjacent lines,
    // while interior body lines still merge on forward Delete.
    let code_doc = "```rust\nline1\nline2\n```\nafter";
    for (row, col, expected) in [
        (0, 7, code_doc),
        (2, 5, code_doc),
        (1, 5, "```rust\nline1line2\n```\nafter"),
    ] {
        let mut live = TextBuffer::from_str(code_doc, None);
        live.set_cursor(Position::new(SourceLine::new(row), col));
        LiveBuffer::new(&mut live).delete_forward();
        assert_eq!(
            live.to_string_normalized(),
            expected,
            "code delete at ({row}, {col})"
        );
    }

    // Source mode performs raw forward-Delete even across closing fence lines.
    let mut source = TextBuffer::from_str(code_doc, None);
    source.set_cursor(Position::new(SourceLine::new(2), 5));
    source.delete_forward();
    assert_eq!(
        source.to_string_normalized(),
        "```rust\nline1\nline2```\nafter"
    );
    source.undo();
    assert_eq!(source.to_string_normalized(), code_doc);

    // Mermaid fence and Table boundaries are enclosed containers too.
    let mermaid_doc = "```mermaid\nA --> B\n```\nafter";
    let mut mermaid = TextBuffer::from_str(mermaid_doc, None);
    mermaid.set_cursor(Position::new(SourceLine::new(1), 7));
    LiveBuffer::new(&mut mermaid).delete_forward();
    assert_eq!(mermaid.to_string_normalized(), mermaid_doc);

    let table_doc = "| H1 | H2 |\n| --- | --- |\n| A | B |\nafter";
    for (row, col) in [(0, 11), (2, 9)] {
        let mut table = TextBuffer::from_str(table_doc, None);
        table.set_cursor(Position::new(SourceLine::new(row), col));
        LiveBuffer::new(&mut table).delete_forward();
        assert_eq!(
            table.to_string_normalized(),
            table_doc,
            "table delete at ({row}, {col})"
        );
    }
}

#[test]
fn live_buffer_handles_block_degeneration_math_and_single_undo() {
    use crate::buffer::{Position, SourceLine, TextBuffer};

    // Heading prefix backspace degenerates into paragraph and restores in one undo step.
    let mut heading = TextBuffer::from_str("## Title", None);
    heading.set_cursor(Position::new(SourceLine::new(0), 3));
    LiveBuffer::new(&mut heading).backspace();
    assert_eq!(heading.to_string_normalized(), "Title");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(0), 0));
    heading.undo();
    assert_eq!(heading.to_string_normalized(), "## Title");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(0), 3));

    // List item with adjacent item splits out as an isolated paragraph in one undo step.
    let mut list = TextBuffer::from_str("- one\n- two\n- three", None);
    list.set_cursor(Position::new(SourceLine::new(1), 2));
    LiveBuffer::new(&mut list).backspace();
    assert_eq!(list.to_string_normalized(), "- one\n\ntwo\n\n- three");
    list.undo();
    assert_eq!(list.to_string_normalized(), "- one\n- two\n- three");

    // Quoted display math protects delimiters on Backspace and last content line on Delete.
    let math_doc = "> > $$\n> > x\n> > $$\nafter";
    let mut math = TextBuffer::from_str(math_doc, None);
    math.set_cursor(Position::new(SourceLine::new(1), 5));
    LiveBuffer::new(&mut math).delete_forward();
    assert_eq!(math.to_string_normalized(), math_doc);
    math.set_cursor(Position::new(SourceLine::new(3), 0));
    LiveBuffer::new(&mut math).backspace();
    assert_eq!(math.to_string_normalized(), math_doc);
}

#[test]
fn live_buffer_large_document_editing_and_navigation_zero_materializations() {
    use crate::buffer::{Position, SourceLine, TextBuffer};

    let mut lines: Vec<String> = (0..5_000)
        .map(|i| match i % 6 {
            0 => format!("## Heading {i}"),
            1 => String::new(),
            2 => "```rust".to_string(),
            3 => format!("let item_{i} = {i};"),
            4 => "```".to_string(),
            _ => format!("Paragraph {i}"),
        })
        .collect();
    let table_row = lines.len();
    lines.extend([
        "| C1 | C2 |".to_string(),
        "| --- | --- |".to_string(),
        "| v1 | v2 |".to_string(),
    ]);
    let mut buffer = TextBuffer::from_str(&lines.join("\n"), None);
    let scans = crate::markdown::scanner::FULL_FENCE_SCANS.get();
    let mat = buffer.full_line_materializations();

    buffer.set_cursor(Position::new(SourceLine::new(0), 3));
    {
        let mut live = LiveBuffer::new(&mut buffer);
        live.move_down(false);
        live.move_right(false);
        live.move_left(false);
        live.move_to_line_start(false);
        live.insert_newline();
        live.backspace();
    }

    buffer.set_cursor(Position::new(SourceLine::new(3), 15));
    LiveBuffer::new(&mut buffer).delete_forward();
    LiveBuffer::new(&mut buffer).insert_line_below_block();

    buffer.set_cursor(Position::new(SourceLine::new(table_row + 2), 3));
    assert!(LiveBuffer::new(&mut buffer).table_tab_forward());
    assert!(LiveBuffer::new(&mut buffer).table_enter_next_row());

    assert_eq!(crate::markdown::scanner::FULL_FENCE_SCANS.get(), scans);
    assert_eq!(buffer.full_line_materializations(), mat);
}

#[test]
fn live_preview_requires_enter_or_closing_fence_to_enter_math_and_code_blocks() {
    let mut math = TextBuffer::from_str("$$\n# still heading\n> still quote", None);
    let (_, before_enter) = MarkdownScanner::scan_window(&math, 0..math.line_count());
    assert_eq!(before_enter[0].kind, BlockKind::Paragraph);
    assert_eq!(before_enter[1].kind, BlockKind::Heading { level: 1 });
    assert!(before_enter[2].quote.is_some());

    math = TextBuffer::from_str("$$", None);
    let (_, just_opener) = MarkdownScanner::scan_window(&math, 0..math.line_count());
    assert_eq!(just_opener[0].kind, BlockKind::Paragraph);
    math.set_cursor(Position::new(SourceLine::new(0), 2));
    LiveBuffer::new(&mut math).insert_newline();
    assert_eq!(math.to_string_normalized(), "$$\n\n$$\n");
    assert_eq!(math.cursor_pos(), Position::new(SourceLine::new(1), 0));
    let (_, after_enter) = MarkdownScanner::scan_window(&math, 0..math.line_count());
    assert!(matches!(
        after_enter[0].kind,
        BlockKind::MathBlock { is_start: true }
    ));
    assert_eq!(after_enter[1].kind, BlockKind::MathBlockContent);
    assert!(matches!(
        after_enter[2].kind,
        BlockKind::MathBlock { is_start: false }
    ));

    let mut code = TextBuffer::from_str("```rust\n# still heading", None);
    let (_, unclosed_code) = MarkdownScanner::scan_window(&code, 0..code.line_count());
    assert_eq!(unclosed_code[0].kind, BlockKind::Paragraph);
    assert_eq!(unclosed_code[1].kind, BlockKind::Heading { level: 1 });

    code = TextBuffer::from_str("```rust", None);
    code.set_cursor(Position::new(SourceLine::new(0), 7));
    LiveBuffer::new(&mut code).insert_newline();
    assert_eq!(code.to_string_normalized(), "```rust\n\n```\n");
    assert_eq!(code.cursor_pos(), Position::new(SourceLine::new(1), 0));
    let (_, closed_code) = MarkdownScanner::scan_window(&code, 0..code.line_count());
    assert!(matches!(
        closed_code[0].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(closed_code[1].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        closed_code[2].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));
}

#[test]
fn quoted_table_cells_and_projection_preserve_quote_prefix_offsets() {
    let lines = vec![
        "> | a | b |".to_string(),
        "> | --- | --- |".to_string(),
        "> | **c** | d |".to_string(),
    ];
    let buffer = TextBuffer::from_str(&lines.join("\n"), None);
    let parsed = MarkdownScanner::scan_source(&lines);

    let BlockKind::Table { cells, .. } = &parsed[2].kind else {
        panic!("expected quoted table row");
    };
    assert_eq!(cells.len(), 2);
    // `> | **c** | d |`: `**c**` starts at char col 4 (`> | `), ends at 9; `d` is at 12..13.
    assert_eq!(cells[0].col_range, (4, 9));
    assert_eq!(cells[1].col_range, (12, 13));
    let bold = cells[0].spans.iter().find(|s| s.text == "c").unwrap();
    assert!(bold.is_bold);
    assert_eq!(bold.span_range, (6, 7));
    assert_eq!(bold.group_range, (4, 9));

    let block = block_at_buffer(&buffer, SourceLine::new(2)).unwrap();
    assert_eq!(
        block.kind,
        ProjectedBlockKind::Table {
            delimiter_line: SourceLine::new(1),
        }
    );
    assert_eq!(block.editable_min_col(&buffer, SourceLine::new(2)), 4);
}

#[test]
fn table_cells_preserve_pipes_inside_inline_code() {
    let lines = vec![
        "| Code | Desc |".to_string(),
        "| --- | --- |".to_string(),
        "| `a | b` | c |".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let BlockKind::Table { cells, .. } = &parsed[2].kind else {
        panic!("expected table row");
    };
    assert_eq!(cells.len(), 2);
    assert_eq!(cells[0].raw_content, "`a | b`");
    assert_eq!(cells[1].raw_content, "c");
}

#[test]
fn multi_image_or_trailing_text_is_not_classified_as_standalone_image() {
    let lines = vec![
        "![a](1.png) text ![b](2.png)".to_string(),
        "![a](1.png) (note)".to_string(),
        "![alt](https://example.com/a_(1).png)".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed[0].kind, BlockKind::Paragraph);
    assert_eq!(parsed[1].kind, BlockKind::Paragraph);
    assert!(matches!(
        &parsed[2].kind,
        BlockKind::Image { alt, url } if alt == "alt" && url == "https://example.com/a_(1).png"
    ));
}

#[test]
fn indented_code_fence_preserves_full_source_char_columns() {
    let lines = vec![
        "  ```rust".to_string(),
        "  let x = 1;".to_string(),
        "  ```".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed[0].visible_text(true, 0, true), "  ```rust");
    assert_eq!(parsed[0].spans[0].span_range, (0, 5));
    assert_eq!(parsed[0].spans[1].span_range, (5, 9));
}

#[test]
fn insert_image_blocks_inserts_independent_paragraphs_and_supports_undo() {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use crate::markdown::{ImageInsertionTarget, insert_image_blocks, resolve_paste_image_target};

    // 1. Empty document
    let mut empty = TextBuffer::from_str("", None);
    let img1 = "![a](assets/a.png)".to_string();
    let target = resolve_paste_image_target(&empty);
    insert_image_blocks(&mut empty, target, &[img1.clone()]);
    assert_eq!(empty.to_string_normalized(), "![a](assets/a.png)");
    assert_eq!(
        empty.cursor_pos(),
        Position::new(SourceLine::new(0), img1.chars().count())
    );

    // 2. Cursor in the middle of a paragraph places image below without splitting text
    let mut mid_para = TextBuffer::from_str("Hello world\nNext line", None);
    mid_para.set_cursor(Position::new(SourceLine::new(0), 5));
    let target = resolve_paste_image_target(&mid_para);
    insert_image_blocks(&mut mid_para, target, &[img1.clone()]);
    assert_eq!(
        mid_para.to_string_normalized(),
        "Hello world\n\n![a](assets/a.png)\n\nNext line"
    );
    assert_eq!(
        mid_para.cursor_pos(),
        Position::new(SourceLine::new(2), img1.chars().count())
    );
    mid_para.undo();
    assert_eq!(mid_para.to_string_normalized(), "Hello world\nNext line");

    // 3. Cursor inside code block escapes below the closing fence
    let mut code = TextBuffer::from_str("```rust\nlet x = 1;\n```\nAfter", None);
    code.set_cursor(Position::new(SourceLine::new(1), 4));
    let target = resolve_paste_image_target(&code);
    insert_image_blocks(&mut code, target, &[img1.clone()]);
    assert_eq!(
        code.to_string_normalized(),
        "```rust\nlet x = 1;\n```\n\n![a](assets/a.png)\n\nAfter"
    );

    // 4. Multiple images inserted at top boundary are separated by blank lines
    let mut top = TextBuffer::from_str("First", None);
    let img2 = "![b](assets/b.png)".to_string();
    insert_image_blocks(
        &mut top,
        ImageInsertionTarget::AtBoundary(0),
        &[img1.clone(), img2.clone()],
    );
    assert_eq!(
        top.to_string_normalized(),
        "![a](assets/a.png)\n\n![b](assets/b.png)\n\nFirst"
    );

    // 5. Replacing an empty editable paragraph line
    let mut blank_mid = TextBuffer::from_str("Above\n\n\nBelow", None);
    blank_mid.set_cursor(Position::new(SourceLine::new(2), 0));
    let target = resolve_paste_image_target(&blank_mid);
    insert_image_blocks(&mut blank_mid, target, &[img1]);
    assert_eq!(
        blank_mid.to_string_normalized(),
        "Above\n\n![a](assets/a.png)\n\nBelow"
    );
}

#[test]
fn backslash_escapes_all_commonmark_ascii_punctuation() {
    let puncts = r##"!"#$%&'()*+,-./:;<=>?@[\]^_`{|}~"##;
    assert_eq!(puncts.len(), 32);

    for ch in puncts.chars() {
        let input = format!("\\{ch}");
        let spans = parse_inline_spans(&input, 0);
        assert_eq!(spans.len(), 2, "expected 2 spans for {input:?}: {spans:?}");
        assert_eq!(spans[0].text, "\\");
        assert_eq!(spans[0].marker, Some(MarkerKind::Escape));
        assert_eq!(spans[0].group_range, (0, 2));
        assert_eq!(spans[0].span_range, (0, 1));

        assert_eq!(spans[1].text, ch.to_string());
        assert_eq!(spans[1].marker, None);
        assert_eq!(spans[1].group_range, (0, 2));
        assert_eq!(spans[1].span_range, (1, 2));
    }
}

#[test]
fn backslash_escapes_citations_and_preserves_non_punctuation() {
    let citation = r"图谱\[16,46]、图谱\[47\]";
    let spans = parse_inline_spans(citation, 0);
    let visible: String = spans
        .iter()
        .filter(|s| !s.is_marker())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(visible, "图谱[16,46]、图谱[47]");

    let literal = r"\a 和 \中 和 \ ";
    let literal_spans = parse_inline_spans(literal, 0);
    assert!(literal_spans.iter().all(|s| !s.is_marker()));
    let literal_text: String = literal_spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(literal_text, literal);

    let trailing = r"end\";
    let trailing_spans = parse_inline_spans(trailing, 0);
    assert!(trailing_spans.iter().all(|s| !s.is_marker()));
    let trailing_text: String = trailing_spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(trailing_text, trailing);
}

#[test]
fn backslash_escapes_interact_cleanly_with_code_math_emphasis_links_and_blocks() {
    let visible_text = |input: &str| -> String {
        parse_inline_spans(input, 0)
            .into_iter()
            .filter(|s| !s.is_marker())
            .map(|s| s.text)
            .collect()
    };

    // Escaped backticks do not open code spans; inside code spans backslashes are literal.
    let escaped_ticks = parse_inline_spans(r"\`not code\`", 0);
    assert!(escaped_ticks.iter().all(|s| !s.is_code));
    assert_eq!(visible_text(r"\`not code\`"), "`not code`");

    let code_with_slash = parse_inline_spans(r"`\[raw\`", 0);
    let code_span = code_with_slash
        .iter()
        .find(|s| s.is_code && !s.is_marker())
        .expect("code span should preserve literal backslashes");
    assert_eq!(code_span.text, r"\[raw\");

    let slash_before_code = parse_inline_spans(r"\\`code`", 0);
    assert!(
        slash_before_code
            .iter()
            .any(|s| s.is_code && s.text == "code")
    );
    assert_eq!(visible_text(r"\\`code`"), r"\code");

    // Escaped dollars do not open math; even backslashes before `$` still allow math.
    let escaped_dollars = parse_inline_spans(r"\$100 + \$200", 0);
    assert!(escaped_dollars.iter().all(|s| s.math.is_none()));
    assert_eq!(visible_text(r"\$100 + \$200"), "$100 + $200");

    let slash_before_math = parse_inline_spans(r"\\$x$", 0);
    assert!(slash_before_math.iter().any(|s| s.math.is_some()));

    let math_with_tex = parse_inline_spans(r"$\alpha + \beta$", 0);
    assert!(math_with_tex.iter().all(|s| !s.is_escape_marker()));

    // Escaped emphasis markers do not open/close emphasis.
    let no_italic = parse_inline_spans(r"\*not italic\*", 0);
    assert!(no_italic.iter().all(|s| !s.is_italic));
    assert_eq!(visible_text(r"\*not italic\*"), "*not italic*");

    let italic_inner = parse_inline_spans(r"*foo \*bar\* baz*", 0);
    assert!(
        italic_inner
            .iter()
            .filter(|s| !s.is_marker())
            .all(|s| s.is_italic)
    );
    assert_eq!(visible_text(r"*foo \*bar\* baz*"), "foo *bar* baz");

    let italic_trailing_escaped = parse_inline_spans(r"*foo \**", 0);
    assert!(
        italic_trailing_escaped
            .iter()
            .filter(|s| !s.is_marker())
            .all(|s| s.is_italic)
    );
    assert_eq!(visible_text(r"*foo \**"), "foo *");

    let bold_trailing_escaped = parse_inline_spans(r"**foo \***", 0);
    assert!(
        bold_trailing_escaped
            .iter()
            .filter(|s| !s.is_marker())
            .all(|s| s.is_bold)
    );
    assert_eq!(visible_text(r"**foo \***"), "foo *");

    let italic_escaped_slash = parse_inline_spans(r"*foo \\*", 0);
    assert!(
        italic_escaped_slash
            .iter()
            .filter(|s| !s.is_marker())
            .all(|s| s.is_italic)
    );
    assert_eq!(visible_text(r"*foo \\*"), r"foo \");

    // Links with escaped brackets in text and escaped parens in destination.
    let link_input = r"[ref \[1\]](https://example.com/a\)b)";
    let link_spans = parse_inline_spans(link_input, 0);
    let total_chars = link_input.chars().count();
    assert!(
        link_spans
            .iter()
            .any(|s| s.marker == Some(MarkerKind::Link))
    );
    assert!(
        link_spans
            .iter()
            .any(|s| s.marker == Some(MarkerKind::Escape))
    );
    for span in &link_spans {
        assert!(span.is_link);
        assert_eq!(span.link_url.as_deref(), Some("https://example.com/a)b"));
        assert_eq!(span.link_range, Some((0, total_chars)));
    }
    assert_eq!(visible_text(link_input), "ref [1]");

    // Escaped image prefix vs escaped bracket after `!`.
    let escaped_bang = parse_inline_spans(r"\![alt](https://example.com)", 0);
    assert!(escaped_bang.iter().any(|s| s.is_link && !s.is_image));
    assert_eq!(visible_text(r"\![alt](https://example.com)"), "!alt");

    let escaped_img_bracket = parse_inline_spans(r"!\[alt](https://example.com)", 0);
    assert!(
        escaped_img_bracket
            .iter()
            .all(|s| !s.is_image && !s.is_link)
    );
    assert_eq!(
        visible_text(r"!\[alt](https://example.com)"),
        "![alt](https://example.com)"
    );

    // Escaped autolink `<` stays plain text.
    let escaped_auto = parse_inline_spans(r"\<https://example.com>", 0);
    assert!(escaped_auto.iter().all(|s| !s.is_link));
    assert_eq!(
        visible_text(r"\<https://example.com>"),
        "<https://example.com>"
    );

    // Block-level markers preceded by backslash become ordinary paragraphs with unescaped text.
    let blocks: Vec<String> = [
        r"\# Heading",
        r"\> Quote",
        r"\- Bullet",
        r"1\. Item",
        r"\---",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let parsed = MarkdownScanner::scan_source(&blocks);
    for (line, expected) in
        parsed
            .iter()
            .zip(["# Heading", "> Quote", "- Bullet", "1. Item", "---"])
    {
        assert_eq!(line.kind, BlockKind::Paragraph);
        assert_eq!(line.visible_text(false, 0, false), expected);
    }
}

#[test]
fn backslash_escape_disclosure_and_selection_boundary() {
    // Raw: 图(0) 谱(1) \(2) [(3) 1(4) 6(5) ](6)
    let spans = parse_inline_spans(r"图谱\[16]", 0);
    let slash = spans
        .iter()
        .find(|s| s.marker == Some(MarkerKind::Escape))
        .expect("escape marker span must exist");
    assert_eq!(slash.span_range, (2, 3));
    assert_eq!(slash.group_range, (2, 4));

    assert!(!slash.is_visible(false, 2, false));
    assert!(!slash.is_visible(true, 1, false));
    assert!(slash.is_visible(true, 2, false));
    assert!(slash.is_visible(true, 3, false));
    assert!(slash.is_visible(true, 4, false));
    assert!(!slash.is_visible(true, 5, false));

    // Selection disclosure uses half-open [2, 4) so dragging rightward from col 4 doesn't pop open `\`.
    assert!(!slash.is_visible_for_selection(true, 4, false, true));
    assert!(slash.is_visible_for_selection(true, 3, false, true));
    assert!(slash.is_visible(false, 0, true));
}

#[test]
fn table_split_raw_cells_preserves_escaped_trailing_pipe() {
    use super::table::{parse_table_row_cells, split_raw_cells};

    assert_eq!(split_raw_cells(r"| a | b \|"), vec![" a ", r" b \|"]);
    assert_eq!(split_raw_cells(r"| a | b \\|"), vec![" a ", r" b \\"]);
    assert_eq!(split_raw_cells(r"| a \| b | c |"), vec![r" a \| b ", " c "]);

    let cells = parse_table_row_cells(r"| a | b \|");
    assert_eq!(cells.len(), 2);
    let cell_visible: String = cells[1]
        .spans
        .iter()
        .filter(|s| !s.is_marker())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(cell_visible, "b |");
}

#[test]
fn contextual_bare_quote_continues_blockquote_without_triggering_standalone() {
    // 1. Standalone bare `>` and blank-separated bare `>` must NOT become quotes.
    let standalone: Vec<String> = [">", ">text", "", "> a", "", ">", "", "> b"]
        .into_iter()
        .map(String::from)
        .collect();
    let parsed_standalone = MarkdownScanner::scan_source(&standalone);
    assert!(parsed_standalone[0].quote.is_none());
    assert!(parsed_standalone[1].quote.is_none());
    assert!(parsed_standalone[3].quote.is_some());
    assert!(parsed_standalone[5].quote.is_none());
    assert!(parsed_standalone[7].quote.is_some());

    // 2. Contextual bare `>` lines merge adjacent quote lines into a single continuous blockquote.
    let doc = "> first\n>\n>\n> second";
    let buffer = TextBuffer::from_str(doc, None);
    let parsed = MarkdownScanner::scan_source(&buffer);
    assert_eq!(parsed.len(), 4);
    assert_eq!(
        parsed[0].quote,
        Some(QuoteContext {
            depth: 1,
            content_indent: 0,
            is_start: true,
            is_end: false,
        })
    );
    for row in &parsed[1..3] {
        assert_eq!(
            row.quote,
            Some(QuoteContext {
                depth: 1,
                content_indent: 0,
                is_start: false,
                is_end: false,
            })
        );
        assert_eq!(row.syntax_prefix_len(), 1);
        assert_eq!(row.visible_text(false, 0, false), "");
        assert_eq!(row.visible_text(true, 1, false), "");
    }
    assert_eq!(
        parsed[3].quote,
        Some(QuoteContext {
            depth: 1,
            content_indent: 0,
            is_start: false,
            is_end: true,
        })
    );
    // Windowed scans match full-document scan.
    for row in 0..buffer.line_count() {
        let (range, windowed) = MarkdownScanner::scan_window(&buffer, row..row + 1);
        assert_eq!(windowed, parsed[range]);
    }

    // 3. Nested bare quote lines (`> >` and `>>`) inherit depth 2 in quote context,
    //    while standalone `> >` keeps depth 1 with literal `>`.
    let nested = "> > inner 1\n> >\n>>\n> > inner 2";
    let nested_buf = TextBuffer::from_str(nested, None);
    let parsed_nested = MarkdownScanner::scan_source(&nested_buf);
    assert_eq!(parsed_nested[1].quote.map(|q| q.depth), Some(2));
    assert_eq!(parsed_nested[1].syntax_prefix_len(), 3);
    assert_eq!(parsed_nested[1].visible_text(false, 0, false), "");
    assert_eq!(parsed_nested[2].quote.map(|q| q.depth), Some(2));
    assert_eq!(parsed_nested[2].syntax_prefix_len(), 2);
    assert_eq!(parsed_nested[2].visible_text(false, 0, false), "");

    let standalone_nested = MarkdownScanner::scan_source(&["> >".to_string()]);
    assert_eq!(standalone_nested[0].quote.map(|q| q.depth), Some(1));
    assert_eq!(standalone_nested[0].syntax_prefix_len(), 2);
    assert_eq!(standalone_nested[0].visible_text(false, 0, false), ">");

    // 4. Quoted code fence containing bare `>` keeps it inside the quote as an empty code line.
    let quoted_code = "> ```\n>\n> ```";
    let quoted_code_buf = TextBuffer::from_str(quoted_code, None);
    let parsed_code = MarkdownScanner::scan_source(&quoted_code_buf);
    assert_eq!(parsed_code[1].kind, BlockKind::CodeBlockContent);
    assert_eq!(parsed_code[1].quote.map(|q| q.depth), Some(1));
    assert_eq!(parsed_code[1].visible_text(false, 0, false), "");
}

#[test]
fn live_buffer_navigation_and_editing_on_contextual_bare_quote_line() {
    // A single contextual bare `>` between two quoted paragraphs is a collapsed
    // BlankSeparator inside the depth-1 quote container — skipped by navigation.
    let mut sep_buf = TextBuffer::from_str("> first\n>\n> second", None);
    let sep_block = block_at_buffer(&sep_buf, SourceLine::new(1)).expect("line 1 block");
    assert_eq!(sep_block.kind, ProjectedBlockKind::BlankSeparator);
    assert_eq!(sep_block.quote_depth, 1);
    assert!(!sep_block.is_editable_line(SourceLine::new(1)));

    sep_buf.set_cursor(Position::new(SourceLine::new(2), 4));
    LiveBuffer::new(&mut sep_buf).move_up(false);
    assert_eq!(sep_buf.cursor_pos(), Position::new(SourceLine::new(0), 4));

    sep_buf.set_cursor(Position::new(SourceLine::new(0), 7));
    LiveBuffer::new(&mut sep_buf).move_right(false);
    assert_eq!(sep_buf.cursor_pos(), Position::new(SourceLine::new(2), 2));
    LiveBuffer::new(&mut sep_buf).move_left(false);
    assert_eq!(sep_buf.cursor_pos(), Position::new(SourceLine::new(0), 7));

    // Two consecutive bare `>` lines after content reveal one editable empty
    // quoted paragraph on line 2 (mirroring `first\n\n\nsecond` at top level).
    let mut buffer = TextBuffer::from_str("> first\n>\n>\n> second", None);
    let editable_block = block_at_buffer(&buffer, SourceLine::new(2)).expect("line 2 block");
    assert_eq!(editable_block.kind, ProjectedBlockKind::Paragraph);
    assert_eq!(editable_block.quote_depth, 1);
    assert_eq!(
        editable_block.editable_min_col(&buffer, SourceLine::new(2)),
        1
    );

    // Moving right from end of line 0 skips separator line 1 and lands after hidden `>` on line 2.
    buffer.set_cursor(Position::new(SourceLine::new(0), 7));
    LiveBuffer::new(&mut buffer).move_right(false);
    assert_eq!(buffer.cursor_pos(), Position::new(SourceLine::new(2), 1));
    assert!(needs_quote_separator_space(&buffer, "a"));
    assert!(!needs_quote_separator_space(&buffer, " "));

    // Moving left from col 1 skips separator line 1 back to end of line 0.
    LiveBuffer::new(&mut buffer).move_left(false);
    assert_eq!(buffer.cursor_pos(), Position::new(SourceLine::new(0), 7));

    // Enter on an empty quoted paragraph creates another empty quoted paragraph
    // with spaced `> ` source lines (never exiting the blockquote).
    let mut enter_buf = TextBuffer::from_str("> first\n>\n>", None);
    enter_buf.set_cursor(Position::new(SourceLine::new(2), 1));
    LiveBuffer::new(&mut enter_buf).insert_newline();
    assert_eq!(enter_buf.to_string_normalized(), "> first\n>\n>\n> \n> ");
    assert_eq!(enter_buf.cursor_pos(), Position::new(SourceLine::new(4), 2));

    // Backspace on the editable empty quoted paragraph strips one quote layer and
    // cleanly absorbs the adjacent depth-1 separator into a depth-0 separator.
    let mut bs_buf = TextBuffer::from_str("> first\n>\n>\n> second", None);
    bs_buf.set_cursor(Position::new(SourceLine::new(2), 1));
    LiveBuffer::new(&mut bs_buf).backspace();
    assert_eq!(bs_buf.to_string_normalized(), "> first\n\n\n\n> second");
    assert_eq!(bs_buf.cursor_pos(), Position::new(SourceLine::new(2), 0));

    // Standalone bare `>` does NOT trigger quote separator space or quote-wrapped Enter.
    let mut solo = TextBuffer::from_str(">", None);
    solo.set_cursor(Position::new(SourceLine::new(0), 1));
    assert!(!needs_quote_separator_space(&solo, "a"));
    LiveBuffer::new(&mut solo).insert_newline();
    assert_eq!(solo.to_string_normalized(), ">\n\n");
}

#[test]
fn blockquote_container_blank_separators_isolate_depths() {
    // Single empty quote line (`>` or `> `) between paragraphs is a depth-1 BlankSeparator.
    for doc in ["> aa\n>\n> bb", "> aa\n> \n> bb"] {
        let buf = TextBuffer::from_str(doc, None);
        let sep = block_at_buffer(&buf, SourceLine::new(1)).unwrap();
        assert_eq!(sep.kind, ProjectedBlockKind::BlankSeparator, "{doc:?}");
        assert_eq!(sep.quote_depth, 1, "{doc:?}");
        assert!(!sep.is_editable_line(SourceLine::new(1)), "{doc:?}");
    }

    // Two consecutive empty quote lines after content reveal one editable empty quoted paragraph.
    let two_blank = TextBuffer::from_str("> aa\n> \n> \n> bb", None);
    assert_eq!(
        block_at_buffer(&two_blank, SourceLine::new(1))
            .unwrap()
            .kind,
        ProjectedBlockKind::BlankSeparator
    );
    let empty_para = block_at_buffer(&two_blank, SourceLine::new(2)).unwrap();
    assert_eq!(empty_para.kind, ProjectedBlockKind::Paragraph);
    assert_eq!(empty_para.quote_depth, 1);

    // Depth transition isolates blank runs: trailing `> ` (depth 1) and following `` (depth 0)
    // are each their own container's separator.
    let transition_out = TextBuffer::from_str("> aa\n> \n\nbb", None);
    let q_sep = block_at_buffer(&transition_out, SourceLine::new(1)).unwrap();
    let root_sep = block_at_buffer(&transition_out, SourceLine::new(2)).unwrap();
    assert_eq!(q_sep.kind, ProjectedBlockKind::BlankSeparator);
    assert_eq!(q_sep.quote_depth, 1);
    assert_eq!(root_sep.kind, ProjectedBlockKind::BlankSeparator);
    assert_eq!(root_sep.quote_depth, 0);

    // Entering a quote with a leading empty quote line starts the depth-1 container fresh,
    // so line 2 (`> `) is an editable empty quoted paragraph rather than a separator.
    let transition_in = TextBuffer::from_str("aa\n\n> \n> bb", None);
    assert_eq!(
        block_at_buffer(&transition_in, SourceLine::new(1))
            .unwrap()
            .kind,
        ProjectedBlockKind::BlankSeparator
    );
    let fresh_quote_empty = block_at_buffer(&transition_in, SourceLine::new(2)).unwrap();
    assert_eq!(fresh_quote_empty.kind, ProjectedBlockKind::Paragraph);
    assert_eq!(fresh_quote_empty.quote_depth, 1);

    // Nested depth-2 blank line after depth-2 content is a depth-2 BlankSeparator.
    let nested = TextBuffer::from_str("> > aa\n> > \n> bb", None);
    let nested_sep = block_at_buffer(&nested, SourceLine::new(1)).unwrap();
    assert_eq!(nested_sep.kind, ProjectedBlockKind::BlankSeparator);
    assert_eq!(nested_sep.quote_depth, 2);
}

#[test]
fn blockquote_enter_mirrors_top_level_and_never_exits_quote() {
    // Paragraph + Enter produces spaced `> ` separator and new quoted paragraph.
    let mut para = TextBuffer::from_str("> aa", None);
    para.set_cursor(Position::new(SourceLine::new(0), 4));
    LiveBuffer::new(&mut para).insert_newline();
    assert_eq!(para.to_string_normalized(), "> aa\n> \n> ");
    assert_eq!(para.cursor_pos(), Position::new(SourceLine::new(2), 2));

    // Empty quoted paragraph + Enter creates another empty quoted paragraph (does not exit quote).
    LiveBuffer::new(&mut para).insert_newline();
    assert_eq!(para.to_string_normalized(), "> aa\n> \n> \n> \n> ");
    assert_eq!(para.cursor_pos(), Position::new(SourceLine::new(4), 2));

    // Leading empty quoted paragraph at line 0 + Enter mirrors top-level `""` + Enter.
    let mut empty_top = TextBuffer::from_str("> ", None);
    empty_top.set_cursor(Position::new(SourceLine::new(0), 2));
    LiveBuffer::new(&mut empty_top).insert_newline();
    assert_eq!(empty_top.to_string_normalized(), "> \n> \n> ");
    assert_eq!(empty_top.cursor_pos(), Position::new(SourceLine::new(2), 2));

    // Inner list continuation and empty-list exit stay inside the blockquote.
    let mut list = TextBuffer::from_str("> - item", None);
    list.set_cursor(Position::new(SourceLine::new(0), 8));
    LiveBuffer::new(&mut list).insert_newline();
    assert_eq!(list.to_string_normalized(), "> - item\n> - ");
    assert_eq!(list.cursor_pos(), Position::new(SourceLine::new(1), 4));
    LiveBuffer::new(&mut list).insert_newline();
    assert_eq!(list.to_string_normalized(), "> - item\n> \n> \n> ");
    assert_eq!(list.cursor_pos(), Position::new(SourceLine::new(2), 2));

    // Inner heading at start and end.
    let mut heading = TextBuffer::from_str("> # Title", None);
    heading.set_cursor(Position::new(SourceLine::new(0), 4));
    LiveBuffer::new(&mut heading).insert_newline();
    assert_eq!(heading.to_string_normalized(), "> \n> \n> # Title");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(2), 4));

    heading.set_cursor(Position::new(SourceLine::new(2), 9));
    LiveBuffer::new(&mut heading).insert_newline();
    assert_eq!(heading.to_string_normalized(), "> \n> \n> # Title\n> \n> ");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(4), 2));

    // Inner code fence and math block auto-close with `> ` prefix.
    let mut fence = TextBuffer::from_str("> ```", None);
    fence.set_cursor(Position::new(SourceLine::new(0), 5));
    LiveBuffer::new(&mut fence).insert_newline();
    assert_eq!(fence.to_string_normalized(), "> ```\n> \n> ```\n> ");
    assert_eq!(fence.cursor_pos(), Position::new(SourceLine::new(1), 2));

    let mut math = TextBuffer::from_str("> $$", None);
    math.set_cursor(Position::new(SourceLine::new(0), 4));
    LiveBuffer::new(&mut math).insert_newline();
    assert_eq!(math.to_string_normalized(), "> $$\n> \n> $$\n> ");
    assert_eq!(math.cursor_pos(), Position::new(SourceLine::new(1), 2));

    // Depth-2 nested quote preserves `> > `.
    let mut nested = TextBuffer::from_str("> > aa", None);
    nested.set_cursor(Position::new(SourceLine::new(0), 6));
    LiveBuffer::new(&mut nested).insert_newline();
    assert_eq!(nested.to_string_normalized(), "> > aa\n> > \n> > ");
    assert_eq!(nested.cursor_pos(), Position::new(SourceLine::new(2), 4));

    // Non-empty selection deleted + Enter inside quote uses container wrapper too.
    let mut sel = TextBuffer::from_str("> aabb", None);
    sel.set_selection_direct(crate::buffer::Selection::new(
        Position::new(SourceLine::new(0), 4),
        Position::new(SourceLine::new(0), 6),
    ));
    LiveBuffer::new(&mut sel).insert_newline();
    assert_eq!(sel.to_string_normalized(), "> aa\n> \n> ");
    assert_eq!(sel.cursor_pos(), Position::new(SourceLine::new(2), 2));
}

#[test]
fn blockquote_backspace_strips_one_layer_at_a_time_and_absorbs_separators() {
    // Layered stripping: `> - item` -> `> item` -> `item`.
    let mut list = TextBuffer::from_str("> - item", None);
    list.set_cursor(Position::new(SourceLine::new(0), 4));
    LiveBuffer::new(&mut list).backspace();
    assert_eq!(list.to_string_normalized(), "> item");
    assert_eq!(list.cursor_pos(), Position::new(SourceLine::new(0), 2));
    LiveBuffer::new(&mut list).backspace();
    assert_eq!(list.to_string_normalized(), "item");
    assert_eq!(list.cursor_pos(), Position::new(SourceLine::new(0), 0));

    // Layered stripping: `> # Title` -> `> Title` -> `Title`.
    let mut heading = TextBuffer::from_str("> # Title", None);
    heading.set_cursor(Position::new(SourceLine::new(0), 4));
    LiveBuffer::new(&mut heading).backspace();
    assert_eq!(heading.to_string_normalized(), "> Title");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(0), 2));
    LiveBuffer::new(&mut heading).backspace();
    assert_eq!(heading.to_string_normalized(), "Title");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(0), 0));

    // Empty quoted paragraph after Enter: Backspace converts cleanly to plain empty paragraph
    // and absorbs the depth-1 separator into a depth-0 separator (no dangling `> `).
    let mut exit_empty = TextBuffer::from_str("> aa\n> \n> ", None);
    exit_empty.set_cursor(Position::new(SourceLine::new(2), 2));
    LiveBuffer::new(&mut exit_empty).backspace();
    assert_eq!(exit_empty.to_string_normalized(), "> aa\n\n");
    assert_eq!(
        exit_empty.cursor_pos(),
        Position::new(SourceLine::new(2), 0)
    );

    // Depth-2 empty quoted paragraph strips one quote layer per Backspace.
    let mut nested = TextBuffer::from_str("> > aa\n> > \n> > ", None);
    nested.set_cursor(Position::new(SourceLine::new(2), 4));
    LiveBuffer::new(&mut nested).backspace();
    assert_eq!(nested.to_string_normalized(), "> > aa\n> \n> ");
    assert_eq!(nested.cursor_pos(), Position::new(SourceLine::new(2), 2));
    LiveBuffer::new(&mut nested).backspace();
    assert_eq!(nested.to_string_normalized(), "> > aa\n\n");
    assert_eq!(nested.cursor_pos(), Position::new(SourceLine::new(2), 0));

    // Middle paragraph pulled out of a blockquote absorbs both adjacent depth-1 separators.
    let mut middle = TextBuffer::from_str("> aa\n> \n> bb\n> \n> cc", None);
    middle.set_cursor(Position::new(SourceLine::new(2), 2));
    LiveBuffer::new(&mut middle).backspace();
    assert_eq!(middle.to_string_normalized(), "> aa\n\nbb\n\n> cc");
    assert_eq!(middle.cursor_pos(), Position::new(SourceLine::new(2), 0));

    // Quoted code block body merges lines inside the fence and protects the opening fence.
    let mut code = TextBuffer::from_str("> ```\n> a\n> b\n> ```", None);
    code.set_cursor(Position::new(SourceLine::new(2), 2));
    LiveBuffer::new(&mut code).backspace();
    assert_eq!(code.to_string_normalized(), "> ```\n> ab\n> ```");
    assert_eq!(code.cursor_pos(), Position::new(SourceLine::new(1), 3));
    code.set_cursor(Position::new(SourceLine::new(1), 2));
    LiveBuffer::new(&mut code).backspace();
    assert_eq!(code.to_string_normalized(), "> ```\n> ab\n> ```");
    assert_eq!(code.cursor_pos(), Position::new(SourceLine::new(1), 2));
}

#[test]
fn blockquote_delete_forward_and_navigation_respect_container_prefix() {
    let mut del = TextBuffer::from_str("> aa\n> \n> bb", None);
    del.set_cursor(Position::new(SourceLine::new(0), 4));
    LiveBuffer::new(&mut del).delete_forward();
    assert_eq!(del.to_string_normalized(), "> aa\n> bb");
    LiveBuffer::new(&mut del).delete_forward();
    assert_eq!(del.to_string_normalized(), "> aabb");

    let mut nav = TextBuffer::from_str("> # Heading\n> - item\n> > nested", None);
    nav.set_cursor(Position::new(SourceLine::new(0), 11));
    LiveBuffer::new(&mut nav).move_to_line_start(false);
    assert_eq!(nav.cursor_pos(), Position::new(SourceLine::new(0), 4));

    nav.set_cursor(Position::new(SourceLine::new(0), 11));
    LiveBuffer::new(&mut nav).move_right(false);
    assert_eq!(nav.cursor_pos(), Position::new(SourceLine::new(1), 4));
    LiveBuffer::new(&mut nav).move_left(false);
    assert_eq!(nav.cursor_pos(), Position::new(SourceLine::new(0), 11));

    nav.set_cursor(Position::new(SourceLine::new(1), 8));
    LiveBuffer::new(&mut nav).move_right(false);
    assert_eq!(nav.cursor_pos(), Position::new(SourceLine::new(2), 4));
}

#[test]
fn image_and_link_brackets_preserve_balanced_inner_brackets() {
    let line =
        "![指令执行全过程跟踪：以执行地址 1 处的 ADD M[11] 为例](fig2_instruction_cycle_trace.png)";
    let parsed = MarkdownScanner::scan_source(&[line.to_string()]);
    assert_eq!(parsed.len(), 1);
    assert_eq!(
        parsed[0].kind,
        BlockKind::Image {
            alt: "指令执行全过程跟踪：以执行地址 1 处的 ADD M[11] 为例".to_string(),
            url: "fig2_instruction_cycle_trace.png".to_string(),
        }
    );
    assert_eq!(parsed[0].spans.len(), 3);
    assert!(parsed[0].spans.iter().all(|s| s.is_image && !s.is_italic));
    assert_eq!(
        parsed[0].spans[1].text,
        "指令执行全过程跟踪：以执行地址 1 处的 ADD M[11] 为例"
    );

    // Inline links also allow balanced `[...]` inside link text.
    let link_spans = parse_inline_spans("[ADD M[11]](https://example.com)", 0);
    let link_text: String = link_spans
        .iter()
        .filter(|s| !s.is_marker())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(link_text, "ADD M[11]");
    assert!(link_spans.iter().all(|s| s.is_link));

    // Unclosed `[` in outer `![` falls back so inner `[bar](img.png)` still parses as a link.
    let fallback_spans = parse_inline_spans("![foo [bar](img.png)", 0);
    assert!(fallback_spans.iter().all(|s| !s.is_image));
    assert!(
        fallback_spans
            .iter()
            .any(|s| s.is_link && !s.is_marker() && s.text == "bar")
    );
}

#[test]
fn commonmark_emphasis_flanking_intraword_and_delimiter_stack_rules() {
    // Intraword underscores must not open or close emphasis.
    for ident in [
        "fig2_instruction_cycle_trace.png",
        "snake_case_identifier",
        "foo__init__bar",
    ] {
        let spans = parse_inline_spans(ident, 0);
        assert_eq!(spans.len(), 1, "expected single plain span for {ident}");
        assert_eq!(spans[0].text, ident);
        assert!(!spans[0].is_italic && !spans[0].is_bold && !spans[0].is_marker());
    }

    // Standalone `__init__` has whitespace boundaries on both ends, so CommonMark parses it as bold.
    let dunder = parse_inline_spans("__init__", 0);
    assert!(
        dunder
            .iter()
            .any(|s| s.text == "init" && s.is_bold && !s.is_marker())
    );

    // Intraword asterisks CAN open/close emphasis per CommonMark 6.2.
    let intra_star = parse_inline_spans("foo*bar*baz", 0);
    assert!(
        intra_star
            .iter()
            .any(|s| s.text == "bar" && s.is_italic && !s.is_marker())
    );

    // CJK/Unicode punctuation flanking underscores CAN open/close emphasis.
    let cjk_quoted = parse_inline_spans("这是“_斜体_”文本", 0);
    assert!(
        cjk_quoted
            .iter()
            .any(|s| s.text == "斜体" && s.is_italic && !s.is_marker())
    );

    // Partial delimiter run consumption (`***foo*` -> `**<em>foo</em>` and `*foo***` -> `<em>foo</em>**`).
    let left_partial = parse_inline_spans("***foo*", 0);
    assert_eq!(left_partial[0].text, "**");
    assert!(!left_partial[0].is_italic && !left_partial[0].is_marker());
    assert!(
        left_partial
            .iter()
            .any(|s| s.text == "foo" && s.is_italic && !s.is_marker())
    );

    let right_partial = parse_inline_spans("*foo***", 0);
    assert_eq!(right_partial.last().unwrap().text, "**");
    assert!(!right_partial.last().unwrap().is_italic && !right_partial.last().unwrap().is_marker());
    assert!(
        right_partial
            .iter()
            .any(|s| s.text == "foo" && s.is_italic && !s.is_marker())
    );

    // Interleaved delimiters `*a **b* c**` resolve via delimiter stack without crossing.
    let interleaved = parse_inline_spans("*a **b* c**", 0);
    let visible: String = interleaved
        .iter()
        .filter(|s| !s.is_marker())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(visible, "a b c");
    assert!(
        interleaved
            .iter()
            .filter(|s| !s.is_marker())
            .all(|s| s.is_italic)
    );

    // Links take precedence over emphasis (`*a [b*](url)` leaves leading `*` literal).
    let link_precedence = parse_inline_spans("*a [b*](https://example.com)", 0);
    assert_eq!(link_precedence[0].text, "*a ");
    assert!(!link_precedence[0].is_italic);
    assert!(
        link_precedence
            .iter()
            .any(|s| s.is_link && !s.is_marker() && s.text == "b*")
    );

    // Unmatched prefix + nested openers on the same delimiter run (`****foo* bar**`) must not duplicate `*`.
    let nested_same_opener = parse_inline_spans("****foo* bar**", 0);
    let raw_reconstructed: String = nested_same_opener.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(raw_reconstructed, "****foo* bar**");
    let visible_nested: String = nested_same_opener
        .iter()
        .filter(|s| !s.is_marker())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(visible_nested, "*foo bar");

    // Unmatched middle + closer/opener on the same run (`*a **b******c*`) must not drop unmatched `**`.
    let middle_unmatched = parse_inline_spans("*a **b******c*", 0);
    let raw_middle: String = middle_unmatched.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(raw_middle, "*a **b******c*");
    let visible_middle: String = middle_unmatched
        .iter()
        .filter(|s| !s.is_marker())
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(visible_middle, "a b**c");
}

#[test]
fn cjk_friendly_emphasis_and_strikethrough_rules() {
    let visible = |spans: &[InlineSpan]| -> String {
        spans
            .iter()
            .filter(|s| !s.is_marker())
            .map(|s| s.text.as_str())
            .collect()
    };

    // Bold and italic around CJK punctuation adjacent to CJK or Latin text.
    for (input, target, expected_visible) in [
        ("呵呵**「哈哈」**", "「哈哈」", "呵呵「哈哈」"),
        ("呵呵**「哈哈」**呵呵", "「哈哈」", "呵呵「哈哈」呵呵"),
        ("a**「哈哈」**b", "「哈哈」", "a「哈哈」b"),
        ("呵呵**（哈哈）**呵呵", "（哈哈）", "呵呵（哈哈）呵呵"),
        ("呵呵**“哈哈”**呵呵", "“哈哈”", "呵呵“哈哈”呵呵"),
        ("呵呵*「哈哈」*呵呵", "「哈哈」", "呵呵「哈哈」呵呵"),
        // Non-CJK punctuation followed/preceded by CJK character.
        ("呵呵**\"哈哈\"**呵呵", "\"哈哈\"", "呵呵\"哈哈\"呵呵"),
        // Fullwidth standardized variation sequences (U+201C/U+201D + U+FE01).
        (
            "a**\u{201C}\u{FE01}b\u{201D}\u{FE01}**c",
            "\u{201C}\u{FE01}b\u{201D}\u{FE01}",
            "a\u{201C}\u{FE01}b\u{201D}\u{FE01}c",
        ),
        // Ideographic Variation Selector before opening delimiter followed by non-CJK punct.
        ("漢\u{E0100}**\"x\"**", "\"x\"", "漢\u{E0100}\"x\""),
        // Hangul N-width jamo (U+1160..=U+11FF) treated as CJK.
        ("ᅡ**「b」**ᅡ", "「b」", "ᅡ「b」ᅡ"),
        // Non-emoji general-use variation selector on CJK base.
        ("漢\u{FE00}**\"x\"**", "\"x\"", "漢\u{FE00}\"x\""),
    ] {
        let spans = parse_inline_spans(input, 0);
        assert_eq!(visible(&spans), expected_visible, "visible text for {input:?}");
        let expect_bold = input.contains("**");
        assert!(
            spans.iter().any(|s| {
                !s.is_marker()
                    && s.text == target
                    && s.is_bold == expect_bold
                    && s.is_italic == !expect_bold
            }),
            "expected emphasis on {target:?} for {input:?}, got {spans:?}"
        );
    }

    // GFM strikethrough `~~` shares CJK-friendly flanking.
    let strike = parse_inline_spans("呵呵~~「哈哈」~~呵呵", 0);
    assert_eq!(visible(&strike), "呵呵「哈哈」呵呵");
    assert!(
        strike
            .iter()
            .any(|s| !s.is_marker() && s.text == "「哈哈」" && s.is_strikethrough)
    );

    // CommonMark behavior preserved for non-CJK punctuation next to non-CJK letters.
    for literal in [
        "a**\"b\"**c",
        "a**\u{201C}b\u{201D}**c",
        // U+FE00 is the non-fullwidth form, not a CJK ambiguous punctuation sequence.
        "a**\u{201C}\u{FE00}b\u{201D}\u{FE00}**c",
        // Default Emoji_Presentation characters are non-CJK Unicode symbols (`So`).
        "a**😀**c",
        // Underscore emphasis does not open next to CJK punctuation preceded by CJK text.
        "呵呵__「哈哈」__",
        "呵呵_「哈哈」_",
    ] {
        let spans = parse_inline_spans(literal, 0);
        assert_eq!(visible(&spans), literal, "should stay literal: {literal:?}");
        assert!(
            spans
                .iter()
                .all(|s| !s.is_bold && !s.is_italic && !s.is_marker()),
            "should not emphasize {literal:?}, got {spans:?}"
        );
    }

    // Unicode punctuation sequence (base punct + non-emoji SVS) still opens `_` emphasis.
    let svs_underscore = parse_inline_spans("a\u{201C}\u{FE00}_b_", 0);
    assert_eq!(visible(&svs_underscore), "a\u{201C}\u{FE00}b");
    assert!(
        svs_underscore
            .iter()
            .any(|s| !s.is_marker() && s.text == "b" && s.is_italic)
    );

    // Rule of 3 still blocks unmatched mixed runs (`*` + `**`) when both sides can open and close.
    let rule_of_3 = parse_inline_spans("呵呵*「哈哈」**", 0);
    assert_eq!(visible(&rule_of_3), "呵呵*「哈哈」**");
    assert!(rule_of_3.iter().all(|s| !s.is_bold && !s.is_italic));

    // Exact Unicode 18 punctuation/symbol (`P`/`S`) and whitespace (`Zs` + TAB/LF/FF/CR).
    use super::unicode::{
        is_cjk_ambiguous_punct_svs, is_cjk_char, is_commonmark_punctuation,
        is_commonmark_whitespace, is_ideographic_vs, is_non_emoji_svs,
    };
    for s in ['€', '≈', '→', '★', '😀', '「', '」'] {
        assert!(is_commonmark_punctuation(Some(s)), "expected punct/symbol for {s:?}");
    }
    for non_p in ['呵', '々', '〇', '\u{3000}', 'a'] {
        assert!(
            !is_commonmark_punctuation(Some(non_p)),
            "did not expect punct/symbol for {non_p:?}"
        );
    }
    for ws in [None, Some(' '), Some('\t'), Some('\n'), Some('\x0C'), Some('\r'), Some('\u{00A0}'), Some('\u{3000}')] {
        assert!(is_commonmark_whitespace(ws), "expected whitespace for {ws:?}");
    }
    for non_ws in ['\x0B', '\u{0085}', '\u{2028}', '\u{2029}', 'a'] {
        assert!(
            !is_commonmark_whitespace(Some(non_ws)),
            "did not expect whitespace for {non_ws:?}"
        );
    }
    for cjk in ['呵', '「', '」', '〰', '〽', '🈂', '🈷', '㊗', '㊙', '가', 'ᅡ'] {
        assert!(is_cjk_char(cjk), "expected CJK for {cjk:?}");
    }
    for non_cjk in ['a', '😀', '⌚', '✅', '\u{FE0F}'] {
        assert!(!is_cjk_char(non_cjk), "did not expect CJK for {non_cjk:?}");
    }
    assert!(is_ideographic_vs('\u{E0100}'));
    assert!(!is_ideographic_vs('\u{FE00}'));
    assert!(is_non_emoji_svs('\u{FE00}') && is_non_emoji_svs('\u{FE0E}'));
    assert!(!is_non_emoji_svs('\u{FE0F}'));
    assert!(is_cjk_ambiguous_punct_svs('\u{201C}', '\u{FE01}'));
    assert!(!is_cjk_ambiguous_punct_svs('\u{201C}', '\u{FE00}'));
    // Emoji presentation selector U+FE0F does not form a non-emoji SVS CJK sequence.
    assert!(!is_commonmark_punctuation(Some('\u{FE0F}')));
    let emoji_vs = parse_inline_spans("字\u{FE0F}**\"x\"**", 0);
    assert_eq!(visible(&emoji_vs), "字\u{FE0F}**\"x\"**");
}

#[test]
fn test_flow_segmentation_covers_all_inline_and_list_image_cases() {
    use crate::markdown::{InlineFlowSegment, segment_spans_for_flow};

    let lines = vec![
        "![alt1](test1.png)".to_string(),
        "- ![alt2](test2.png)".to_string(),
        "  - ![alt3](test3.png)".to_string(),
        "- [ ] ![alt4](test4.png)".to_string(),
        "1. ![alt5](test5.png)".to_string(),
        "> ![alt6](test6.png)".to_string(),
        "> - ![alt6b](test6b.png)".to_string(),
        "Inline ![alt7](test7.png) in a sentence.".to_string(),
        "- note ![alt8](test8.png) end".to_string(),
        "- ![alt9a](test9a.png) and ![alt9b](test9b.png)".to_string(),
        "![alt10](test10.png)111".to_string(),
        "![a](a.png) ![b](b.png)".to_string(),
        "| text ![t1](t1.png) | ![t2](t2.png) |".to_string(),
        "| --- | --- |".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert!(matches!(parsed[0].kind, BlockKind::Image { .. }));
    assert_eq!(parsed[0].collect_image_urls(), vec!["test1.png"]);

    for idx in 1..=4 {
        let segs = segment_spans_for_flow(&parsed[idx].spans);
        assert_eq!(
            segs.len(),
            1,
            "list-only image line {idx} has no blank text"
        );
        assert!(
            matches!(&segs[0], InlineFlowSegment::Image(img) if img.url == format!("test{}.png", idx + 1))
        );
    }

    assert!(matches!(parsed[5].kind, BlockKind::Image { .. }));
    assert!(parsed[5].quote.is_some());
    assert_eq!(parsed[5].collect_image_urls(), vec!["test6.png"]);

    assert!(matches!(parsed[6].kind, BlockKind::BulletList));
    assert!(parsed[6].quote.is_some());
    let q_list_segs = segment_spans_for_flow(&parsed[6].spans);
    assert_eq!(q_list_segs.len(), 1);
    assert!(matches!(&q_list_segs[0], InlineFlowSegment::Image(img) if img.url == "test6b.png"));

    let p_segs = segment_spans_for_flow(&parsed[7].spans);
    assert_eq!(p_segs.len(), 3);
    assert!(matches!(
        &p_segs[..],
        [
            InlineFlowSegment::Text { seg_idx: 0, .. },
            InlineFlowSegment::Image(img),
            InlineFlowSegment::Text { seg_idx: 1, .. },
        ] if img.url == "test7.png"
    ));

    let list_mix = segment_spans_for_flow(&parsed[8].spans);
    assert_eq!(list_mix.len(), 3);
    assert!(matches!(
        &list_mix[..],
        [
            InlineFlowSegment::Text { seg_idx: 0, spans, .. },
            InlineFlowSegment::Image(img),
            InlineFlowSegment::Text { seg_idx: 1, .. },
        ] if img.url == "test8.png" && spans.iter().any(|s| s.text == "note ")
    ));

    let multi = segment_spans_for_flow(&parsed[9].spans);
    assert_eq!(multi.len(), 3);
    assert!(matches!(
        &multi[..],
        [
            InlineFlowSegment::Image(a),
            InlineFlowSegment::Text { seg_idx: 0, .. },
            InlineFlowSegment::Image(b),
        ] if a.url == "test9a.png" && b.url == "test9b.png"
    ));

    let trailing = segment_spans_for_flow(&parsed[10].spans);
    assert_eq!(trailing.len(), 2);
    assert!(matches!(
        &trailing[..],
        [
            InlineFlowSegment::Image(img),
            InlineFlowSegment::Text { seg_idx: 0, spans, .. },
        ] if img.url == "test10.png" && spans.iter().any(|s| s.text == "111")
    ));

    let adjacent = segment_spans_for_flow(&parsed[11].spans);
    assert_eq!(adjacent.len(), 2);
    assert!(matches!(
        &adjacent[..],
        [InlineFlowSegment::Image(a), InlineFlowSegment::Image(b)]
            if a.url == "a.png" && b.url == "b.png"
    ));

    assert_eq!(parsed[12].collect_image_urls(), vec!["t1.png", "t2.png"]);
}

#[test]
fn commonmark_closing_fence_requires_empty_info_string() {
    let lines: Vec<String> = [
        "```rust",
        "let a = 1;",
        "```python",
        "let b = 2;",
        "```",
        "after",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let parsed = MarkdownScanner::scan_source(&lines);
    assert!(matches!(
        parsed[0].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[2].kind, BlockKind::CodeBlockContent);
    assert_eq!(parsed[3].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        parsed[4].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));
    assert_eq!(parsed[5].kind, BlockKind::Paragraph);
}

#[test]
fn pending_block_trigger_isolates_mid_doc_fence_and_math_until_enter_and_survives_undo() {
    // 1. Typing ```rust above an existing language-less code block must not swallow middle prose.
    let mut buf = TextBuffer::from_str("before\n\n\n\nmiddle\n\n```\nplain\n```", None);
    buf.set_cursor(Position::new(SourceLine::new(2), 0));
    for ch in ["`", "`", "`", "r", "u", "s", "t"] {
        LiveBuffer::new(&mut buf).insert_text(ch);
    }
    assert_eq!(buf.pending_block_trigger(), Some(SourceLine::new(2)));

    let (_, parsed) = MarkdownScanner::scan_window(&buf, 0..buf.line_count());
    assert_eq!(parsed[2].kind, BlockKind::Paragraph);
    assert_eq!(parsed[4].kind, BlockKind::Paragraph);
    assert!(matches!(
        parsed[6].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[7].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        parsed[8].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));

    // Pressing Enter converts atomically into an empty code block without adding phantom blank lines.
    LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.pending_block_trigger(), None);
    assert_eq!(
        buf.to_string_normalized(),
        "before\n\n```rust\n\n```\n\nmiddle\n\n```\nplain\n```"
    );
    assert_eq!(buf.cursor_pos(), Position::new(SourceLine::new(3), 0));

    // Undo restores both ```rust text and the pending trigger barrier so middle prose stays safe.
    buf.undo();
    assert_eq!(buf.pending_block_trigger(), Some(SourceLine::new(2)));
    assert_eq!(
        buf.to_string_normalized(),
        "before\n\n```rust\n\nmiddle\n\n```\nplain\n```"
    );
    let (_, after_undo) = MarkdownScanner::scan_window(&buf, 0..buf.line_count());
    assert_eq!(after_undo[2].kind, BlockKind::Paragraph);
    assert_eq!(after_undo[4].kind, BlockKind::Paragraph);

    // Deleting backticks below 3 clears the pending trigger.
    for _ in 0..5 {
        LiveBuffer::new(&mut buf).backspace();
    }
    assert_eq!(buf.pending_block_trigger(), None);

    // 2. Same mid-document isolation for `$$` above an existing math block.
    let mut math_buf = TextBuffer::from_str("before\n\n\n\nmiddle\n\n$$\nx\n$$", None);
    math_buf.set_cursor(Position::new(SourceLine::new(2), 0));
    LiveBuffer::new(&mut math_buf).insert_text("$");
    LiveBuffer::new(&mut math_buf).insert_text("$");
    assert_eq!(math_buf.pending_block_trigger(), Some(SourceLine::new(2)));
    let (_, math_parsed) = MarkdownScanner::scan_window(&math_buf, 0..math_buf.line_count());
    assert_eq!(math_parsed[2].kind, BlockKind::Paragraph);
    assert_eq!(math_parsed[4].kind, BlockKind::Paragraph);
    assert!(matches!(
        math_parsed[6].kind,
        BlockKind::MathBlock { is_start: true }
    ));

    LiveBuffer::new(&mut math_buf).insert_newline();
    assert_eq!(
        math_buf.to_string_normalized(),
        "before\n\n$$\n\n$$\n\nmiddle\n\n$$\nx\n$$"
    );
    assert_eq!(math_buf.cursor_pos(), Position::new(SourceLine::new(3), 0));

    // 3. Quoted `> ```rust` inside a blockquote above an existing quoted code block.
    let mut quoted = TextBuffer::from_str(
        "> before\n> \n> \n> \n> middle\n> \n> ```\n> q\n> ```",
        None,
    );
    quoted.set_cursor(Position::new(SourceLine::new(2), 2));
    for ch in ["`", "`", "`", "r", "u", "s", "t"] {
        LiveBuffer::new(&mut quoted).insert_text(ch);
    }
    assert_eq!(quoted.pending_block_trigger(), Some(SourceLine::new(2)));
    LiveBuffer::new(&mut quoted).insert_newline();
    assert_eq!(
        quoted.to_string_normalized(),
        "> before\n> \n> ```rust\n> \n> ```\n> \n> middle\n> \n> ```\n> q\n> ```"
    );
    assert_eq!(quoted.cursor_pos(), Position::new(SourceLine::new(3), 2));
}

#[test]
fn empty_code_and_math_blocks_degrade_preserving_separators() {
    use crate::buffer::{Position, SourceLine, TextBuffer};

    // Empty code block between paragraphs preserves both BlankSeparators.
    let mut code = TextBuffer::from_str("hello\n\n```rust\n\n```\n\nworld", None);
    code.set_cursor(Position::new(SourceLine::new(3), 0));
    LiveBuffer::new(&mut code).backspace();
    assert_eq!(code.to_string_normalized(), "hello\n\n\n\nworld");
    assert_eq!(code.cursor_pos(), Position::new(SourceLine::new(2), 0));
    let index = code.line_index();
    assert!(crate::markdown::local_separator(
        &code,
        index.structure(),
        1
    ));
    assert!(!crate::markdown::local_separator(
        &code,
        index.structure(),
        2
    ));
    assert!(crate::markdown::local_separator(
        &code,
        index.structure(),
        3
    ));

    // Empty code block at EOF with trailing blank line.
    let mut eof_code = TextBuffer::from_str("hello\n\n```rust\n\n```\n", None);
    eof_code.set_cursor(Position::new(SourceLine::new(3), 0));
    LiveBuffer::new(&mut eof_code).backspace();
    assert_eq!(eof_code.to_string_normalized(), "hello\n\n\n");
    assert_eq!(eof_code.cursor_pos(), Position::new(SourceLine::new(2), 0));

    // Quoted empty code block preserves `> ` separators above and below.
    let mut quoted = TextBuffer::from_str("> hello\n> \n> ```rust\n> \n> ```\n> \n> world", None);
    quoted.set_cursor(Position::new(SourceLine::new(3), 2));
    LiveBuffer::new(&mut quoted).backspace();
    assert_eq!(
        quoted.to_string_normalized(),
        "> hello\n> \n> \n> \n> world"
    );
    assert_eq!(quoted.cursor_pos(), Position::new(SourceLine::new(2), 2));

    // Empty math block preserves both BlankSeparators.
    let mut math = TextBuffer::from_str("hello\n\n$$\n\n$$\n\nworld", None);
    math.set_cursor(Position::new(SourceLine::new(3), 0));
    LiveBuffer::new(&mut math).backspace();
    assert_eq!(math.to_string_normalized(), "hello\n\n\n\nworld");
    assert_eq!(math.cursor_pos(), Position::new(SourceLine::new(2), 0));
}

#[test]
fn live_buffer_word_line_and_navigation_respect_markdown_boundaries() {
    use crate::buffer::{Position, SourceLine, TextBuffer};

    // DeleteToPreviousWord at heading/list prefix degenerates cleanly instead of mangling markers.
    let mut heading = TextBuffer::from_str("## Title", None);
    heading.set_cursor(Position::new(SourceLine::new(0), 3));
    LiveBuffer::new(&mut heading).delete_to_previous_word();
    assert_eq!(heading.to_string_normalized(), "Title");
    assert_eq!(heading.cursor_pos(), Position::new(SourceLine::new(0), 0));

    // DeleteToNextWord at end of code block body does not delete closing fence.
    let mut code = TextBuffer::from_str("```rust\nlet x = 1;\n```\n\nafter", None);
    code.set_cursor(Position::new(SourceLine::new(1), 10));
    LiveBuffer::new(&mut code).delete_to_next_word();
    assert_eq!(
        code.to_string_normalized(),
        "```rust\nlet x = 1;\n```\n\nafter"
    );

    // MoveLineUp / MoveLineDown inside code block never crosses opening/closing fences.
    let mut move_code = TextBuffer::from_str("```rust\nline 1\nline 2\n```", None);
    move_code.set_cursor(Position::new(SourceLine::new(1), 0));
    LiveBuffer::new(&mut move_code).move_lines_up();
    assert_eq!(
        move_code.to_string_normalized(),
        "```rust\nline 1\nline 2\n```"
    );
    LiveBuffer::new(&mut move_code).move_lines_down();
    assert_eq!(
        move_code.to_string_normalized(),
        "```rust\nline 2\nline 1\n```"
    );
    LiveBuffer::new(&mut move_code).move_lines_down();
    assert_eq!(
        move_code.to_string_normalized(),
        "```rust\nline 2\nline 1\n```"
    );

    // MoveToDocStart / MoveToDocEnd / MoveByPage never land on closing fence or BlankSeparator.
    let mut doc = TextBuffer::from_str("alpha\n\n```rust\ncode\n```\n\nomega", None);
    LiveBuffer::new(&mut doc).move_to_doc_end(false);
    assert_eq!(doc.cursor_pos(), Position::new(SourceLine::new(6), 5));
    LiveBuffer::new(&mut doc).move_to_doc_start(false);
    assert_eq!(doc.cursor_pos(), Position::new(SourceLine::new(0), 0));

    let mut sep_end = TextBuffer::from_str("alpha\n\n```rust\ncode\n```", None);
    LiveBuffer::new(&mut sep_end).move_to_doc_end(false);
    assert_eq!(sep_end.cursor_pos(), Position::new(SourceLine::new(3), 4));
}

#[test]
fn pending_trigger_survives_and_commits_on_nonempty_selection_edits() {
    use crate::buffer::{Position, Selection, SourceLine, TextBuffer};

    // 1. Selection from end of pending fence line into prose + Enter atomically pairs without swallowing below.
    let mut buf = TextBuffer::from_str("before\n\n\n\nmiddle\n\n```\nplain\n```", None);
    buf.set_cursor(Position::new(SourceLine::new(2), 0));
    LiveBuffer::new(&mut buf).insert_text("```rust");
    assert_eq!(buf.pending_block_trigger(), Some(SourceLine::new(2)));
    buf.set_selection(Selection::new(
        Position::new(SourceLine::new(2), 7),
        Position::new(SourceLine::new(4), 6),
    ));
    LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.pending_block_trigger(), None);
    assert_eq!(
        buf.to_string_normalized(),
        "before\n\n```rust\n\n```\n\n```\nplain\n```"
    );
    buf.undo();
    assert_eq!(buf.pending_block_trigger(), Some(SourceLine::new(2)));
    assert_eq!(
        buf.to_string_normalized(),
        "before\n\n```rust\n\nmiddle\n\n```\nplain\n```"
    );

    // 2. Selection from pending fence prefix into prose + Backspace preserves pending trigger on surviving ```.
    buf.set_selection(Selection::new(
        Position::new(SourceLine::new(2), 3),
        Position::new(SourceLine::new(4), 6),
    ));
    LiveBuffer::new(&mut buf).backspace();
    assert_eq!(
        buf.to_string_normalized(),
        "before\n\n```\n\n```\nplain\n```"
    );
    assert_eq!(buf.pending_block_trigger(), Some(SourceLine::new(2)));
    let (_, after_bs) = MarkdownScanner::scan_window(&buf, 0..buf.line_count());
    assert_eq!(after_bs[2].kind, BlockKind::Paragraph);
    assert!(matches!(
        after_bs[4].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));

    // 3. Selection ending at col 0 of pending fence line + Enter atomically pairs surviving fence.
    let mut lead_fence = TextBuffer::from_str("before\n\n\n\nmiddle\n\n```\nplain\n```", None);
    lead_fence.set_cursor(Position::new(SourceLine::new(2), 0));
    LiveBuffer::new(&mut lead_fence).insert_text("```rust");
    lead_fence.set_selection(Selection::new(
        Position::new(SourceLine::new(1), 0),
        Position::new(SourceLine::new(2), 0),
    ));
    LiveBuffer::new(&mut lead_fence).insert_newline();
    assert_eq!(lead_fence.pending_block_trigger(), None);
    assert_eq!(
        lead_fence.to_string_normalized(),
        "before\n```rust\n\n```\n\nmiddle\n\n```\nplain\n```"
    );

    // 4. Selection ending at col 0 of pending $$ prepends blank line and retains pending trigger on $$.
    let mut lead_math = TextBuffer::from_str("before\n\n\n\nmiddle\n\n$$\nx\n$$", None);
    lead_math.set_cursor(Position::new(SourceLine::new(2), 0));
    LiveBuffer::new(&mut lead_math).insert_text("$$");
    assert_eq!(lead_math.pending_block_trigger(), Some(SourceLine::new(2)));
    lead_math.set_selection(Selection::new(
        Position::new(SourceLine::new(1), 0),
        Position::new(SourceLine::new(2), 0),
    ));
    LiveBuffer::new(&mut lead_math).insert_newline();
    let trigger = lead_math
        .pending_block_trigger()
        .expect("surviving $$ must retain pending trigger");
    assert_eq!(lead_math.cursor_pos(), Position::new(trigger, 0));
    assert_eq!(lead_math.line_text(trigger).as_deref(), Some("$$"));
    let (_, math_parsed) = MarkdownScanner::scan_window(&lead_math, 0..lead_math.line_count());
    assert_eq!(math_parsed[trigger.index()].kind, BlockKind::Paragraph);
    assert_eq!(math_parsed[trigger.index() + 2].kind, BlockKind::Paragraph);
    assert!(matches!(
        math_parsed[trigger.index() + 4].kind,
        BlockKind::MathBlock { is_start: true }
    ));

    // 5. Trailing spaces after $$ still trigger Enter auto-pairing instead of splitting $$.
    let mut spaced_math = TextBuffer::from_str("before\n\n\n\nmiddle\n\n$$\nx\n$$", None);
    spaced_math.set_cursor(Position::new(SourceLine::new(2), 0));
    LiveBuffer::new(&mut spaced_math).insert_text("$$  ");
    assert_eq!(
        spaced_math.pending_block_trigger(),
        Some(SourceLine::new(2))
    );
    LiveBuffer::new(&mut spaced_math).insert_newline();
    assert_eq!(spaced_math.pending_block_trigger(), None);
    assert_eq!(
        spaced_math.to_string_normalized(),
        "before\n\n$$  \n\n$$\n\nmiddle\n\n$$\nx\n$$"
    );
}

#[test]
fn fence_backtick_counts_require_at_least_opening_ticks() {
    use crate::buffer::TextBuffer;

    let lines_of = |s: &str| -> Vec<String> { s.lines().map(str::to_string).collect() };

    // 4-backtick block containing an inner 3-backtick example stays a single code block.
    let doc = lines_of("````markdown\n```rust\nfn main() {}\n```\n````\n\nafter");
    let parsed = MarkdownScanner::scan_document(&doc);
    assert!(matches!(
        parsed[0].kind,
        BlockKind::CodeBlock {
            is_fence_start: true
        }
    ));
    assert_eq!(parsed[1].kind, BlockKind::CodeBlockContent);
    assert_eq!(parsed[2].kind, BlockKind::CodeBlockContent);
    assert_eq!(parsed[3].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        parsed[4].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));
    assert_eq!(parsed[6].kind, BlockKind::Paragraph);

    // Quoted 4-backtick block and partial window starting past inner ``` keep the 4-tick closer.
    let quoted_doc = "> ````md\n> ```\n> code\n> ```\n> ````\n\ntail";
    let buf = TextBuffer::from_str(quoted_doc, None);
    let (_, window_parsed) = MarkdownScanner::scan_window(&buf, 0..buf.line_count());
    assert_eq!(window_parsed[3].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        window_parsed[4].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));
    assert_eq!(window_parsed[6].kind, BlockKind::Paragraph);

    // Large 4-tick block sliced through a viewport starting after the inner 3-tick line.
    let mut large_lines = vec!["````rust".to_string(), "```".to_string()];
    large_lines.extend(std::iter::repeat_n("let x = 1;".to_string(), 100));
    large_lines.push("````".to_string());
    let large_buf = TextBuffer::from_str(&large_lines.join("\n"), None);
    let (range, partial) = MarkdownScanner::scan_window(&large_buf, 50..103);
    assert_eq!(range, 50..103);
    assert!(
        partial[..52]
            .iter()
            .all(|l| l.kind == BlockKind::CodeBlockContent)
    );
    assert!(matches!(
        partial[52].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));

    // 5-backtick block ignores 4-backtick line and closes on 6-backtick line.
    let five_ticks = lines_of("`````\n````\n`````\n`````");
    let parsed_five = MarkdownScanner::scan_document(&five_ticks);
    assert_eq!(parsed_five[1].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        parsed_five[2].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));

    let six_close = lines_of("`````\n````\n``````\nparagraph");
    let parsed_six = MarkdownScanner::scan_document(&six_close);
    assert_eq!(parsed_six[1].kind, BlockKind::CodeBlockContent);
    assert!(matches!(
        parsed_six[2].kind,
        BlockKind::CodeBlock {
            is_fence_start: false
        }
    ));
    assert_eq!(parsed_six[3].kind, BlockKind::Paragraph);
}

#[test]
fn inline_html_covers_scripts_styles_links_images_comments_and_entities() {
    use crate::markdown::InlineTextVariant;

    // Issue #8 body and table cells
    let phi = parse_inline_spans("φ<sub>g,j</sub>(t)", 0);
    let sub_span = phi.iter().find(|s| s.text == "g,j").unwrap();
    assert_eq!(sub_span.text_variant, Some(InlineTextVariant::Sub));
    assert_eq!(sub_span.rendered_text(false, 0, false), "\u{fffc}");
    assert_eq!(sub_span.rendered_text(true, 1, false), "g,j");
    assert_eq!(sub_span.group_range, (1, 15));

    let cell = parse_inline_spans("3 × 10<sup>−5</sup>—10<sup>−2</sup>", 0);
    let sups: Vec<&str> = cell
        .iter()
        .filter(|s| s.marker.is_none() && s.text_variant == Some(InlineTextVariant::Sup))
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(sups, vec!["−5", "−2"]);

    // Nested Markdown + HTML formatting
    let nested = parse_inline_spans("**10<sup>−5</sup>** [H<sub>2</sub>O](https://example.com)", 0);
    let bold_sup = nested.iter().find(|s| s.text == "−5").unwrap();
    assert!(bold_sup.is_bold);
    assert_eq!(bold_sup.text_variant, Some(InlineTextVariant::Sup));
    let link_sub = nested.iter().find(|s| s.text == "2").unwrap();
    assert!(link_sub.is_link);
    assert_eq!(link_sub.link_url.as_deref(), Some("https://example.com"));
    assert_eq!(link_sub.text_variant, Some(InlineTextVariant::Sub));

    // HTML anchor with href + id, plus styling tags
    let rich = parse_inline_spans(
        r#"<a id="ref" href="https://example.com"><b>bold</b></a> <mark>hi</mark> <u>u</u> <kbd>Ctrl</kbd> <small>s</small> <code>&lt;x&gt;</code> <!-- hidden -->"#,
        0,
    );
    let anchor_open = rich.iter().find(|s| s.marker == Some(MarkerKind::Link)).unwrap();
    assert_eq!(anchor_open.anchor_id(), Some("ref"));
    assert!(rich.iter().any(|s| s.text == "bold" && s.is_link && s.is_bold));
    assert!(rich.iter().any(|s| s.text == "hi" && s.is_mark));
    assert!(rich.iter().any(|s| s.text == "u" && s.is_underline));
    assert!(
        rich.iter()
            .any(|s| s.text == "Ctrl" && s.text_variant == Some(InlineTextVariant::Kbd))
    );
    assert!(
        rich.iter()
            .any(|s| s.text == "s" && s.text_variant == Some(InlineTextVariant::Small))
    );
    assert!(rich.iter().any(|s| s.text == "&lt;x&gt;" && s.is_code));
    let comment = rich
        .iter()
        .find(|s| s.marker == Some(MarkerKind::Comment))
        .unwrap();
    assert!(!comment.is_visible(false, 0, false));
    assert!(comment.is_visible(true, comment.group_range.0, false));

    // HTML img with size hints
    let img_spans = parse_inline_spans(r#"<img src="pic.png" alt="a &gt; b" width="240" height="120">"#, 0);
    let imgs = collect_inline_images(&img_spans);
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].url, "pic.png");
    assert_eq!(imgs[0].alt, "a > b");
    assert_eq!(imgs[0].size_hint, Some((Some(240), Some(120))));

    // Entities disclose raw source when caret enters
    let ent = parse_inline_spans("a&mdash;b `&times;` \\&lt;", 0);
    let mdash = ent.iter().find(|s| s.text == "&mdash;").unwrap();
    assert_eq!(mdash.rendered_text(false, 0, false), "\u{2014}");
    assert_eq!(mdash.rendered_text(true, mdash.group_range.0, false), "&mdash;");
    assert!(ent.iter().any(|s| s.text == "&times;" && s.is_code && s.entity_decoded.is_none()));
    assert!(!ent.iter().any(|s| s.text == "&lt;" && s.entity_decoded.is_some()));

    // Strict allowlist keeps generics, disallowed attrs, and unclosed tags literal
    let raw = parse_inline_spans(
        r#"Vec<String> <sup class="x">1</sup> <sup>unclosed"#,
        0,
    );
    assert!(raw.iter().all(|s| s.text_variant.is_none() && s.marker.is_none()));
}

#[test]
fn sibling_images_inside_html_style_or_link_keep_distinct_identities() {
    let diff = parse_inline_spans(
        r#"<small><img src="a.png" alt="A"><img src="b.png" alt="B"></small>"#,
        0,
    );
    let diff_imgs = collect_inline_images(&diff);
    assert_eq!(diff_imgs.len(), 2);
    assert_eq!((diff_imgs[0].url.as_str(), diff_imgs[0].alt.as_str()), ("a.png", "A"));
    assert_eq!((diff_imgs[1].url.as_str(), diff_imgs[1].alt.as_str()), ("b.png", "B"));
    assert_ne!(diff_imgs[0].group_range, diff_imgs[1].group_range);

    let same = parse_inline_spans(
        r#"<small><img src="same.png" alt="First"><img src="same.png" alt="Second"></small>"#,
        0,
    );
    let same_imgs = collect_inline_images(&same);
    assert_eq!(same_imgs.len(), 2);
    assert_eq!(
        (same_imgs[0].url.as_str(), same_imgs[0].alt.as_str()),
        ("same.png", "First")
    );
    assert_eq!(
        (same_imgs[1].url.as_str(), same_imgs[1].alt.as_str()),
        ("same.png", "Second")
    );
    assert_ne!(same_imgs[0].group_range, same_imgs[1].group_range);

    let linked = parse_inline_spans(
        "[![A](same.png)](https://example.com) [![B](same.png)](https://example.com)",
        0,
    );
    let linked_imgs = collect_inline_images(&linked);
    assert_eq!(linked_imgs.len(), 2);
    assert_eq!(linked_imgs[0].alt, "A");
    assert_eq!(linked_imgs[1].alt, "B");
}
