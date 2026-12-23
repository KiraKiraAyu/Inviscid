//! Strict-allowlist inline HTML tag, comment, and character entity parser.
//!
//! Only safe, well-formed inline constructs are recognized. Unknown tags,
//! disallowed or event/style attributes, unquoted attribute values, and
//! generic-type patterns like `Vec<String>` are rejected so callers keep them
//! as literal text and escape them on export.

/// Text formatting tags with zero permitted attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HtmlStyleTag {
    Bold,
    Italic,
    Strikethrough,
    Underline,
    Code,
    Mark,
    Sup,
    Sub,
    Small,
    Kbd,
}

/// Parsed allowlisted opening (or void/self-closing) HTML tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HtmlOpenTag {
    Style(HtmlStyleTag),
    Anchor {
        href: Option<String>,
        id: Option<String>,
    },
    Break,
    Img {
        src: String,
        alt: String,
        width: Option<u32>,
        height: Option<u32>,
    },
}

/// Result of parsing an allowlisted opening tag starting at `<`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedHtmlTag {
    pub(crate) tag: HtmlOpenTag,
    /// Lowercase canonical tag name matched (e.g. `"strong"`, `"b"`, `"a"`).
    pub(crate) tag_name: &'static str,
    /// Exclusive char index right after the closing `>`.
    pub(crate) open_end: usize,
}

