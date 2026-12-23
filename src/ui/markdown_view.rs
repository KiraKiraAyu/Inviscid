use std::ops::Range;

use gpui::*;

use crate::markdown::{BlockKind, InlineSpan, MarkdownScanner, ParsedLine, SyntaxToken};
use crate::theme::Theme;
use crate::ui::{FontSize, LineHeight, Radius, Spacing};

fn syntax_token_color(token: SyntaxToken, theme: &Theme) -> Hsla {
    match token {
        SyntaxToken::Keyword => theme.syntax_keyword,
        SyntaxToken::Function => theme.syntax_function,
        SyntaxToken::Type => theme.syntax_type,
        SyntaxToken::String => theme.syntax_string,
        SyntaxToken::Number => theme.syntax_number,
        SyntaxToken::Comment => theme.syntax_comment,
        SyntaxToken::Operator => theme.syntax_operator,
        SyntaxToken::Punctuation => theme.syntax_punctuation,
        SyntaxToken::Variable => theme.syntax_variable,
        SyntaxToken::Attribute => theme.syntax_attribute,
    }
}

/// Converts a slice of [`InlineSpan`]s from the Markdown parser into visible text
/// and GPUI [`HighlightStyle`] byte ranges, hiding live-preview syntax markers.
pub fn build_inline_styled_text(
    spans: &[InlineSpan],
    theme: &Theme,
    base_color: Hsla,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();

    for span in spans {
        if span.is_marker() || span.text.is_empty() {
            continue;
        }
        if span.is_hard_break {
            text.push('\n');
            continue;
        }

        let display = span.display_text();
        let start = text.len();
        text.push_str(display);
        let end = text.len();

        let mut style = HighlightStyle::default();
        let mut has_style = false;

        if let Some(token) = span.syntax_token {
            style.color = Some(syntax_token_color(token, theme));
            has_style = true;
        }
        let pres = span.presentation();
        if pres.bold {
            style.font_weight = Some(FontWeight::SEMIBOLD);
            has_style = true;
        }
        if pres.italic {
            style.font_style = Some(FontStyle::Italic);
            has_style = true;
        }
        if pres.strikethrough {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(base_color),
            });
            has_style = true;
        }
        if pres.underline {
            style.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(base_color),
                wavy: false,
            });
            has_style = true;
        }
        if pres.shows_mark_background() {
            style.background_color = Some(theme.search_match);
            has_style = true;
        }
        if pres.shows_code_colors() {
            style.color = Some(theme.inline_code_fg);
            style.background_color = Some(theme.inline_code_bg);
            has_style = true;
        }
        if span.is_link {
            style.color = Some(theme.link_fg);
            style.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.link_fg),
                wavy: false,
            });
            has_style = true;
        }

        if has_style {
            highlights.push((start..end, style));
        }
    }

    (text, highlights)
}

fn styled_text_from_spans(spans: &[InlineSpan], theme: &Theme, base_color: Hsla) -> StyledText {
    let (text, highlights) = build_inline_styled_text(spans, theme, base_color);
    let styled = StyledText::new(text);
    if highlights.is_empty() {
        styled
    } else {
        styled.with_highlights(highlights)
    }
}

fn list_indent_px(raw_text: &str) -> Pixels {
    let leading_spaces = raw_text
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .map(|b| if b == b'\t' { 2 } else { 1 })
        .sum::<usize>();
    let depth = (leading_spaces / 2).min(4);
    px((depth as f32) * 14.0)
}

fn render_code_block(code_lines: &[&ParsedLine], theme: &Theme) -> AnyElement {
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();

    for (idx, line) in code_lines.iter().enumerate() {
        if idx > 0 {
            text.push('\n');
        }
        let line_offset = text.len();
        let (line_text, line_highlights) =
            build_inline_styled_text(&line.spans, theme, theme.code_block_text);
        text.push_str(&line_text);
        for (range, style) in line_highlights {
            highlights.push((
                (line_offset + range.start)..(line_offset + range.end),
                style,
            ));
        }
    }

    let styled = if highlights.is_empty() {
        StyledText::new(text)
    } else {
        StyledText::new(text).with_highlights(highlights)
    };

    div()
        .w_full()
        .px(Spacing::SM)
        .py(Spacing::XS)
        .rounded(Radius::SM)
        .bg(theme.code_block_bg)
        .text_size(FontSize::CAPTION)
        .line_height(LineHeight::SM)
        .text_color(theme.code_block_text)
        .child(styled)
        .into_any_element()
}

