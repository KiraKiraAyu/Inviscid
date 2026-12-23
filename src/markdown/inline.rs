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

/// Inline HTML text variants rendered with scaled typography or badge styling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InlineTextVariant {
    Sup,
    Sub,
    Small,
    Kbd,
}

impl InlineTextVariant {
    /// Font size multiplier relative to the surrounding line font size.
    #[inline]
    pub const fn font_scale(self) -> f32 {
        match self {
            Self::Sup | Self::Sub => 0.72,
            Self::Small => 0.82,
            Self::Kbd => 0.85,
        }
    }

    /// Baseline offset relative to the surrounding line font size (negative moves up).
    #[inline]
    pub const fn baseline_shift_em(self) -> f32 {
        match self {
            Self::Sup => -0.34,
            Self::Sub => 0.20,
            Self::Small | Self::Kbd => 0.0,
        }
    }

    /// Returns `true` when this variant renders with a rounded keycap badge.
    #[inline]
    pub const fn is_badge(self) -> bool {
        matches!(self, Self::Kbd)
    }

    /// Opening and closing HTML tags for serialization.
    #[inline]
    pub const fn html_tags(self) -> (&'static str, &'static str) {
        match self {
            Self::Sup => ("<sup>", "</sup>"),
            Self::Sub => ("<sub>", "</sub>"),
            Self::Small => ("<small>", "</small>"),
            Self::Kbd => ("<kbd>", "</kbd>"),
        }
    }
}

/// Resolved inline visual semantics shared by editor shaping, overlay painting,
/// HTML export, and read-only Markdown views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlinePresentation {
    pub variant: Option<InlineTextVariant>,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub underline: bool,
    pub mark: bool,
    pub code: bool,
}

impl InlinePresentation {
    /// Returns `true` when text should use the monospace font family.
    #[inline]
    pub const fn uses_monospace(self) -> bool {
        self.code || matches!(self.variant, Some(InlineTextVariant::Kbd))
    }

    /// Returns `true` when text uses inline-code foreground/background styling.
    #[inline]
    pub const fn shows_code_colors(self) -> bool {
        self.code || matches!(self.variant, Some(InlineTextVariant::Kbd))
    }