/// Sorted table of common HTML5 named character references (ASCII lexicographic order).
const NAMED_ENTITIES: &[(&str, &str)] = &[
    ("Alpha", "\u{0391}"),
    ("Beta", "\u{0392}"),
    ("Chi", "\u{03A7}"),
    ("Dagger", "\u{2021}"),
    ("Delta", "\u{0394}"),
    ("Epsilon", "\u{0395}"),
    ("Eta", "\u{0397}"),
    ("Gamma", "\u{0393}"),
    ("Iota", "\u{0399}"),
    ("Kappa", "\u{039A}"),
    ("Lambda", "\u{039B}"),
    ("Mu", "\u{039C}"),
    ("Nu", "\u{039D}"),
    ("Omega", "\u{03A9}"),
    ("Omicron", "\u{039F}"),
    ("Phi", "\u{03A6}"),
    ("Pi", "\u{03A0}"),
    ("Prime", "\u{2033}"),
    ("Psi", "\u{03A8}"),
    ("Rho", "\u{03A1}"),
    ("Sigma", "\u{03A3}"),
    ("Tau", "\u{03A4}"),
    ("Theta", "\u{0398}"),
    ("Upsilon", "\u{03A5}"),
    ("Xi", "\u{039E}"),
    ("Zeta", "\u{0396}"),
    ("alpha", "\u{03B1}"),
    ("amp", "&"),
    ("and", "\u{2227}"),
    ("ang", "\u{2220}"),
    ("apos", "'"),
    ("asymp", "\u{2248}"),
    ("beta", "\u{03B2}"),
    ("bull", "\u{2022}"),
    ("cap", "\u{2229}"),
    ("cent", "\u{00A2}"),
    ("chi", "\u{03C7}"),
    ("cong", "\u{2245}"),
    ("copy", "\u{00A9}"),
    ("cup", "\u{222A}"),
    ("dagger", "\u{2020}"),
    ("darr", "\u{2193}"),
    ("deg", "\u{00B0}"),
    ("delta", "\u{03B4}"),
    ("divide", "\u{00F7}"),
    ("empty", "\u{2205}"),
    ("emsp", "\u{2003}"),
    ("ensp", "\u{2002}"),
    ("epsilon", "\u{03B5}"),
    ("equiv", "\u{2261}"),
    ("eta", "\u{03B7}"),
    ("euro", "\u{20AC}"),
    ("exist", "\u{2203}"),
    ("forall", "\u{2200}"),
    ("gamma", "\u{03B3}"),
    ("ge", "\u{2265}"),
    ("gt", ">"),
    ("hArr", "\u{21D4}"),
    ("harr", "\u{2194}"),
    ("hellip", "\u{2026}"),
    ("infin", "\u{221E}"),
    ("int", "\u{222B}"),
    ("iota", "\u{03B9}"),
    ("isin", "\u{2208}"),
    ("kappa", "\u{03BA}"),
    ("lArr", "\u{21D0}"),
    ("lambda", "\u{03BB}"),
    ("lang", "\u{27E8}"),
    ("laquo", "\u{00AB}"),
    ("larr", "\u{2190}"),
    ("ldquo", "\u{201C}"),
    ("le", "\u{2264}"),
    ("lsquo", "\u{2018}"),
    ("lt", "<"),
    ("mdash", "\u{2014}"),
    ("micro", "\u{00B5}"),
    ("middot", "\u{00B7}"),
    ("minus", "\u{2212}"),
    ("mu", "\u{03BC}"),
    ("nabla", "\u{2207}"),
    ("nbsp", "\u{00A0}"),
    ("ndash", "\u{2013}"),
    ("ne", "\u{2260}"),
    ("not", "\u{00AC}"),
    ("notin", "\u{2209}"),
    ("nu", "\u{03BD}"),
    ("omega", "\u{03C9}"),
    ("omicron", "\u{03BF}"),
    ("or", "\u{2228}"),
    ("para", "\u{00B6}"),
    ("part", "\u{2202}"),
    ("permil", "\u{2030}"),
    ("perp", "\u{22A5}"),
    ("phi", "\u{03C6}"),
    ("pi", "\u{03C0}"),
    ("piv", "\u{03D6}"),
    ("plusmn", "\u{00B1}"),
    ("pound", "\u{00A3}"),
    ("prime", "\u{2032}"),
    ("prod", "\u{220F}"),
    ("prop", "\u{221D}"),
    ("psi", "\u{03C8}"),
    ("quot", "\""),
    ("rArr", "\u{21D2}"),
    ("radic", "\u{221A}"),
    ("raquo", "\u{00BB}"),
    ("rarr", "\u{2192}"),
    ("rdquo", "\u{201D}"),
    ("reg", "\u{00AE}"),
    ("rho", "\u{03C1}"),
    ("rsquo", "\u{2019}"),
    ("sdot", "\u{22C5}"),
    ("sect", "\u{00A7}"),
    ("sigma", "\u{03C3}"),
    ("sigmaf", "\u{03C2}"),
    ("sim", "\u{223C}"),
    ("sub", "\u{2282}"),
    ("sube", "\u{2286}"),
    ("sum", "\u{2211}"),
    ("sup", "\u{2283}"),
    ("supe", "\u{2287}"),
    ("tau", "\u{03C4}"),
    ("there4", "\u{2234}"),
    ("theta", "\u{03B8}"),
    ("thetasym", "\u{03D1}"),
    ("thinsp", "\u{2009}"),
    ("times", "\u{00D7}"),
    ("trade", "\u{2122}"),
    ("uarr", "\u{2191}"),
    ("upsih", "\u{03D2}"),
    ("upsilon", "\u{03C5}"),
    ("xi", "\u{03BE}"),
    ("yen", "\u{00A5}"),
    ("zeta", "\u{03B6}"),
];

/// Returns `true` when `id` is a safe explicit anchor identifier.
pub(crate) fn is_valid_anchor_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains(['<', '>', '"', '\''])
        && !id.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

/// Parses a single-line HTML comment (`<!-- ... -->`) starting at `start`.
///
/// Returns the exclusive char index right after `-->`. Rejects overlapping
/// forms such as `<!-->` and `<!--->`.
pub(crate) fn parse_html_comment(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start..start + 4)? != ['<', '!', '-', '-'] {
        return None;
    }
    let mut i = start + 4;
    while i + 2 < chars.len() {
        if chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>' {
            return Some(i + 3);
        }
        i += 1;
    }
    None
}

