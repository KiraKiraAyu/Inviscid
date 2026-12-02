use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxToken {
    Keyword,
    Function,
    Type,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
    Variable,
    Attribute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkerKind {
    /// Inline syntax delimiters (`*`, `**`, `~~`, `` ` ``, `![`, `](img)`, etc.).
    Syntax,
    /// Delimiters belonging to a link itself (`[`, `](url)`, `<`, `>`).
    Link,
    /// CommonMark backslash escape prefix (`\`) before ASCII punctuation.
    Escape,
    /// Block-level prefixes (`# `, `> `, `- `, `---`, etc.) hidden in live mode.
    HiddenBlock,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InlineSpan {
    pub text: String,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_code: bool,
    pub is_strikethrough: bool,
    pub is_link: bool,
    pub link_url: Option<String>,
    pub link_range: Option<(usize, usize)>,
    pub is_image: bool,
    pub image_url: Option<String>,
    pub marker: Option<MarkerKind>,
    pub syntax_token: Option<SyntaxToken>,
    pub group_range: (usize, usize),
    pub span_range: (usize, usize),
    pub(crate) math: Option<MathSpan>,
    pub(crate) mermaid: Option<MermaidSpan>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MathSpan {
    pub(crate) tex: String,
    pub(crate) source: String,
    pub(crate) rendered: crate::math::MathSvg,
    pub(crate) is_display: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MermaidSpan {
    pub(crate) rendered: crate::mermaid::MermaidSvg,
}

impl InlineSpan {
    pub fn plain(text: impl Into<String>, range: (usize, usize)) -> Self {
        Self {
            text: text.into(),
            group_range: range,
            span_range: range,
            ..Default::default()
        }
    }

    pub fn syntax(
        text: impl Into<String>,
        range: (usize, usize),
        syntax_token: Option<SyntaxToken>,
    ) -> Self {
        Self {
            text: text.into(),
            syntax_token,
            group_range: range,
            span_range: range,
            ..Default::default()
        }
    }

    pub(crate) fn math(
        source: impl Into<String>,
        tex: impl Into<String>,
        range: (usize, usize),
        rendered: crate::math::MathSvg,
        is_display: bool,
    ) -> Self {
        let source = source.into();
        Self {
            text: source.clone(),
            group_range: range,
            span_range: range,
            math: Some(MathSpan {
                tex: tex.into(),
                source,
                rendered,
                is_display,
            }),
            ..Default::default()
        }
    }

    pub(crate) fn mermaid_diagram(rendered: crate::mermaid::MermaidSvg) -> Self {
        Self {
            mermaid: Some(MermaidSpan { rendered }),
            ..Default::default()
        }
    }

    pub fn hidden_marker(
        text: impl Into<String>,
        group_range: (usize, usize),
        span_range: (usize, usize),
    ) -> Self {
        Self {
            text: text.into(),
            marker: Some(MarkerKind::HiddenBlock),
            group_range,
            span_range,
            ..Default::default()
        }
    }

    pub const fn is_marker(&self) -> bool {
        self.marker.is_some()
    }

    pub const fn is_escape_marker(&self) -> bool {
        matches!(self.marker, Some(MarkerKind::Escape))
    }

    pub const fn is_hidden_in_live(&self) -> bool {
        matches!(self.marker, Some(MarkerKind::HiddenBlock))
    }

    pub(crate) fn shift(&mut self, offset: usize) {
        self.group_range.0 += offset;
        self.group_range.1 += offset;
        self.span_range.0 += offset;
        self.span_range.1 += offset;
        if let Some(range) = &mut self.link_range {
            range.0 += offset;
            range.1 += offset;
        }
    }

    pub fn is_visible(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        self.is_visible_for_selection(is_active_line, cursor_col, is_source_mode, false)
    }

    pub fn is_visible_for_selection(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
        is_selection_disclosure: bool,
    ) -> bool {
        if is_source_mode {
            return true;
        }
        let Some(marker) = self.marker else {
            return true;
        };
        if marker == MarkerKind::HiddenBlock {
            return false;
        }
        if self.is_image {
            return is_active_line;
        }
        if is_active_line {
            cursor_col >= self.group_range.0
                && if is_selection_disclosure {
                    cursor_col < self.group_range.1
                } else {
                    cursor_col <= self.group_range.1
                }
        } else {
            false
        }
    }

    pub(crate) fn rendered_text(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> Cow<'_, str> {
        let Some(math) = &self.math else {
            return Cow::Borrowed(&self.text);
        };

        if self.math_is_disclosed(is_active_line, cursor_col, is_source_mode) {
            return Cow::Borrowed(&self.text);
        }

        let placeholder_count = (math.rendered.width_milli_em as f32 * crate::math::MATH_SCALE
            / 200.0)
            .ceil()
            .clamp(1.0, 3072.0) as usize;
        Cow::Owned("\u{202f}".repeat(placeholder_count))
    }

    pub(crate) fn math_is_disclosed(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        self.math.is_some()
            && (is_source_mode
                || (is_active_line
                    && cursor_col >= self.group_range.0
                    && cursor_col <= self.group_range.1))
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct InlineStyleContext<'a> {
    is_bold: bool,
    is_italic: bool,
    is_strikethrough: bool,
    is_link: bool,
    link_url: Option<&'a str>,
    link_range: Option<(usize, usize)>,
    skip_uncached_math: bool,
}

impl InlineStyleContext<'_> {
    fn make_span(
        &self,
        text: impl Into<String>,
        group_range: (usize, usize),
        span_range: (usize, usize),
        marker: Option<MarkerKind>,
    ) -> InlineSpan {
        InlineSpan {
            text: text.into(),
            is_bold: self.is_bold,
            is_italic: self.is_italic,
            is_strikethrough: self.is_strikethrough,
            is_link: self.is_link,
            link_url: self.link_url.map(str::to_string),
            link_range: self.link_range,
            marker,
            group_range,
            span_range,
            ..Default::default()
        }
    }

    fn make_code_span(
        &self,
        text: impl Into<String>,
        group_range: (usize, usize),
        span_range: (usize, usize),
        marker: Option<MarkerKind>,
    ) -> InlineSpan {
        let mut span = self.make_span(text, group_range, span_range, marker);
        span.is_code = true;
        span
    }

    fn make_math_span(
        &self,
        source: String,
        tex: String,
        range: (usize, usize),
        rendered: crate::math::MathSvg,
        is_display: bool,
    ) -> InlineSpan {
        let mut span = InlineSpan::math(source, tex, range, rendered, is_display);
        span.is_bold = self.is_bold;
        span.is_italic = self.is_italic;
        span.is_strikethrough = self.is_strikethrough;
        span.is_link = self.is_link;
        span.link_url = self.link_url.map(str::to_string);
        span.link_range = self.link_range;
        span
    }
}

/// Removes CommonMark 2.4 escape backslashes immediately preceding ASCII punctuation.
pub(crate) fn unescape_ascii_punctuation(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
            && next.is_ascii_punctuation()
        {
            out.push(chars.next().unwrap());
        } else {
            out.push(ch);
        }
    }
    out
}

fn find_unescaped_close(
    chars: &[char],
    start: usize,
    target: char,
    skip_code: bool,
) -> Option<usize> {
    let len = chars.len();
    let mut j = start;
    while j < len {
        if chars[j] == '\\' && j + 1 < len && chars[j + 1].is_ascii_punctuation() {
            j += 2;
            continue;
        }
        if skip_code
            && chars[j] == '`'
            && let Some(next_j) = find_matching_code_span(chars, j)
        {
            j = next_j;
            continue;
        }
        if chars[j] == target {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn find_link_destination_end(chars: &[char], start: usize) -> Option<usize> {
    let len = chars.len();
    let mut j = start;
    let mut paren_depth = 1usize;
    while j < len {
        if chars[j] == '\\' && j + 1 < len && chars[j + 1].is_ascii_punctuation() {
            j += 2;
            continue;
        }
        match chars[j] {
            '(' => paren_depth += 1,
            ')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn find_matching_code_span(chars: &[char], start: usize) -> Option<usize> {
    if start >= chars.len() || chars[start] != '`' {
        return None;
    }
    let tick_count = chars[start..].iter().take_while(|&&c| c == '`').count();
    if tick_count >= 3 {
        return None;
    }
    let mut j = start + tick_count;
    while j + tick_count <= chars.len() {
        if chars[j..(j + tick_count)].iter().all(|&c| c == '`')
            && (j + tick_count == chars.len() || chars[j + tick_count] != '`')
            && (j == 0 || chars[j - 1] != '`')
        {
            return Some(j + tick_count);
        }
        j += 1;
    }
    None
}

fn is_escaped(chars: &[char], index: usize) -> bool {
    let mut slash_count = 0;
    let mut cursor = index;
    while cursor > 0 && chars[cursor - 1] == '\\' {
        slash_count += 1;
        cursor -= 1;
    }
    slash_count % 2 == 1
}

fn find_matching_math_span(
    chars: &[char],
    start: usize,
    delimiter_len: usize,
) -> Option<(usize, usize)> {
    let len = chars.len();
    let mut cursor = start + delimiter_len;
    while cursor + delimiter_len <= len {
        if chars[cursor] == '`'
            && let Some(next) = find_matching_code_span(chars, cursor)
        {
            cursor = next;
            continue;
        }

        if chars[cursor] == '$' && is_escaped(chars, cursor) {
            cursor += 1;
            continue;
        }

        if delimiter_len == 2 {
            if cursor + 1 < len
                && chars[cursor] == '$'
                && chars[cursor + 1] == '$'
                && !is_escaped(chars, cursor)
                && (cursor == 0 || chars[cursor - 1] != '$')
                && (cursor + 2 == len || chars[cursor + 2] != '$')
            {
                return Some((cursor, cursor + 2));
            }
        } else if chars[cursor] == '$'
            && !is_escaped(chars, cursor)
            && (cursor == 0 || chars[cursor - 1] != '$')
            && (cursor + 1 == len || chars[cursor + 1] != '$')
        {
            return Some((cursor, cursor + 1));
        }
        cursor += 1;
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DelimiterStyle {
    BoldItalic,
    Bold,
    Strikethrough,
    Italic,
}

fn find_closing_delimiter(chars: &[char], start: usize, ch: char, m_len: usize) -> Option<usize> {
    let len = chars.len();
    let mut j = start;

    while j + m_len <= len {
        if chars[j] == '\\' && j + 1 < len && chars[j + 1].is_ascii_punctuation() {
            j += 2;
            continue;
        }

        if chars[j] == '`'
            && let Some(next_j) = find_matching_code_span(chars, j)
        {
            j = next_j;
            continue;
        }

        if chars[j..j + m_len].iter().all(|&c| c == ch) {
            let prev_is_same = j > 0 && chars[j - 1] == ch && !is_escaped(chars, j - 1);
            let is_isolated = match m_len {
                1 => !prev_is_same && (j + 1 == len || chars[j + 1] != ch),
                2 if ch == '*' || ch == '_' => {
                    !prev_is_same && (j + 2 == len || chars[j + 2] != ch)
                }
                _ => true,
            };

            if is_isolated {
                return Some(j);
            }
        }
        j += 1;
    }
    None
}

struct DelimitedSpan<'a> {
    open_marker: &'a str,
    close_marker: &'a str,
    inner_text: &'a str,
    start_idx: usize,
    inner_start: usize,
    inner_end: usize,
    end_idx: usize,
    marker_kind: MarkerKind,
}

fn push_delimited_with_nesting<'a, F>(
    spans: &mut Vec<InlineSpan>,
    delim: DelimitedSpan<'_>,
    base_offset: usize,
    ctx: InlineStyleContext<'a>,
    style_update: F,
    depth: usize,
) where
    F: FnOnce(&mut InlineStyleContext<'a>, (usize, usize)),
{
    let group_start = base_offset + delim.start_idx;
    let group_end = base_offset + delim.end_idx;
    let mut inner_ctx = ctx;
    style_update(&mut inner_ctx, (group_start, group_end));

    spans.push(inner_ctx.make_span(
        delim.open_marker,
        (group_start, group_end),
        (
            base_offset + delim.start_idx,
            base_offset + delim.inner_start,
        ),
        Some(delim.marker_kind),
    ));

    if !delim.inner_text.is_empty() {
        if depth < 8 {
            let mut inner_spans = parse_inline_spans_internal(
                delim.inner_text,
                base_offset + delim.inner_start,
                inner_ctx,
                depth + 1,
            );
            if let Some(first) = inner_spans.first_mut()
                && !first.is_marker()
            {
                first.group_range.0 = group_start;
            }
            if let Some(last) = inner_spans.last_mut()
                && !last.is_marker()
            {
                last.group_range.1 = group_end;
            }
            spans.append(&mut inner_spans);
        } else {
            spans.push(inner_ctx.make_span(
                delim.inner_text,
                (group_start, group_end),
                (
                    base_offset + delim.inner_start,
                    base_offset + delim.inner_end,
                ),
                None,
            ));
        }
    }

    spans.push(inner_ctx.make_span(
        delim.close_marker,
        (group_start, group_end),
        (base_offset + delim.inner_end, base_offset + delim.end_idx),
        Some(delim.marker_kind),
    ));
}

pub fn parse_inline_spans(text: &str, base_offset: usize) -> Vec<InlineSpan> {
    parse_inline_spans_internal(text, base_offset, InlineStyleContext::default(), 0)
}

pub(crate) fn parse_inline_spans_with_render(
    text: &str,
    base_offset: usize,
    allow_math_render: bool,
) -> Vec<InlineSpan> {
    let mut ctx = InlineStyleContext::default();
    ctx.skip_uncached_math = !allow_math_render;
    parse_inline_spans_internal(text, base_offset, ctx, 0)
}

#[cfg(test)]
mod math_placeholder_tests {
    use super::parse_inline_spans;

    #[test]
    fn inline_math_placeholder_reserves_scaled_formula_width() {
        let spans = parse_inline_spans(r"$\omega$", 0);
        let span = spans.iter().find(|span| span.math.is_some()).unwrap();
        let math = span.math.as_ref().unwrap();
        let placeholder = span.rendered_text(false, 0, false);
        let expected =
            (math.rendered.width_milli_em as f32 * crate::math::MATH_SCALE / 200.0).ceil() as usize;

        assert_eq!(placeholder.chars().count(), expected);
    }

    #[test]
    fn inline_image_populates_structured_image_url() {
        let spans = parse_inline_spans("Before ![alt text](images/pic.png) after", 0);
        let image_spans: Vec<_> = spans.iter().filter(|span| span.is_image).collect();
        assert_eq!(image_spans.len(), 3);
        assert_eq!(image_spans[0].text, "![");
        assert_eq!(image_spans[1].text, "alt text");
        assert_eq!(image_spans[2].text, "](images/pic.png)");
        for span in &image_spans {
            assert_eq!(span.image_url.as_deref(), Some("images/pic.png"));
        }
        assert!(spans[0].image_url.is_none());
        assert!(spans.last().unwrap().image_url.is_none());

        let empty_alt = parse_inline_spans("![](empty.svg)", 0);
        let empty_alt_images: Vec<_> = empty_alt.iter().filter(|span| span.is_image).collect();
        assert_eq!(empty_alt_images.len(), 2);
        assert_eq!(empty_alt_images[0].text, "![");
        assert_eq!(empty_alt_images[1].text, "](empty.svg)");
        for span in &empty_alt_images {
            assert_eq!(span.image_url.as_deref(), Some("empty.svg"));
        }
    }
}

fn parse_inline_spans_internal(
    text: &str,
    base_offset: usize,
    ctx: InlineStyleContext,
    depth: usize,
) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0;

    let mut normal_buffer = String::new();
    let mut normal_start = 0;

    let flush_normal = |buf: &mut String, start: usize, end: usize, spans: &mut Vec<InlineSpan>| {
        if !buf.is_empty() {
            let range = (base_offset + start, base_offset + end);
            spans.push(ctx.make_span(std::mem::take(buf), range, range, None));
        }
    };

    while i < len {
        // CommonMark 2.4 backslash escape (`\` + ASCII punctuation).
        if chars[i] == '\\' && i + 1 < len && chars[i + 1].is_ascii_punctuation() {
            flush_normal(&mut normal_buffer, normal_start, i, &mut spans);
            let group_start = base_offset + i;
            let group_end = base_offset + i + 2;
            spans.push(ctx.make_span(
                "\\",
                (group_start, group_end),
                (group_start, base_offset + i + 1),
                Some(MarkerKind::Escape),
            ));
            spans.push(ctx.make_span(
                chars[i + 1].to_string(),
                (group_start, group_end),
                (base_offset + i + 1, group_end),
                None,
            ));
            i += 2;
            normal_start = i;
            continue;
        }

        // Inline code (`code` or ``code``)
        if chars[i] == '`' {
            let tick_count = chars[i..].iter().take_while(|&&c| c == '`').count();
            if tick_count >= 3 {
                normal_buffer.extend(std::iter::repeat_n('`', tick_count));
                i += tick_count;
                continue;
            }

            if let Some(close_end) = find_matching_code_span(&chars, i) {
                let end_idx = close_end - tick_count;
                if end_idx > i + tick_count {
                    flush_normal(&mut normal_buffer, normal_start, i, &mut spans);

                    let marker_str = "`".repeat(tick_count);
                    let code_text: String = chars[(i + tick_count)..end_idx].iter().collect();
                    let group_start = base_offset + i;
                    let group_end = base_offset + close_end;

                    spans.push(ctx.make_code_span(
                        marker_str.clone(),
                        (group_start, group_end),
                        (group_start, base_offset + i + tick_count),
                        Some(MarkerKind::Syntax),
                    ));
                    spans.push(ctx.make_code_span(
                        code_text,
                        (group_start, group_end),
                        (base_offset + i + tick_count, base_offset + end_idx),
                        None,
                    ));
                    spans.push(ctx.make_code_span(
                        marker_str,
                        (group_start, group_end),
                        (base_offset + end_idx, group_end),
                        Some(MarkerKind::Syntax),
                    ));

                    i = close_end;
                    normal_start = i;
                    continue;
                }
            }
        }

        // LaTeX math: `$...$` inline and `$$...$$` display style.
        if chars[i] == '$' && !is_escaped(&chars, i) {
            let delimiter_len = if i + 1 < len && chars[i + 1] == '$' {
                2
            } else {
                1
            };
            if let Some((close_start, end_idx)) = find_matching_math_span(&chars, i, delimiter_len)
            {
                let tex: String = chars[i + delimiter_len..close_start].iter().collect();
                let is_display = delimiter_len == 2;
                let source: String = chars[i..end_idx].iter().collect();
                flush_normal(&mut normal_buffer, normal_start, i, &mut spans);
                let range = (base_offset + i, base_offset + end_idx);
                let rendered = if ctx.skip_uncached_math {
                    crate::math::get_cached_latex(&tex, is_display)
                } else {
                    crate::math::prepare_latex(&tex, is_display)
                };
                if let Some(rendered) = rendered {
                    spans.push(ctx.make_math_span(source, tex, range, rendered, is_display));
                } else {
                    spans.push(ctx.make_span(source, range, range, None));
                }
                i = end_idx;
                normal_start = i;
                continue;
            }
        }

        // Inline images ![alt](url)
        if i + 1 < len
            && chars[i] == '!'
            && chars[i + 1] == '['
            && let Some(close_bracket) = find_unescaped_close(&chars, i + 2, ']', true)
            && close_bracket + 1 < len
            && chars[close_bracket + 1] == '('
            && let Some(close_paren) = find_link_destination_end(&chars, close_bracket + 2)
        {
            flush_normal(&mut normal_buffer, normal_start, i, &mut spans);

            let alt_text: String = chars[(i + 2)..close_bracket].iter().collect();
            let raw_url: String = chars[(close_bracket + 2)..close_paren].iter().collect();
            let url = unescape_ascii_punctuation(&raw_url);
            let close_str: String = chars[close_bracket..=close_paren].iter().collect();
            let group_start = base_offset + i;
            let group_end = base_offset + close_paren + 1;

            spans.push(InlineSpan {
                text: "![".to_string(),
                is_image: true,
                image_url: Some(url.clone()),
                marker: Some(MarkerKind::Syntax),
                group_range: (group_start, group_end),
                span_range: (group_start, base_offset + i + 2),
                ..Default::default()
            });

            if !alt_text.is_empty() {
                spans.push(InlineSpan {
                    text: alt_text,
                    is_image: true,
                    image_url: Some(url.clone()),
                    group_range: (group_start, group_end),
                    span_range: (base_offset + i + 2, base_offset + close_bracket),
                    ..Default::default()
                });
            }

            spans.push(InlineSpan {
                text: close_str,
                is_image: true,
                image_url: Some(url),
                marker: Some(MarkerKind::Syntax),
                group_range: (group_start, group_end),
                span_range: (base_offset + close_bracket, group_end),
                ..Default::default()
            });

            i = close_paren + 1;
            normal_start = i;
            continue;
        }

        // Links [text](url)
        if !ctx.is_link
            && chars[i] == '['
            && let Some(close_bracket) = find_unescaped_close(&chars, i + 1, ']', true)
            && close_bracket + 1 < len
            && chars[close_bracket + 1] == '('
            && let Some(close_paren) = find_link_destination_end(&chars, close_bracket + 2)
        {
            flush_normal(&mut normal_buffer, normal_start, i, &mut spans);

            let link_text: String = chars[(i + 1)..close_bracket].iter().collect();
            let raw_url: String = chars[(close_bracket + 2)..close_paren].iter().collect();
            let url = unescape_ascii_punctuation(&raw_url);
            let close_str: String = chars[close_bracket..=close_paren].iter().collect();

            push_delimited_with_nesting(
                &mut spans,
                DelimitedSpan {
                    open_marker: "[",
                    close_marker: &close_str,
                    inner_text: &link_text,
                    start_idx: i,
                    inner_start: i + 1,
                    inner_end: close_bracket,
                    end_idx: close_paren + 1,
                    marker_kind: MarkerKind::Link,
                },
                base_offset,
                ctx,
                |c, link_range| {
                    c.is_link = true;
                    c.link_url = Some(&url);
                    c.link_range = Some(link_range);
                },
                depth,
            );

            i = close_paren + 1;
            normal_start = i;
            continue;
        }

        // Autolinks <http://...> or <https://...>
        if chars[i] == '<'
            && let Some(close_bracket) = chars[(i + 1)..]
                .iter()
                .position(|&c| c == '>')
                .map(|p| p + i + 1)
        {
            let inner: String = chars[(i + 1)..close_bracket].iter().collect();
            if inner.starts_with("http://")
                || inner.starts_with("https://")
                || inner.starts_with("mailto:")
                || (inner.contains('@') && !inner.contains(' '))
            {
                flush_normal(&mut normal_buffer, normal_start, i, &mut spans);

                let group_start = base_offset + i;
                let group_end = base_offset + close_bracket + 1;
                let mut link_ctx = ctx;
                link_ctx.is_link = true;
                link_ctx.link_url = Some(&inner);
                link_ctx.link_range = Some((group_start, group_end));

                spans.push(link_ctx.make_span(
                    "<",
                    (group_start, group_end),
                    (group_start, base_offset + i + 1),
                    Some(MarkerKind::Link),
                ));
                spans.push(link_ctx.make_span(
                    inner.clone(),
                    (group_start, group_end),
                    (base_offset + i + 1, base_offset + close_bracket),
                    None,
                ));
                spans.push(link_ctx.make_span(
                    ">",
                    (group_start, group_end),
                    (base_offset + close_bracket, group_end),
                    Some(MarkerKind::Link),
                ));

                i = close_bracket + 1;
                normal_start = i;
                continue;
            }
        }

        // Delimited inline styling: bold-italic (*** / ___), bold (** / __), strikethrough (~~), and italic (* / _)
        let delim_candidate = if (!ctx.is_bold || !ctx.is_italic)
            && i + 2 < len
            && ((chars[i] == '*' && chars[i + 1] == '*' && chars[i + 2] == '*')
                || (chars[i] == '_' && chars[i + 1] == '_' && chars[i + 2] == '_'))
        {
            Some((chars[i], 3, DelimiterStyle::BoldItalic))
        } else if !ctx.is_bold
            && i + 1 < len
            && ((chars[i] == '*' && chars[i + 1] == '*')
                || (chars[i] == '_' && chars[i + 1] == '_'))
        {
            Some((chars[i], 2, DelimiterStyle::Bold))
        } else if !ctx.is_strikethrough && i + 1 < len && chars[i] == '~' && chars[i + 1] == '~' {
            Some(('~', 2, DelimiterStyle::Strikethrough))
        } else if !ctx.is_italic && (chars[i] == '*' || chars[i] == '_') {
            Some((chars[i], 1, DelimiterStyle::Italic))
        } else {
            None
        };

        if let Some((ch, m_len, style)) = delim_candidate {
            let inner_start = i + m_len;
            if let Some(end_idx) = find_closing_delimiter(&chars, inner_start, ch, m_len)
                && end_idx > inner_start
            {
                flush_normal(&mut normal_buffer, normal_start, i, &mut spans);
                let marker_str: String = std::iter::repeat_n(ch, m_len).collect();
                let inner_text: String = chars[inner_start..end_idx].iter().collect();

                push_delimited_with_nesting(
                    &mut spans,
                    DelimitedSpan {
                        open_marker: &marker_str,
                        close_marker: &marker_str,
                        inner_text: &inner_text,
                        start_idx: i,
                        inner_start,
                        inner_end: end_idx,
                        end_idx: end_idx + m_len,
                        marker_kind: MarkerKind::Syntax,
                    },
                    base_offset,
                    ctx,
                    |c, _| match style {
                        DelimiterStyle::BoldItalic => {
                            c.is_bold = true;
                            c.is_italic = true;
                        }
                        DelimiterStyle::Bold => c.is_bold = true,
                        DelimiterStyle::Strikethrough => c.is_strikethrough = true,
                        DelimiterStyle::Italic => c.is_italic = true,
                    },
                    depth,
                );

                i = end_idx + m_len;
                normal_start = i;
                continue;
            }
        }

        normal_buffer.push(chars[i]);
        i += 1;
    }

    flush_normal(&mut normal_buffer, normal_start, len, &mut spans);
    spans
}