fn render_parsed_line(line: &ParsedLine, theme: &Theme) -> Option<AnyElement> {
    let base_color = if line.quote.is_some() {
        theme.quote_text
    } else {
        theme.text_primary
    };

    let element: AnyElement = match &line.kind {
        BlockKind::Heading { level } => {
            let (font_size, line_height, color) = match level {
                1 => (FontSize::TITLE, LineHeight::TITLE, theme.heading_h1),
                2 => (FontSize::SUBTITLE, LineHeight::SUBTITLE, theme.heading_h2),
                3 => (FontSize::BODY, LineHeight::BODY, theme.heading_h3),
                _ => (FontSize::SM, LineHeight::SM, theme.heading_h4),
            };
            div()
                .w_full()
                .pt(Spacing::XS)
                .text_size(font_size)
                .line_height(line_height)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(styled_text_from_spans(&line.spans, theme, color))
                .into_any_element()
        }
        BlockKind::BulletList => {
            let indent = list_indent_px(&line.raw_text);
            div()
                .w_full()
                .pl(indent)
                .flex()
                .flex_row()
                .items_start()
                .gap(Spacing::SM)
                .child(
                    div()
                        .flex_none()
                        .text_size(FontSize::SM)
                        .line_height(LineHeight::SM)
                        .text_color(theme.list_marker)
                        .child("•"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(FontSize::SM)
                        .line_height(LineHeight::SM)
                        .text_color(base_color)
                        .child(styled_text_from_spans(&line.spans, theme, base_color)),
                )
                .into_any_element()
        }
        BlockKind::OrderedList { num } => {
            let indent = list_indent_px(&line.raw_text);
            div()
                .w_full()
                .pl(indent)
                .flex()
                .flex_row()
                .items_start()
                .gap(Spacing::SM)
                .child(
                    div()
                        .flex_none()
                        .text_size(FontSize::SM)
                        .line_height(LineHeight::SM)
                        .text_color(theme.list_marker)
                        .child(format!("{num}.")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(FontSize::SM)
                        .line_height(LineHeight::SM)
                        .text_color(base_color)
                        .child(styled_text_from_spans(&line.spans, theme, base_color)),
                )
                .into_any_element()
        }
        BlockKind::TaskList { checked } => {
            let indent = list_indent_px(&line.raw_text);
            let marker = if *checked { "☑" } else { "☐" };
            let marker_color = if *checked {
                theme.text_accent
            } else {
                theme.list_marker
            };
            div()
                .w_full()
                .pl(indent)
                .flex()
                .flex_row()
                .items_start()
                .gap(Spacing::SM)
                .child(
                    div()
                        .flex_none()
                        .text_size(FontSize::SM)
                        .line_height(LineHeight::SM)
                        .text_color(marker_color)
                        .child(marker),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(FontSize::SM)
                        .line_height(LineHeight::SM)
                        .text_color(base_color)
                        .child(styled_text_from_spans(&line.spans, theme, base_color)),
                )
                .into_any_element()
        }
        BlockKind::ThematicBreak => div()
            .w_full()
            .my(Spacing::XS)
            .h(px(1.0))
            .bg(theme.thematic_break)
            .into_any_element(),
        BlockKind::CodeBlock { .. }
        | BlockKind::CodeBlockContent
        | BlockKind::MermaidBlock { .. }
        | BlockKind::MathBlock { .. } => return None,
        _ => {
            let (text, highlights) = build_inline_styled_text(&line.spans, theme, base_color);
            if text.trim().is_empty() {
                return None;
            }
            let styled = if highlights.is_empty() {
                StyledText::new(text)
            } else {
                StyledText::new(text).with_highlights(highlights)
            };
            div()
                .w_full()
                .text_size(FontSize::SM)
                .line_height(LineHeight::SM)
                .text_color(base_color)
                .child(styled)
                .into_any_element()
        }
    };

    if line.quote.is_some() {
        Some(
            div()
                .w_full()
                .border_l(px(2.0))
                .border_color(theme.quote_border)
                .pl(Spacing::SM)
                .child(element)
                .into_any_element(),
        )
    } else {
        Some(element)
    }
}

/// Renders short, bounded Markdown source text as read-only GPUI elements by reusing
/// [`MarkdownScanner::scan_source`] and [`Theme`].
///
/// **Usage restriction**: Intended only for small UI surfaces (e.g. changelogs, notices,
/// short help snippets). Performs an eager full-text scan and builds one GPUI element per
/// block without virtualization—never use this for arbitrary user documents or long buffers.
pub fn render_markdown_blocks(markdown: &str, theme: &Theme) -> Vec<AnyElement> {
    let lines: Vec<String> = markdown.lines().map(ToOwned::to_owned).collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let parsed = MarkdownScanner::scan_source(&lines);
    let mut elements: Vec<AnyElement> = Vec::new();
    let mut i = 0;

    while i < parsed.len() {
        match parsed[i].kind {
            BlockKind::CodeBlockContent => {
                let start = i;
                while i < parsed.len() && matches!(parsed[i].kind, BlockKind::CodeBlockContent) {
                    i += 1;
                }
                let code_lines: Vec<&ParsedLine> = parsed[start..i].iter().collect();
                elements.push(render_code_block(&code_lines, theme));
            }
            _ => {
                if let Some(el) = render_parsed_line(&parsed[i], theme) {
                    elements.push(el);
                }
                i += 1;
            }
        }
    }

    elements
}

#[cfg(test)]
mod tests {
    use gpui::FontWeight;

    use super::{build_inline_styled_text, render_markdown_blocks};
    use crate::markdown::{BlockKind, MarkdownScanner};
    use crate::theme::DEFAULT_THEME;

    #[test]
    fn inline_projection_hides_markers_and_maps_styles() {
        let lines =
            vec!["- **Dual-Mode**: toggle `Ctrl+E` and [docs](https://example.com)".to_string()];
        let parsed = MarkdownScanner::scan_source(&lines);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, BlockKind::BulletList);

        let (text, highlights) =
            build_inline_styled_text(&parsed[0].spans, &DEFAULT_THEME, DEFAULT_THEME.text_primary);
        assert_eq!(text, "Dual-Mode: toggle Ctrl+E and docs");
        assert!(highlights.iter().any(|(r, s)| {
            &text[r.clone()] == "Dual-Mode" && s.font_weight == Some(FontWeight::SEMIBOLD)
        }));
        assert!(highlights.iter().any(|(r, s)| {
            &text[r.clone()] == "Ctrl+E"
                && s.color == Some(DEFAULT_THEME.inline_code_fg)
                && s.background_color == Some(DEFAULT_THEME.inline_code_bg)
        }));
        assert!(highlights.iter().any(|(r, s)| {
            &text[r.clone()] == "docs"
                && s.color == Some(DEFAULT_THEME.link_fg)
                && s.underline.is_some()
        }));
    }

    #[test]
    fn heading_markers_are_hidden_in_projection() {
        let lines = vec!["### Added".to_string()];
        let parsed = MarkdownScanner::scan_source(&lines);
        assert_eq!(parsed[0].kind, BlockKind::Heading { level: 3 });

        let (text, _) =
            build_inline_styled_text(&parsed[0].spans, &DEFAULT_THEME, DEFAULT_THEME.heading_h3);
        assert_eq!(text, "Added");
    }

    #[test]
    fn render_markdown_blocks_handles_headings_lists_and_code() {
        let md = "### Added\n\n- **Fast** engine\n\n```rust\nlet x = 1;\n```\n";
        let blocks = render_markdown_blocks(md, &DEFAULT_THEME);
        assert_eq!(blocks.len(), 3);
    }
}