/// Parses an HTML named or numeric character entity starting at `start` (`&`).
///
/// Returns `(end_char_idx, decoded_text)`. Rejects `\0`, control characters,
/// whitespace before `;`, and references longer than 16 characters.
pub(crate) fn parse_html_entity(chars: &[char], start: usize) -> Option<(usize, String)> {
    if chars.get(start) != Some(&'&') {
        return None;
    }
    let max_end = (start + 17).min(chars.len());
    let mut semi = None;
    for (idx, &ch) in chars.iter().enumerate().take(max_end).skip(start + 1) {
        if ch == ';' {
            semi = Some(idx);
            break;
        }
        if ch.is_whitespace() || ch == '&' || ch == '<' {
            return None;
        }
    }
    let semi = semi?;
    if semi == start + 1 {
        return None;
    }

    let body: String = chars[start + 1..semi].iter().collect();
    let decoded = if let Some(rest) = body.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix(['x', 'X']) {
            if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()?
        } else {
            if rest.is_empty() || rest.len() > 7 || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            rest.parse::<u32>().ok()?
        };
        let ch = char::from_u32(code)?;
        if ch == '\0' || ch.is_control() {
            return None;
        }
        ch.to_string()
    } else {
        let idx = NAMED_ENTITIES
            .binary_search_by_key(&body.as_str(), |(name, _)| *name)
            .ok()?;
        NAMED_ENTITIES[idx].1.to_string()
    };

    Some((semi + 1, decoded))
}

/// Decodes recognized HTML character entities inside an attribute string value.
fn decode_html_entities_in_str(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&'
            && let Some((end, decoded)) = parse_html_entity(&chars, i)
        {
            out.push_str(&decoded);
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Finds the closing `>` of a tag starting after `<`, respecting quoted attributes.
fn find_tag_close_bracket(chars: &[char], after_lt: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut i = after_lt;
    while i < chars.len() {
        let ch = chars[i];
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '>' => return Some(i),
                '<' => return None,
                _ => {}
            },
        }
        i += 1;
    }
    None
}

fn parse_tag_name(chars: &[char], start: usize) -> Option<(&'static str, usize)> {
    let mut end = start;
    while end < chars.len() && chars[end].is_ascii_alphabetic() {
        end += 1;
    }
    if end == start {
        return None;
    }
    let mut lower = String::with_capacity(end - start);
    for &ch in &chars[start..end] {
        lower.push(ch.to_ascii_lowercase());
    }
    let canonical = match lower.as_str() {
        "b" => "b",
        "strong" => "strong",
        "i" => "i",
        "em" => "em",
        "s" => "s",
        "del" => "del",
        "strike" => "strike",
        "u" => "u",
        "ins" => "ins",
        "code" => "code",
        "mark" => "mark",
        "sup" => "sup",
        "sub" => "sub",
        "small" => "small",
        "kbd" => "kbd",
        "br" => "br",
        "a" => "a",
        "img" => "img",
        _ => return None,
    };
    Some((canonical, end))
}