    /// Returns `true` when text displays the `<mark>` highlight background.
    #[inline]
    pub const fn shows_mark_background(self) -> bool {
        self.mark && !self.shows_code_colors()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkerKind {
    /// Inline syntax delimiters (`*`, `**`, `~~`, `` ` ``, `![`, `](img)`, etc.).
    Syntax,
    /// Delimiters belonging to a link itself (`[`, `](url)`, `<`, `>`).
    Link,
    /// An empty, named HTML anchor, disclosed at the caret like other inline syntax.
    Anchor,
    /// Single-line HTML comment (`<!-- ... -->`), hidden in live preview.
    Comment,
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
    pub(crate) is_hard_break: bool,
    pub is_strikethrough: bool,
    pub is_underline: bool,
    pub is_mark: bool,
    pub text_variant: Option<InlineTextVariant>,
    pub is_link: bool,
    pub link_url: Option<String>,
    pub link_range: Option<(usize, usize)>,
    pub is_image: bool,
    pub image_url: Option<String>,
    pub(crate) image_range: Option<(usize, usize)>,
    pub(crate) image_alt: Option<String>,
    pub(crate) image_size: Option<(Option<u32>, Option<u32>)>,
    pub marker: Option<MarkerKind>,
    pub syntax_token: Option<SyntaxToken>,
    pub group_range: (usize, usize),
    pub span_range: (usize, usize),
    pub(crate) entity_decoded: Option<String>,
    pub(crate) html_anchor_id: Option<String>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineImageRef {
    pub(crate) alt: String,
    pub(crate) url: String,
    pub(crate) size_hint: Option<(Option<u32>, Option<u32>)>,
    pub(crate) group_range: (usize, usize),
    pub(crate) span_indices: std::ops::Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InlineFlowSegment<'a> {
    Text {
        seg_idx: usize,
        span_indices: std::ops::Range<usize>,
        spans: &'a [InlineSpan],
    },
    Image(InlineImageRef),
}

#[inline]
pub(crate) fn has_inline_images(spans: &[InlineSpan]) -> bool {
    spans
        .iter()
        .any(|span| span.is_image && span.image_url.is_some())
}

/// Collects the contiguous inline image starting at `start_idx`, grouping by
/// per-image identity (`image_range`, falling back to `group_range`) rather than
/// outer style scope so sibling images inside `<small>` or `<a>` stay distinct.
pub(crate) fn collect_image_at(spans: &[InlineSpan], start_idx: usize) -> Option<InlineImageRef> {
    let span = spans.get(start_idx)?;
    if !span.is_image {
        return None;
    }
    let raw_url = span.image_url.as_deref()?;
    let img_key = span.image_range.unwrap_or(span.group_range);
    let mut alt = String::new();
    let mut explicit_alt: Option<String> = None;
    let mut size_hint: Option<(Option<u32>, Option<u32>)> = None;
    let mut scan = start_idx;
    while scan < spans.len()
        && spans[scan].is_image
        && spans[scan].image_range.unwrap_or(spans[scan].group_range) == img_key
    {
        if let Some(a) = &spans[scan].image_alt {
            explicit_alt = Some(a.clone());
        }
        if size_hint.is_none() && spans[scan].image_size.is_some() {
            size_hint = spans[scan].image_size;
        }
        if !spans[scan].is_marker() {
            alt.push_str(&spans[scan].text);
        }
        scan += 1;
    }
    Some(InlineImageRef {
        alt: explicit_alt.unwrap_or_else(|| unescape_ascii_punctuation(&alt)),
        url: raw_url.to_string(),
        size_hint,
        group_range: img_key,
        span_indices: start_idx..scan,
    })
}

pub(crate) fn collect_inline_images(spans: &[InlineSpan]) -> Vec<InlineImageRef> {
    let mut images = Vec::new();
    let mut idx = 0;
    while idx < spans.len() {
        if let Some(image) = collect_image_at(spans, idx) {
            idx = image.span_indices.end;
            images.push(image);
        } else {
            idx += 1;
        }
    }
    images
}

fn slice_has_collapsed_content(slice: &[InlineSpan]) -> bool {
    slice.iter().any(|span| {
        span.is_visible(false, 0, false) && (span.math.is_some() || !span.text.trim().is_empty())
    })
}

pub(crate) fn segment_spans_for_flow(spans: &[InlineSpan]) -> Vec<InlineFlowSegment<'_>> {
    if !has_inline_images(spans) {
        return vec![InlineFlowSegment::Text {
            seg_idx: 0,
            span_indices: 0..spans.len(),
            spans,
        }];
    }

    let images = collect_inline_images(spans);
    let mut segments = Vec::with_capacity(images.len() * 2 + 1);
    let mut cursor = 0usize;
    let mut seg_idx = 0usize;

    for img in images {
        let text_range = cursor..img.span_indices.start;
        let text_slice = &spans[text_range.clone()];
        if slice_has_collapsed_content(text_slice) {
            segments.push(InlineFlowSegment::Text {
                seg_idx,
                span_indices: text_range,
                spans: text_slice,
            });
            seg_idx += 1;
        }
        cursor = img.span_indices.end;
        segments.push(InlineFlowSegment::Image(img));
    }

    let tail_range = cursor..spans.len();
    let tail_slice = &spans[tail_range.clone()];
    if slice_has_collapsed_content(tail_slice) {
        segments.push(InlineFlowSegment::Text {
            seg_idx,
            span_indices: tail_range,
            spans: tail_slice,
        });
    }

    segments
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

    pub(crate) fn anchor_id(&self) -> Option<&str> {
        self.html_anchor_id.as_deref()
    }

    pub const fn is_escape_marker(&self) -> bool {
        matches!(self.marker, Some(MarkerKind::Escape))
    }

    pub const fn is_hidden_in_live(&self) -> bool {
        matches!(self.marker, Some(MarkerKind::HiddenBlock))
    }

    /// Canonical presentation semantics derived from this span's style flags and marker kind.
    #[inline]
    pub const fn presentation(&self) -> InlinePresentation {
        let suppress_decor = self.is_escape_marker();
        let is_content = self.marker.is_none();
        InlinePresentation {
            variant: if is_content { self.text_variant } else { None },
            bold: self.is_bold,
            italic: self.is_italic,
            strikethrough: self.is_strikethrough && !suppress_decor,
            underline: self.is_underline && !suppress_decor,
            mark: self.is_mark && is_content,
            code: self.is_code && is_content,
        }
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
        if let Some(range) = &mut self.image_range {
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

    #[inline]
    pub(crate) fn display_text(&self) -> &str {
        self.entity_decoded.as_deref().unwrap_or(&self.text)
    }

    #[inline]
    pub(crate) fn is_disclosed(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        is_source_mode
            || (is_active_line && (self.group_range.0..=self.group_range.1).contains(&cursor_col))
    }

    #[inline]
    pub(crate) fn is_collapsed_overlay_text(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        self.marker.is_none()
            && self.text_variant.is_some()
            && !self.is_hard_break
            && self.math.is_none()
            && !self.is_disclosed(is_active_line, cursor_col, is_source_mode)
    }

    #[inline]
    pub(crate) fn is_collapsed_entity(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        self.entity_decoded.is_some()
            && !self.is_disclosed(is_active_line, cursor_col, is_source_mode)
    }

    /// Returns `true` when this span is replaced by an `InlineAtom` during shaping.
    #[inline]
    pub(crate) fn uses_inline_atom(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        ((self.is_hard_break || self.math.is_some())
            && !self.is_disclosed(is_active_line, cursor_col, is_source_mode))
            || self.is_collapsed_overlay_text(is_active_line, cursor_col, is_source_mode)
    }

    pub(crate) fn rendered_text(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> Cow<'_, str> {
        if self.is_hard_break && !self.is_disclosed(is_active_line, cursor_col, is_source_mode) {
            // GPUI splits LF into separate layouts. Keep one layout per source line.
            return Cow::Borrowed("\u{2028}");
        }
        if self.uses_inline_atom(is_active_line, cursor_col, is_source_mode) {
            return Cow::Borrowed("\u{fffc}");
        }
        if self.is_collapsed_entity(is_active_line, cursor_col, is_source_mode) {
            return Cow::Borrowed(self.display_text());
        }

        Cow::Borrowed(&self.text)
    }

    pub(crate) fn is_collapsed_atom(
        &self,
        is_active_line: bool,
        cursor_col: usize,
        is_source_mode: bool,
    ) -> bool {
        self.uses_inline_atom(is_active_line, cursor_col, is_source_mode)
            || self.is_collapsed_entity(is_active_line, cursor_col, is_source_mode)
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct InlineStyleContext<'a> {
    is_bold: bool,
    is_italic: bool,
    is_strikethrough: bool,
    is_underline: bool,
    is_mark: bool,
    text_variant: Option<InlineTextVariant>,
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
            is_underline: self.is_underline,
            is_mark: self.is_mark,
            text_variant: self.text_variant,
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

    fn apply_emphasis(&self, span: &mut InlineSpan) {
        if self.is_bold {
            span.is_bold = true;
        }
        if self.is_italic {
            span.is_italic = true;
        }
        if self.is_strikethrough {
            span.is_strikethrough = true;
        }
        if self.is_underline {
            span.is_underline = true;
        }
        if self.is_mark {
            span.is_mark = true;
        }
        if span.text_variant.is_none() && self.text_variant.is_some() {
            span.text_variant = self.text_variant;
        }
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
        span.is_underline = self.is_underline;
        span.is_mark = self.is_mark;
        span.is_link = self.is_link;
        span.link_url = self.link_url.map(str::to_string);
        span.link_range = self.link_range;
        span
    }
}

/// Removes CommonMark 2.4 escape backslashes immediately preceding ASCII punctuation.
pub(crate) fn unescape_ascii_punctuation_chars(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            out.push(chars[i + 1]);
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Removes CommonMark 2.4 escape backslashes immediately preceding ASCII punctuation.
pub(crate) fn unescape_ascii_punctuation(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    unescape_ascii_punctuation_chars(&chars)
}

fn find_balanced_bracket_close(chars: &[char], start: usize) -> Option<usize> {
    let len = chars.len();
    let mut j = start;
    let mut bracket_depth = 1usize;
    while j < len {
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
        match chars[j] {
            '[' => bracket_depth += 1,
            ']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Parses `[...](...)` or `![...](...)` starting at `start`, returning
/// `(close_bracket_idx, close_paren_idx)` if valid.
fn parse_bracket_destination(
    chars: &[char],
    start: usize,
    is_image: bool,
) -> Option<(usize, usize)> {
    let len = chars.len();
    let content_start = if is_image {
        if start + 1 >= len || chars[start] != '!' || chars[start + 1] != '[' {
            return None;
        }
        start + 2
    } else {
        if start >= len || chars[start] != '[' {
            return None;
        }
        start + 1
    };

    let close_bracket = find_balanced_bracket_close(chars, content_start)?;
    if close_bracket + 1 >= len || chars[close_bracket + 1] != '(' {
        return None;
    }
    let close_paren = find_link_destination_end(chars, close_bracket + 2)?;
    Some((close_bracket, close_paren))
}

pub(crate) fn parse_image_at(chars: &[char], start: usize) -> Option<(usize, usize)> {
    parse_bracket_destination(chars, start, true)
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

impl DelimiterStyle {
    fn apply_to_context(self, ctx: &mut InlineStyleContext<'_>) {
        match self {
            DelimiterStyle::BoldItalic => {
                ctx.is_bold = true;
                ctx.is_italic = true;
            }
            DelimiterStyle::Bold => ctx.is_bold = true,
            DelimiterStyle::Strikethrough => ctx.is_strikethrough = true,
            DelimiterStyle::Italic => ctx.is_italic = true,
        }
    }

    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (DelimiterStyle::Bold, DelimiterStyle::Italic)
            | (DelimiterStyle::Italic, DelimiterStyle::Bold)
            | (DelimiterStyle::BoldItalic, _)
            | (_, DelimiterStyle::BoldItalic) => DelimiterStyle::BoldItalic,
            (DelimiterStyle::Bold, DelimiterStyle::Bold) => DelimiterStyle::Bold,
            (DelimiterStyle::Italic, DelimiterStyle::Italic) => DelimiterStyle::Italic,
            (DelimiterStyle::Strikethrough, _) | (_, DelimiterStyle::Strikethrough) => {
                DelimiterStyle::Strikethrough
            }
        }
    }
}

fn compute_delimiter_flanking(
    chars: &[char],
    run_start: usize,
    run_end: usize,
    ch: char,
) -> (bool, bool) {
    use super::unicode::{
        is_cjk_ambiguous_punct_svs, is_cjk_char, is_commonmark_punctuation,
        is_commonmark_whitespace, is_ideographic_vs, is_non_emoji_svs,
    };

    let before = (run_start > 0).then(|| chars[run_start - 1]);
    let after = (run_end < chars.len()).then(|| chars[run_end]);
    let before_ws = is_commonmark_whitespace(before);
    let after_ws = is_commonmark_whitespace(after);

    let before_char = before.filter(|_| !before_ws);
    let after_char = after.filter(|_| !after_ws);
    let after_punct = is_commonmark_punctuation(after_char);

    // Fast path when either side is whitespace: CJK checks cannot affect flankingness.
    if before_ws || after_ws {
        let before_punct_seq = match before_char {
            Some(c) if is_non_emoji_svs(c) => {
                let base = (run_start > 1).then(|| chars[run_start - 2]);
                is_commonmark_punctuation(base)
            }
            Some(c) => is_commonmark_punctuation(Some(c)),
            None => false,
        };
        let left_flanking = !after_ws && (!after_punct || before_ws || before_punct_seq);
        let right_flanking = !before_ws && (!before_punct_seq || after_ws || after_punct);
        return match ch {
            '_' => (
                left_flanking && (!right_flanking || before_punct_seq),
                right_flanking && (!left_flanking || after_punct),
            ),
            _ => (left_flanking, right_flanking),
        };
    }

    // Inspect preceding character (or base + non-emoji SVS sequence).
    let (before_punct_seq, before_cjk_seq, before_ivs) = match before_char {
        Some(c) if is_ideographic_vs(c) => (false, false, true),
        Some(c) if is_non_emoji_svs(c) => {
            if let Some(base) = (run_start > 1).then(|| chars[run_start - 2]) {
                let is_punct = is_commonmark_punctuation(Some(base));
                let is_cjk =
                    ch != '_' && (is_cjk_char(base) || is_cjk_ambiguous_punct_svs(base, c));
                (is_punct, is_cjk, false)
            } else {
                (false, false, false)
            }
        }
        Some(c) => (
            is_commonmark_punctuation(Some(c)),
            ch != '_' && is_cjk_char(c),
            false,
        ),
        None => unreachable!("before_ws is false"),
    };

    if ch == '_' {
        // Per tats-u/markdown-cjk-friendly, `_` opening/closing does not depend on CJK status;
        // only SVS punctuation sequences change Rules 2 and 6.
        let left_flanking = !after_punct || before_punct_seq;
        let right_flanking = !before_punct_seq || after_punct;
        return (
            left_flanking && (!right_flanking || before_punct_seq),
            right_flanking && (!left_flanking || after_punct),
        );
    }

    // For `*` and `~~`, check CJK status on the following character (including fullwidth
    // ambiguous quotation marks `‘’“”` + U+FE01).
    let after_cjk = match after_char {
        Some(c) => {
            is_cjk_char(c)
                || (after_punct
                    && run_end + 1 < chars.len()
                    && is_cjk_ambiguous_punct_svs(c, chars[run_end + 1]))
        }
        None => unreachable!("after_ws is false"),
    };

    // CJK-friendly flanking (simplified from tats-u/markdown-cjk-friendly):
    //   left  = !after_ws  && (!after_punct      || after_cjk || before_ws || before_punct_seq || before_cjk_seq || before_ivs)
    //   right = !before_ws && (!before_punct_seq || before_cjk_seq || after_ws || after_punct || after_cjk)
    let left_flanking =
        !after_punct || after_cjk || before_punct_seq || before_cjk_seq || before_ivs;
    let right_flanking = !before_punct_seq || before_cjk_seq || after_punct || after_cjk;
    (left_flanking, right_flanking)
}

#[derive(Clone, Copy, Debug)]
struct DelimiterRun {
    ch: char,
    orig_len: usize,
    start: usize,
    end: usize,
    can_open: bool,
    can_close: bool,
    consumed_left: usize,
    consumed_right: usize,
}

impl DelimiterRun {
    fn remaining(&self) -> usize {
        self.orig_len - self.consumed_left - self.consumed_right
    }
}

enum InlinePiece {
    Span(InlineSpan),
    Group(Vec<InlineSpan>),
    Delim(DelimiterRun),
}

#[derive(Clone, Copy, Debug)]
struct EmphasisMatch {
    open_piece: usize,
    open_start: usize,
    open_end: usize,
    close_piece: usize,
    close_start: usize,
    close_end: usize,
    style: DelimiterStyle,
}

struct StackNode {
    piece_idx: usize,
    prev: Option<usize>,
    next: Option<usize>,
    active: bool,
}

fn ch_slot(ch: char) -> usize {
    match ch {
        '*' => 0,
        '_' => 1,
        '~' => 2,
        _ => unreachable!(),
    }
}

fn process_emphasis(
    pieces: &mut [InlinePiece],
    delim_piece_indices: &[usize],
) -> Vec<EmphasisMatch> {
    if delim_piece_indices.is_empty() {
        return Vec::new();
    }

    let mut nodes: Vec<StackNode> = delim_piece_indices
        .iter()
        .enumerate()
        .map(|(idx, &piece_idx)| StackNode {
            piece_idx,
            prev: idx.checked_sub(1),
            next: (idx + 1 < delim_piece_indices.len()).then_some(idx + 1),
            active: true,
        })
        .collect();

    let mut openers_bottom: [[[Option<usize>; 2]; 3]; 3] = [[[None; 2]; 3]; 3];
    let mut matches: Vec<EmphasisMatch> = Vec::new();

    let unlink = |nodes: &mut [StackNode], idx: usize| {
        if !nodes[idx].active {
            return;
        }
        nodes[idx].active = false;
        let prev = nodes[idx].prev;
        let next = nodes[idx].next;
        if let Some(p) = prev {
            nodes[p].next = next;
        }
        if let Some(n) = next {
            nodes[n].prev = prev;
        }
    };

    let mut curr_opt = Some(0usize);
    while let Some(curr) = curr_opt {
        let closer_piece = nodes[curr].piece_idx;
        let closer = match &pieces[closer_piece] {
            InlinePiece::Delim(d) => *d,
            _ => unreachable!(),
        };

        if !closer.can_close || closer.remaining() == 0 {
            curr_opt = nodes[curr].next;
            continue;
        }

        let slot = ch_slot(closer.ch);
        let mod3 = closer.orig_len % 3;
        let can_open_idx = closer.can_open as usize;
        let bottom = openers_bottom[slot][mod3][can_open_idx];

        let mut search = nodes[curr].prev;
        let mut found_opener = None;
        while let Some(s) = search {
            let opener_piece = nodes[s].piece_idx;
            if let Some(bottom_piece) = bottom
                && opener_piece <= bottom_piece
            {
                break;
            }
            let opener = match &pieces[opener_piece] {
                InlinePiece::Delim(d) => *d,
                _ => unreachable!(),
            };
            if opener.can_open && opener.remaining() > 0 && opener.ch == closer.ch {
                // CommonMark 6.2 Rule 9/10 (Rule of 3):
                let rule_of_3_blocked = (opener.can_close || closer.can_open)
                    && (opener.orig_len + closer.orig_len) % 3 == 0
                    && (opener.orig_len % 3 != 0 || closer.orig_len % 3 != 0);
                if !rule_of_3_blocked {
                    found_opener = Some(s);
                    break;
                }
            }
            search = nodes[s].prev;
        }

        if let Some(opener_node) = found_opener {
            let opener_piece = nodes[opener_node].piece_idx;
            let closer_rem = closer.remaining();
            let (open_start, open_end, opener_rem_after) = match &mut pieces[opener_piece] {
                InlinePiece::Delim(opener) => {
                    let use_delims = if closer.ch == '~' {
                        2
                    } else if opener.remaining() >= 2 && closer_rem >= 2 {
                        2
                    } else {
                        1
                    };
                    let o_end = opener.end - opener.consumed_right;
                    let o_start = o_end - use_delims;
                    opener.consumed_right += use_delims;
                    (o_start, o_end, opener.remaining())
                }
                _ => unreachable!(),
            };

            let use_delims = open_end - open_start;
            let (close_start, close_end, closer_rem_after) = match &mut pieces[closer_piece] {
                InlinePiece::Delim(closer_mut) => {
                    let c_start = closer_mut.start + closer_mut.consumed_left;
                    let c_end = c_start + use_delims;
                    closer_mut.consumed_left += use_delims;
                    (c_start, c_end, closer_mut.remaining())
                }
                _ => unreachable!(),
            };

            let style = match (closer.ch, use_delims) {
                ('~', _) => DelimiterStyle::Strikethrough,
                (_, 2) => DelimiterStyle::Bold,
                _ => DelimiterStyle::Italic,
            };

            // Coalesce adjacent matches on the same opener/closer delimiter runs (e.g. `***...***`).
            if let Some(prev) = matches.last_mut()
                && prev.open_piece == opener_piece
                && prev.close_piece == closer_piece
                && open_end == prev.open_start
                && prev.close_end == close_start
            {
                prev.open_start = open_start;
                prev.close_end = close_end;
                prev.style = prev.style.combine(style);
            } else {
                matches.push(EmphasisMatch {
                    open_piece: opener_piece,
                    open_start,
                    open_end,
                    close_piece: closer_piece,
                    close_start,
                    close_end,
                    style,
                });
            }

            // Remove delimiters strictly between opener_node and curr.
            let mut between = nodes[opener_node].next;
            while let Some(b) = between {
                if b == curr {
                    break;
                }
                let next_b = nodes[b].next;
                unlink(&mut nodes, b);
                between = next_b;
            }

            if opener_rem_after == 0 {
                unlink(&mut nodes, opener_node);
            }
            if closer_rem_after == 0 {
                let next_curr = nodes[curr].next;
                unlink(&mut nodes, curr);
                curr_opt = next_curr;
            }
        } else {
            openers_bottom[slot][mod3][can_open_idx] = nodes[curr].prev.map(|p| nodes[p].piece_idx);
            let next_curr = nodes[curr].next;
            if !closer.can_open {
                unlink(&mut nodes, curr);
            }
            curr_opt = next_curr;
        }
    }

    matches.sort_by(|a, b| {
        a.open_start
            .cmp(&b.open_start)
            .then_with(|| b.close_end.cmp(&a.close_end))
    });
    matches
}

fn emit_unmatched_delim_literal(
    delim: &DelimiterRun,
    chars: &[char],
    emitted_until: &mut usize,
    base_offset: usize,
    ctx: InlineStyleContext,
    out: &mut Vec<InlineSpan>,
) {
    let lit_start = delim.start + delim.consumed_left;
    let lit_end = delim.end - delim.consumed_right;
    let start = (*emitted_until).max(lit_start);
    if start < lit_end {
        let lit: String = chars[start..lit_end].iter().collect();
        let range = (base_offset + start, base_offset + lit_end);
        out.push(ctx.make_span(lit, range, range, None));
        *emitted_until = lit_end;
    }
}

fn emit_emphasis_range(
    pieces: &[InlinePiece],
    chars: &[char],
    matches: &[EmphasisMatch],
    match_cursor: &mut usize,
    emitted_until: &mut usize,
    mut piece_idx: usize,
    piece_end: usize,
    base_offset: usize,
    ctx: InlineStyleContext,
    out: &mut Vec<InlineSpan>,
) {
    while piece_idx < piece_end {
        if *match_cursor < matches.len() && matches[*match_cursor].open_piece == piece_idx {
            while *match_cursor < matches.len() && matches[*match_cursor].open_piece == piece_idx {
                if let InlinePiece::Delim(delim) = &pieces[piece_idx] {
                    emit_unmatched_delim_literal(
                        delim,
                        chars,
                        emitted_until,
                        base_offset,
                        ctx,
                        out,
                    );
                }

                let m = matches[*match_cursor];
                *match_cursor += 1;

                let group = (base_offset + m.open_start, base_offset + m.close_end);
                let mut inner_ctx = ctx;
                m.style.apply_to_context(&mut inner_ctx);

                let open_text: String = chars[m.open_start..m.open_end].iter().collect();
                out.push(inner_ctx.make_span(
                    open_text,
                    group,
                    (base_offset + m.open_start, base_offset + m.open_end),
                    Some(MarkerKind::Syntax),
                ));
                *emitted_until = (*emitted_until).max(m.open_end);

                let inner_out_start = out.len();
                let next_piece = if *match_cursor < matches.len()
                    && matches[*match_cursor].open_piece == piece_idx
                {
                    piece_idx
                } else {
                    piece_idx + 1
                };
                emit_emphasis_range(
                    pieces,
                    chars,
                    matches,
                    match_cursor,
                    emitted_until,
                    next_piece,
                    m.close_piece,
                    base_offset,
                    inner_ctx,
                    out,
                );
                let inner_out_end = out.len();
                if inner_out_end > inner_out_start {
                    if !out[inner_out_start].is_marker() {
                        out[inner_out_start].group_range.0 = group.0;
                    }
                    if !out[inner_out_end - 1].is_marker() {
                        out[inner_out_end - 1].group_range.1 = group.1;
                    }
                }

                let close_text: String = chars[m.close_start..m.close_end].iter().collect();
                out.push(inner_ctx.make_span(
                    close_text,
                    group,
                    (base_offset + m.close_start, base_offset + m.close_end),
                    Some(MarkerKind::Syntax),
                ));
                *emitted_until = (*emitted_until).max(m.close_end);

                piece_idx = m.close_piece;
                if piece_idx == piece_end {
                    return;
                }
                if *match_cursor >= matches.len() || matches[*match_cursor].open_piece != piece_idx
                {
                    if let InlinePiece::Delim(delim) = &pieces[piece_idx] {
                        emit_unmatched_delim_literal(
                            delim,
                            chars,
                            emitted_until,
                            base_offset,
                            ctx,
                            out,
                        );
                    }
                    piece_idx += 1;
                    break;
                }
            }
            continue;
        }

        match &pieces[piece_idx] {
            InlinePiece::Span(span) => {
                let mut s = span.clone();
                ctx.apply_emphasis(&mut s);
                out.push(s);
            }
            InlinePiece::Group(group_spans) => {
                for span in group_spans {
                    let mut s = span.clone();
                    ctx.apply_emphasis(&mut s);
                    out.push(s);
                }
            }
            InlinePiece::Delim(delim) => {
                emit_unmatched_delim_literal(delim, chars, emitted_until, base_offset, ctx, out);
            }
        }
        piece_idx += 1;
    }
}

fn can_coalesce_plain(a: &InlineSpan, b: &InlineSpan) -> bool {
    a.marker.is_none()
        && b.marker.is_none()
        && !a.is_code
        && !b.is_code
        && !a.is_hard_break
        && !b.is_hard_break
        && !a.is_image
        && !b.is_image
        && a.entity_decoded.is_none()
        && b.entity_decoded.is_none()
        && a.html_anchor_id.is_none()
        && b.html_anchor_id.is_none()
        && a.math.is_none()
        && b.math.is_none()
        && a.mermaid.is_none()
        && b.mermaid.is_none()
        && a.syntax_token.is_none()
        && b.syntax_token.is_none()
        && a.group_range == a.span_range
        && b.group_range == b.span_range
        && a.span_range.1 == b.span_range.0
        && a.is_bold == b.is_bold
        && a.is_italic == b.is_italic
        && a.is_strikethrough == b.is_strikethrough
        && a.is_underline == b.is_underline
        && a.is_mark == b.is_mark
        && a.text_variant == b.text_variant
        && a.is_link == b.is_link
        && a.link_url == b.link_url
        && a.link_range == b.link_range
}

fn coalesce_plain_spans(spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    let mut out: Vec<InlineSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(prev) = out.last_mut()
            && can_coalesce_plain(prev, &span)
        {
            prev.text.push_str(&span.text);
            prev.span_range.1 = span.span_range.1;
            prev.group_range.1 = span.group_range.1;
        } else {
            out.push(span);
        }
    }
    out
}

pub fn parse_inline_spans(text: &str, base_offset: usize) -> Vec<InlineSpan> {
    let chars: Vec<char> = text.chars().collect();
    parse_inline_chars_internal(&chars, base_offset, InlineStyleContext::default(), 0)
}

pub(crate) fn parse_inline_spans_with_render(
    text: &str,
    base_offset: usize,
    allow_math_render: bool,
) -> Vec<InlineSpan> {
    let mut ctx = InlineStyleContext::default();
    ctx.skip_uncached_math = !allow_math_render;
    let chars: Vec<char> = text.chars().collect();
    parse_inline_chars_internal(&chars, base_offset, ctx, 0)
}

#[cfg(test)]
mod math_placeholder_tests {
    use super::parse_inline_spans;

    #[test]
    fn inline_math_placeholder_uses_atomic_object_replacement() {
        let spans = parse_inline_spans(r"$\omega$", 0);
        let span = spans.iter().find(|span| span.math.is_some()).unwrap();
        assert_eq!(span.rendered_text(false, 0, false), "\u{fffc}");
        assert_eq!(span.rendered_text(true, 1, false), r"$\omega$");
        assert_eq!(span.rendered_text(false, 0, true), r"$\omega$");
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

fn parse_inline_chars_internal(
    chars: &[char],
    base_offset: usize,
    ctx: InlineStyleContext,
    depth: usize,
) -> Vec<InlineSpan> {
    let len = chars.len();
    let mut i = 0;

    let mut pieces: Vec<InlinePiece> = Vec::new();
    let mut delim_piece_indices: Vec<usize> = Vec::new();
    let mut normal_buffer = String::new();
    let mut normal_start = 0;

    let flush_normal =
        |buf: &mut String, start: usize, end: usize, pieces: &mut Vec<InlinePiece>| {
            if !buf.is_empty() {
                let range = (base_offset + start, base_offset + end);
                pieces.push(InlinePiece::Span(ctx.make_span(
                    std::mem::take(buf),
                    range,
                    range,
                    None,
                )));
            }
        };

    while i < len {
        // CommonMark 2.4 backslash escape (`\` + ASCII punctuation).
        if chars[i] == '\\' && i + 1 < len && chars[i + 1].is_ascii_punctuation() {
            flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
            let group_start = base_offset + i;
            let group_end = base_offset + i + 2;
            pieces.push(InlinePiece::Span(ctx.make_span(
                "\\",
                (group_start, group_end),
                (group_start, base_offset + i + 1),
                Some(MarkerKind::Escape),
            )));
            pieces.push(InlinePiece::Span(ctx.make_span(
                chars[i + 1].to_string(),
                (group_start, group_end),
                (base_offset + i + 1, group_end),
                None,
            )));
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
                    flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);

                    let marker_str = "`".repeat(tick_count);
                    let code_text: String = chars[(i + tick_count)..end_idx].iter().collect();
                    let group_start = base_offset + i;
                    let group_end = base_offset + close_end;

                    pieces.push(InlinePiece::Span(ctx.make_code_span(
                        marker_str.clone(),
                        (group_start, group_end),
                        (group_start, base_offset + i + tick_count),
                        Some(MarkerKind::Syntax),
                    )));
                    pieces.push(InlinePiece::Span(ctx.make_code_span(
                        code_text,
                        (group_start, group_end),
                        (base_offset + i + tick_count, base_offset + end_idx),
                        None,
                    )));
                    pieces.push(InlinePiece::Span(ctx.make_code_span(
                        marker_str,
                        (group_start, group_end),
                        (base_offset + end_idx, group_end),
                        Some(MarkerKind::Syntax),
                    )));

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
                flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                let range = (base_offset + i, base_offset + end_idx);
                let rendered = if ctx.skip_uncached_math {
                    crate::math::get_cached_latex(&tex, is_display)
                } else {
                    crate::math::prepare_latex(&tex, is_display)
                };
                if let Some(rendered) = rendered {
                    pieces.push(InlinePiece::Span(
                        ctx.make_math_span(source, tex, range, rendered, is_display),
                    ));
                } else {
                    pieces.push(InlinePiece::Span(ctx.make_span(source, range, range, None)));
                }
                i = end_idx;
                normal_start = i;
                continue;
            }
        }

        // Inline images ![alt](url)
        if let Some((close_bracket, close_paren)) = parse_bracket_destination(chars, i, true) {
            flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);

            let alt_text: String = chars[(i + 2)..close_bracket].iter().collect();
            let url = unescape_ascii_punctuation_chars(&chars[(close_bracket + 2)..close_paren]);
            let close_str: String = chars[close_bracket..=close_paren].iter().collect();
            let group_start = base_offset + i;
            let group_end = base_offset + close_paren + 1;

            pieces.push(InlinePiece::Span(InlineSpan {
                text: "![".to_string(),
                is_image: true,
                image_url: Some(url.clone()),
                image_range: Some((group_start, group_end)),
                marker: Some(MarkerKind::Syntax),
                group_range: (group_start, group_end),
                span_range: (group_start, base_offset + i + 2),
                ..Default::default()
            }));

            if !alt_text.is_empty() {
                pieces.push(InlinePiece::Span(InlineSpan {
                    text: alt_text,
                    is_image: true,
                    image_url: Some(url.clone()),
                    image_range: Some((group_start, group_end)),
                    group_range: (group_start, group_end),
                    span_range: (base_offset + i + 2, base_offset + close_bracket),
                    ..Default::default()
                }));
            }

            pieces.push(InlinePiece::Span(InlineSpan {
                text: close_str,
                is_image: true,
                image_url: Some(url),
                image_range: Some((group_start, group_end)),
                marker: Some(MarkerKind::Syntax),
                group_range: (group_start, group_end),
                span_range: (base_offset + close_bracket, group_end),
                ..Default::default()
            }));

            i = close_paren + 1;
            normal_start = i;
            continue;
        }

        // Links [text](url)
        if !ctx.is_link
            && let Some((close_bracket, close_paren)) = parse_bracket_destination(chars, i, false)
        {
            flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);

            let link_chars = &chars[(i + 1)..close_bracket];
            let url = unescape_ascii_punctuation_chars(&chars[(close_bracket + 2)..close_paren]);
            let close_str: String = chars[close_bracket..=close_paren].iter().collect();

            let group_start = base_offset + i;
            let group_end = base_offset + close_paren + 1;
            let mut inner_ctx = ctx;
            inner_ctx.is_link = true;
            inner_ctx.link_url = Some(&url);
            inner_ctx.link_range = Some((group_start, group_end));

            let mut link_spans = Vec::new();
            link_spans.push(inner_ctx.make_span(
                "[",
                (group_start, group_end),
                (group_start, base_offset + i + 1),
                Some(MarkerKind::Link),
            ));
            if !link_chars.is_empty() {
                if depth < 8 {
                    let mut inner_spans = parse_inline_chars_internal(
                        link_chars,
                        base_offset + i + 1,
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
                    link_spans.append(&mut inner_spans);
                } else {
                    let link_text: String = link_chars.iter().collect();
                    link_spans.push(inner_ctx.make_span(
                        link_text,
                        (group_start, group_end),
                        (base_offset + i + 1, base_offset + close_bracket),
                        None,
                    ));
                }
            }
            link_spans.push(inner_ctx.make_span(
                close_str,
                (group_start, group_end),
                (base_offset + close_bracket, group_end),
                Some(MarkerKind::Link),
            ));
            pieces.push(InlinePiece::Group(link_spans));

            i = close_paren + 1;
            normal_start = i;
            continue;
        }

        // Allowlisted inline HTML comments, void tags, paired tags, and autolinks.
        if chars[i] == '<' {
            if let Some(comment_end) = super::html::parse_html_comment(chars, i) {
                flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                let range = (base_offset + i, base_offset + comment_end);
                pieces.push(InlinePiece::Span(ctx.make_span(
                    chars[i..comment_end].iter().collect::<String>(),
                    range,
                    range,
                    Some(MarkerKind::Comment),
                )));
                i = comment_end;
                normal_start = i;
                continue;
            }

            if let Some(parsed_tag) = super::html::parse_html_open_tag(chars, i) {
                match parsed_tag.tag {
                    super::html::HtmlOpenTag::Break => {
                        flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                        let end = parsed_tag.open_end;
                        let range = (base_offset + i, base_offset + end);
                        let mut span = ctx.make_span(
                            chars[i..end].iter().collect::<String>(),
                            range,
                            range,
                            None,
                        );
                        span.is_hard_break = true;
                        pieces.push(InlinePiece::Span(span));
                        i = end;
                        normal_start = i;
                        continue;
                    }
                    super::html::HtmlOpenTag::Img {
                        src,
                        alt,
                        width,
                        height,
                    } => {
                        flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                        let end = parsed_tag.open_end;
                        let range = (base_offset + i, base_offset + end);
                        let size = (width.is_some() || height.is_some()).then_some((width, height));
                        pieces.push(InlinePiece::Span(InlineSpan {
                            text: chars[i..end].iter().collect::<String>(),
                            is_image: true,
                            image_url: Some(src),
                            image_range: Some(range),
                            image_alt: Some(alt),
                            image_size: size,
                            marker: Some(MarkerKind::Syntax),
                            group_range: range,
                            span_range: range,
                            ..Default::default()
                        }));
                        i = end;
                        normal_start = i;
                        continue;
                    }
                    super::html::HtmlOpenTag::Anchor { href, id } => {
                        if !ctx.is_link
                            && let Some((close_start, close_end)) =
                                super::html::find_matching_close_tag(
                                    chars,
                                    parsed_tag.open_end,
                                    "a",
                                )
                        {
                            let inner_start = parsed_tag.open_end;
                            if inner_start == close_start && href.is_none() && id.is_some() {
                                flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                                let range = (base_offset + i, base_offset + close_end);
                                let mut span = ctx.make_span(
                                    chars[i..close_end].iter().collect::<String>(),
                                    range,
                                    range,
                                    Some(MarkerKind::Anchor),
                                );
                                span.html_anchor_id = id;
                                pieces.push(InlinePiece::Span(span));
                                i = close_end;
                                normal_start = i;
                                continue;
                            }
                            if inner_start < close_start
                                && let Some(href_url) = href
                            {
                                flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                                let group_start = base_offset + i;
                                let group_end = base_offset + close_end;
                                let mut inner_ctx = ctx;
                                inner_ctx.is_link = true;
                                inner_ctx.link_url = Some(&href_url);
                                inner_ctx.link_range = Some((group_start, group_end));

                                let mut open_span = inner_ctx.make_span(
                                    chars[i..inner_start].iter().collect::<String>(),
                                    (group_start, group_end),
                                    (group_start, base_offset + inner_start),
                                    Some(MarkerKind::Link),
                                );
                                open_span.html_anchor_id = id;
                                let mut group_spans = vec![open_span];

                                let inner_chars = &chars[inner_start..close_start];
                                if depth < 8 {
                                    let mut inner_spans = parse_inline_chars_internal(
                                        inner_chars,
                                        base_offset + inner_start,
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
                                    group_spans.append(&mut inner_spans);
                                } else {
                                    group_spans.push(inner_ctx.make_span(
                                        inner_chars.iter().collect::<String>(),
                                        (group_start, group_end),
                                        (base_offset + inner_start, base_offset + close_start),
                                        None,
                                    ));
                                }

                                group_spans.push(inner_ctx.make_span(
                                    chars[close_start..close_end].iter().collect::<String>(),
                                    (group_start, group_end),
                                    (base_offset + close_start, group_end),
                                    Some(MarkerKind::Link),
                                ));
                                pieces.push(InlinePiece::Group(group_spans));
                                i = close_end;
                                normal_start = i;
                                continue;
                            }
                        }
                    }
                    super::html::HtmlOpenTag::Style(style_tag) => {
                        if let Some((close_start, close_end)) =
                            super::html::find_matching_close_tag(
                                chars,
                                parsed_tag.open_end,
                                parsed_tag.tag_name,
                            )
                            && parsed_tag.open_end < close_start
                        {
                            flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                            let inner_start = parsed_tag.open_end;
                            let group_start = base_offset + i;
                            let group_end = base_offset + close_end;
                            let group_range = (group_start, group_end);
                            let mut group_spans = Vec::new();
                            let inner_chars = &chars[inner_start..close_start];

                            if style_tag == super::html::HtmlStyleTag::Code {
                                group_spans.push(ctx.make_span(
                                    chars[i..inner_start].iter().collect::<String>(),
                                    group_range,
                                    (group_start, base_offset + inner_start),
                                    Some(MarkerKind::Syntax),
                                ));
                                group_spans.push(ctx.make_code_span(
                                    inner_chars.iter().collect::<String>(),
                                    group_range,
                                    (base_offset + inner_start, base_offset + close_start),
                                    None,
                                ));
                                group_spans.push(ctx.make_span(
                                    chars[close_start..close_end].iter().collect::<String>(),
                                    group_range,
                                    (base_offset + close_start, group_end),
                                    Some(MarkerKind::Syntax),
                                ));
                            } else {
                                let mut inner_ctx = ctx;
                                let sets_variant = matches!(
                                    style_tag,
                                    super::html::HtmlStyleTag::Sup
                                        | super::html::HtmlStyleTag::Sub
                                        | super::html::HtmlStyleTag::Small
                                        | super::html::HtmlStyleTag::Kbd
                                );
                                match style_tag {
                                    super::html::HtmlStyleTag::Bold => inner_ctx.is_bold = true,
                                    super::html::HtmlStyleTag::Italic => inner_ctx.is_italic = true,
                                    super::html::HtmlStyleTag::Strikethrough => {
                                        inner_ctx.is_strikethrough = true
                                    }
                                    super::html::HtmlStyleTag::Underline => {
                                        inner_ctx.is_underline = true
                                    }
                                    super::html::HtmlStyleTag::Mark => inner_ctx.is_mark = true,
                                    super::html::HtmlStyleTag::Sup => {
                                        inner_ctx.text_variant = Some(InlineTextVariant::Sup)
                                    }
                                    super::html::HtmlStyleTag::Sub => {
                                        inner_ctx.text_variant = Some(InlineTextVariant::Sub)
                                    }
                                    super::html::HtmlStyleTag::Small => {
                                        inner_ctx.text_variant = Some(InlineTextVariant::Small)
                                    }
                                    super::html::HtmlStyleTag::Kbd => {
                                        inner_ctx.text_variant = Some(InlineTextVariant::Kbd)
                                    }
                                    super::html::HtmlStyleTag::Code => unreachable!(),
                                }

                                group_spans.push(inner_ctx.make_span(
                                    chars[i..inner_start].iter().collect::<String>(),
                                    group_range,
                                    (group_start, base_offset + inner_start),
                                    Some(MarkerKind::Syntax),
                                ));

                                if depth < 8 {
                                    let mut inner_spans = parse_inline_chars_internal(
                                        inner_chars,
                                        base_offset + inner_start,
                                        inner_ctx,
                                        depth + 1,
                                    );
                                    if sets_variant {
                                        for span in &mut inner_spans {
                                            if !span.is_image {
                                                span.group_range = group_range;
                                            }
                                        }
                                    } else {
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
                                    }
                                    group_spans.append(&mut inner_spans);
                                } else {
                                    group_spans.push(inner_ctx.make_span(
                                        inner_chars.iter().collect::<String>(),
                                        group_range,
                                        (base_offset + inner_start, base_offset + close_start),
                                        None,
                                    ));
                                }

                                group_spans.push(inner_ctx.make_span(
                                    chars[close_start..close_end].iter().collect::<String>(),
                                    group_range,
                                    (base_offset + close_start, group_end),
                                    Some(MarkerKind::Syntax),
                                ));
                            }

                            pieces.push(InlinePiece::Group(group_spans));
                            i = close_end;
                            normal_start = i;
                            continue;
                        }
                    }
                }
            }

            if let Some(close_bracket) = chars[(i + 1)..]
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
                    flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);

                    let group_start = base_offset + i;
                    let group_end = base_offset + close_bracket + 1;
                    let mut link_ctx = ctx;
                    link_ctx.is_link = true;
                    link_ctx.link_url = Some(&inner);
                    link_ctx.link_range = Some((group_start, group_end));

                    pieces.push(InlinePiece::Span(link_ctx.make_span(
                        "<",
                        (group_start, group_end),
                        (group_start, base_offset + i + 1),
                        Some(MarkerKind::Link),
                    )));
                    pieces.push(InlinePiece::Span(link_ctx.make_span(
                        inner.clone(),
                        (group_start, group_end),
                        (base_offset + i + 1, base_offset + close_bracket),
                        None,
                    )));
                    pieces.push(InlinePiece::Span(link_ctx.make_span(
                        ">",
                        (group_start, group_end),
                        (base_offset + close_bracket, group_end),
                        Some(MarkerKind::Link),
                    )));

                    i = close_bracket + 1;
                    normal_start = i;
                    continue;
                }
            }
        }

        // HTML named and numeric character entities (`&nbsp;`, `&times;`, `&#8212;`, etc.)
        if chars[i] == '&'
            && let Some((entity_end, decoded)) = super::html::parse_html_entity(chars, i)
        {
            flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
            let range = (base_offset + i, base_offset + entity_end);
            let mut span = ctx.make_span(
                chars[i..entity_end].iter().collect::<String>(),
                range,
                range,
                None,
            );
            span.entity_decoded = Some(decoded);
            pieces.push(InlinePiece::Span(span));
            i = entity_end;
            normal_start = i;
            continue;
        }

        // CommonMark 6.2 & GFM 6.5 delimiter runs with CJK-friendly flanking: `*`, `_`, and `~~`
        if chars[i] == '*' || chars[i] == '_' || chars[i] == '~' {
            let ch = chars[i];
            let run_len = chars[i..].iter().take_while(|&&c| c == ch).count();
            let run_end = i + run_len;

            let (can_open, can_close) = if ch == '~' && run_len != 2 {
                (false, false)
            } else {
                compute_delimiter_flanking(chars, i, run_end, ch)
            };

            if can_open || can_close {
                flush_normal(&mut normal_buffer, normal_start, i, &mut pieces);
                let piece_idx = pieces.len();
                pieces.push(InlinePiece::Delim(DelimiterRun {
                    ch,
                    orig_len: run_len,
                    start: i,
                    end: run_end,
                    can_open,
                    can_close,
                    consumed_left: 0,
                    consumed_right: 0,
                }));
                delim_piece_indices.push(piece_idx);
                i = run_end;
                normal_start = i;
                continue;
            }

            normal_buffer.extend(std::iter::repeat_n(ch, run_len));
            i = run_end;
            continue;
        }

        normal_buffer.push(chars[i]);
        i += 1;
    }

    flush_normal(&mut normal_buffer, normal_start, len, &mut pieces);

    let matches = process_emphasis(&mut pieces, &delim_piece_indices);
    let mut out = Vec::with_capacity(pieces.len());
    let mut match_cursor = 0usize;
    let mut emitted_until = 0usize;
    emit_emphasis_range(
        &pieces,
        chars,
        &matches,
        &mut match_cursor,
        &mut emitted_until,
        0,
        pieces.len(),
        base_offset,
        ctx,
        &mut out,
    );
    coalesce_plain_spans(out)
}