/// Parses quoted HTML attributes (`key="value"` or `key='value'`) plus an optional trailing `/`.
///
/// Rejects unquoted attribute values, bare boolean attributes, and malformed syntax.
fn parse_strict_attributes(
    chars: &[char],
    start: usize,
    close_bracket: usize,
) -> Option<(Vec<(String, String)>, bool)> {
    let mut attrs = Vec::new();
    let mut i = start;
    let mut self_closing = false;

    while i < close_bracket {
        let ws_start = i;
        while i < close_bracket && matches!(chars[i], ' ' | '\t') {
            i += 1;
        }
        if i == close_bracket {
            break;
        }
        if chars[i] == '/' {
            i += 1;
            while i < close_bracket && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            if i != close_bracket {
                return None;
            }
            self_closing = true;
            break;
        }
        // Attributes must be separated from the tag name or previous attribute by whitespace.
        if i == ws_start {
            return None;
        }

        let key_start = i;
        while i < close_bracket && (chars[i].is_ascii_alphanumeric() || chars[i] == '-') {
            i += 1;
        }
        if i == key_start {
            return None;
        }
        let key: String = chars[key_start..i]
            .iter()
            .map(char::to_ascii_lowercase)
            .collect();

        while i < close_bracket && matches!(chars[i], ' ' | '\t') {
            i += 1;
        }
        if i >= close_bracket || chars[i] != '=' {
            return None;
        }
        i += 1;
        while i < close_bracket && matches!(chars[i], ' ' | '\t') {
            i += 1;
        }
        if i >= close_bracket || !matches!(chars[i], '"' | '\'') {
            return None;
        }
        let quote = chars[i];
        i += 1;
        let val_start = i;
        while i < close_bracket && chars[i] != quote {
            i += 1;
        }
        if i >= close_bracket || chars[i] != quote {
            return None;
        }
        let val: String = chars[val_start..i].iter().collect();
        i += 1;
        attrs.push((key, val));
    }

    Some((attrs, self_closing))
}

fn parse_img_dimension(raw: &str) -> Option<u32> {
    let trimmed = raw.trim_ascii();
    let digits = if let Some(prefix) = trimmed
        .strip_suffix("px")
        .or_else(|| trimmed.strip_suffix("PX"))
        .or_else(|| trimmed.strip_suffix("Px"))
        .or_else(|| trimmed.strip_suffix("pX"))
    {
        prefix.trim_ascii_end()
    } else {
        trimmed
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = digits.parse::<u32>().ok()?;
    (1..=10_000).contains(&val).then_some(val)
}

fn has_ascii_control(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_control())
}

/// Parses an allowlisted HTML opening (or void/self-closing) tag starting at `start` (`<`).
pub(crate) fn parse_html_open_tag(chars: &[char], start: usize) -> Option<ParsedHtmlTag> {
    if chars.get(start) != Some(&'<') {
        return None;
    }
    let next = *chars.get(start + 1)?;
    if !next.is_ascii_alphabetic() {
        return None;
    }

    let close_bracket = find_tag_close_bracket(chars, start + 1)?;
    let (tag_name, after_name) = parse_tag_name(chars, start + 1)?;
    let (attrs, self_closing) = parse_strict_attributes(chars, after_name, close_bracket)?;
    let open_end = close_bracket + 1;

    let tag = match tag_name {
        "br" => {
            if !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Break
        }
        "b" | "strong" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Bold)
        }
        "i" | "em" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Italic)
        }
        "s" | "del" | "strike" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Strikethrough)
        }
        "u" | "ins" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Underline)
        }
        "code" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Code)
        }
        "mark" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Mark)
        }
        "sup" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Sup)
        }
        "sub" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Sub)
        }
        "small" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Small)
        }
        "kbd" => {
            if self_closing || !attrs.is_empty() {
                return None;
            }
            HtmlOpenTag::Style(HtmlStyleTag::Kbd)
        }
        "a" => {
            if self_closing || attrs.is_empty() {
                return None;
            }
            let mut href: Option<String> = None;
            let mut id_attr: Option<String> = None;
            let mut name_attr: Option<String> = None;
            let mut seen_title = false;
            for (key, raw_val) in attrs {
                match key.as_str() {
                    "href" => {
                        if href.is_some() {
                            return None;
                        }
                        let trimmed = raw_val.trim_ascii();
                        if trimmed.is_empty() || has_ascii_control(trimmed) {
                            return None;
                        }
                        href = Some(decode_html_entities_in_str(trimmed));
                    }
                    "id" => {
                        if id_attr.is_some() || !is_valid_anchor_id(&raw_val) {
                            return None;
                        }
                        id_attr = Some(raw_val);
                    }
                    "name" => {
                        if name_attr.is_some() || !is_valid_anchor_id(&raw_val) {
                            return None;
                        }
                        name_attr = Some(raw_val);
                    }
                    "title" => {
                        if seen_title || has_ascii_control(&raw_val) {
                            return None;
                        }
                        seen_title = true;
                    }
                    _ => return None,
                }
            }
            let id = id_attr.or(name_attr);
            if href.is_none() && id.is_none() {
                return None;
            }
            HtmlOpenTag::Anchor { href, id }
        }
        "img" => {
            let mut src: Option<String> = None;
            let mut alt: Option<String> = None;
            let mut width: Option<u32> = None;
            let mut height: Option<u32> = None;
            let mut seen_title = false;
            for (key, raw_val) in attrs {
                match key.as_str() {
                    "src" => {
                        if src.is_some() {
                            return None;
                        }
                        let trimmed = raw_val.trim_ascii();
                        if trimmed.is_empty() || has_ascii_control(trimmed) {
                            return None;
                        }
                        src = Some(decode_html_entities_in_str(trimmed));
                    }
                    "alt" => {
                        if alt.is_some() || has_ascii_control(&raw_val) {
                            return None;
                        }
                        alt = Some(decode_html_entities_in_str(&raw_val));
                    }
                    "width" => {
                        if width.is_some() {
                            return None;
                        }
                        width = Some(parse_img_dimension(&raw_val)?);
                    }
                    "height" => {
                        if height.is_some() {
                            return None;
                        }
                        height = Some(parse_img_dimension(&raw_val)?);
                    }
                    "title" => {
                        if seen_title || has_ascii_control(&raw_val) {
                            return None;
                        }
                        seen_title = true;
                    }
                    _ => return None,
                }
            }
            HtmlOpenTag::Img {
                src: src?,
                alt: alt.unwrap_or_default(),
                width,
                height,
            }
        }
        _ => return None,
    };

    Some(ParsedHtmlTag {
        tag,
        tag_name,
        open_end,
    })
}

/// Checks whether `chars[start..]` is a closing tag `</tag_name>` (case-insensitive,
/// allowing optional ASCII whitespace before `>`). Returns exclusive end char index.
fn match_close_tag(chars: &[char], start: usize, tag_name: &str) -> Option<usize> {
    if chars.get(start) != Some(&'<') || chars.get(start + 1) != Some(&'/') {
        return None;
    }
    let mut i = start + 2;
    for expected in tag_name.bytes() {
        let ch = *chars.get(i)?;
        if !ch.is_ascii() || ch.to_ascii_lowercase() != (expected as char) {
            return None;
        }
        i += 1;
    }
    while i < chars.len() && matches!(chars[i], ' ' | '\t') {
        i += 1;
    }
    if chars.get(i) == Some(&'>') {
        Some(i + 1)
    } else {
        None
    }
}

/// Checks whether `chars[start..]` is a non-self-closing opening tag for `tag_name`
/// (case-insensitive), returning the exclusive end char index.
fn match_nested_open_tag(chars: &[char], start: usize, tag_name: &str) -> Option<usize> {
    if chars.get(start) != Some(&'<') {
        return None;
    }
    let mut i = start + 1;
    for expected in tag_name.bytes() {
        let ch = *chars.get(i)?;
        if !ch.is_ascii() || ch.to_ascii_lowercase() != (expected as char) {
            return None;
        }
        i += 1;
    }
    let next = *chars.get(i)?;
    if !matches!(next, '>' | ' ' | '\t') {
        return None;
    }
    let close_bracket = find_tag_close_bracket(chars, i)?;
    // Ignore self-closing forms so they do not increase nesting depth.
    let mut tail = close_bracket;
    while tail > i && matches!(chars[tail - 1], ' ' | '\t') {
        tail -= 1;
    }
    if tail > i && chars[tail - 1] == '/' {
        return None;
    }
    Some(close_bracket + 1)
}

/// Scans forward from `after_open` to locate the matching `</tag_name>` on the same line,
/// respecting backslash escapes, backtick code spans, HTML comments, and nested same-name tags.
pub(crate) fn find_matching_close_tag(
    chars: &[char],
    after_open: usize,
    tag_name: &str,
) -> Option<(usize, usize)> {
    let mut depth = 1usize;
    let mut i = after_open;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            i += 2;
            continue;
        }
        if ch == '`' {
            let tick_count = chars[i..].iter().take_while(|&&c| c == '`').count();
            let mut j = i + tick_count;
            let mut found = None;
            while j < chars.len() {
                if chars[j] == '`' {
                    let run = chars[j..].iter().take_while(|&&c| c == '`').count();
                    if run == tick_count {
                        found = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    j += 1;
                }
            }
            if let Some(after_code) = found {
                i = after_code;
                continue;
            }
            i += tick_count;
            continue;
        }
        if ch == '<' {
            if let Some(comment_end) = parse_html_comment(chars, i) {
                i = comment_end;
                continue;
            }
            if let Some(close_end) = match_close_tag(chars, i, tag_name) {
                depth -= 1;
                if depth == 0 {
                    return Some((i, close_end));
                }
                i = close_end;
                continue;
            }
            if let Some(open_end) = match_nested_open_tag(chars, i, tag_name) {
                depth += 1;
                i = open_end;
                continue;
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn named_entities_table_is_strictly_sorted() {
        for pair in NAMED_ENTITIES.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "NAMED_ENTITIES out of order: {:?} >= {:?}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    #[test]
    fn parses_named_decimal_and_hex_entities() {
        let cases = [
            ("&nbsp;", "\u{00A0}"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&amp;", "&"),
            ("&quot;", "\""),
            ("&apos;", "'"),
            ("&times;", "\u{00D7}"),
            ("&mdash;", "\u{2014}"),
            ("&phi;", "\u{03C6}"),
            ("&Phi;", "\u{03A6}"),
            ("&#8212;", "\u{2014}"),
            ("&#x2014;", "\u{2014}"),
            ("&#X41;", "A"),
        ];
        for (input, expected) in cases {
            let chars = to_chars(input);
            assert_eq!(
                parse_html_entity(&chars, 0),
                Some((chars.len(), expected.to_string())),
                "entity failed: {input}"
            );
        }

        for invalid in [
            "&;",
            "&unknown_entity;",
            "&#0;",
            "&#x0;",
            "&#10;",
            "&#99999999;",
            "&a b;",
            "&amp",
        ] {
            assert_eq!(
                parse_html_entity(&to_chars(invalid), 0),
                None,
                "expected invalid entity: {invalid}"
            );
        }
    }

    #[test]
    fn parses_html_comments_single_line_only() {
        assert_eq!(parse_html_comment(&to_chars("<!-- hi -->x"), 0), Some(11));
        assert_eq!(parse_html_comment(&to_chars("<!---->"), 0), Some(7));
        assert_eq!(parse_html_comment(&to_chars("<!-->"), 0), None);
        assert_eq!(parse_html_comment(&to_chars("<!--->"), 0), None);
        assert_eq!(parse_html_comment(&to_chars("<!-- unclosed"), 0), None);
    }

    #[test]
    fn parses_all_allowlisted_tags_and_rejects_unsafe_forms() {
        for (raw, expected_name, expected_tag) in [
            ("<b>", "b", HtmlOpenTag::Style(HtmlStyleTag::Bold)),
            ("<STRONG>", "strong", HtmlOpenTag::Style(HtmlStyleTag::Bold)),
            ("<i>", "i", HtmlOpenTag::Style(HtmlStyleTag::Italic)),
            ("<em>", "em", HtmlOpenTag::Style(HtmlStyleTag::Italic)),
            ("<s>", "s", HtmlOpenTag::Style(HtmlStyleTag::Strikethrough)),
            (
                "<del>",
                "del",
                HtmlOpenTag::Style(HtmlStyleTag::Strikethrough),
            ),
            (
                "<strike>",
                "strike",
                HtmlOpenTag::Style(HtmlStyleTag::Strikethrough),
            ),
            ("<u>", "u", HtmlOpenTag::Style(HtmlStyleTag::Underline)),
            ("<ins>", "ins", HtmlOpenTag::Style(HtmlStyleTag::Underline)),
            ("<code>", "code", HtmlOpenTag::Style(HtmlStyleTag::Code)),
            ("<mark>", "mark", HtmlOpenTag::Style(HtmlStyleTag::Mark)),
            ("<sup>", "sup", HtmlOpenTag::Style(HtmlStyleTag::Sup)),
            ("<sub>", "sub", HtmlOpenTag::Style(HtmlStyleTag::Sub)),
            ("<small>", "small", HtmlOpenTag::Style(HtmlStyleTag::Small)),
            ("<kbd>", "kbd", HtmlOpenTag::Style(HtmlStyleTag::Kbd)),
            ("<br>", "br", HtmlOpenTag::Break),
            ("<br/>", "br", HtmlOpenTag::Break),
            ("<BR />", "br", HtmlOpenTag::Break),
            (
                r#"<a href="https://example.com?a=1&amp;b=2" title="go">"#,
                "a",
                HtmlOpenTag::Anchor {
                    href: Some("https://example.com?a=1&b=2".to_string()),
                    id: None,
                },
            ),
            (
                r#"<a name='top'>"#,
                "a",
                HtmlOpenTag::Anchor {
                    href: None,
                    id: Some("top".to_string()),
                },
            ),
            (
                r#"<img src="pic.png" alt="a &gt; b" width="200px" height='100' />"#,
                "img",
                HtmlOpenTag::Img {
                    src: "pic.png".to_string(),
                    alt: "a > b".to_string(),
                    width: Some(200),
                    height: Some(100),
                },
            ),
        ] {
            let chars = to_chars(raw);
            let parsed = parse_html_open_tag(&chars, 0).expect(raw);
            assert_eq!(parsed.tag_name, expected_name);
            assert_eq!(parsed.tag, expected_tag);
            assert_eq!(parsed.open_end, chars.len());
        }

        for rejected in [
            r#"<sup class="note">"#,
            r#"<br class="x">"#,
            r#"<a id="x" onclick="alert(1)">"#,
            r#"<a href=unquoted>"#,
            r#"<a id="">"#,
            r#"<a id="bad id">"#,
            r#"<a />"#,
            r#"<img alt="no-src">"#,
            r#"<img src="a.png" style="width:10px">"#,
            r#"<img src="a.png" width="0">"#,
            r#"<img src="a.png" width="99999">"#,
            r#"<script>"#,
            r#"<style>"#,
            r#"<iframe>"#,
            r#"<div align="center">"#,
            r#"Vec<String>"#,
            r#"Result<T, E>"#,
            r#"<b/>"#,
        ] {
            let chars = to_chars(rejected);
            let start = chars.iter().position(|&c| c == '<').unwrap();
            assert_eq!(
                parse_html_open_tag(&chars, start),
                None,
                "expected rejection for {rejected}"
            );
        }
    }

    #[test]
    fn finds_matching_close_tag_respecting_nesting_code_escapes_and_comments() {
        let chars = to_chars("a`</sup>`\\</sup><!-- </sup> --><sup>in</sup>x</sup>");
        assert_eq!(find_matching_close_tag(&chars, 0, "sup"), Some((45, 51)));

        let unclosed = to_chars("text `</sup>`");
        assert_eq!(find_matching_close_tag(&unclosed, 0, "sup"), None);
    }
}
