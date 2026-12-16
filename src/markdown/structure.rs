#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_raw_structure_without_stripping_quotes() {
        for (
            line,
            blank,
            fence,
            fence_close,
            fence_ticks,
            math,
            heading,
            quote,
            quote_depth,
            bare_quote,
            bare_depth,
        ) in [
            ("", true, false, false, 0, false, false, 0, 0, 0, 0),
            (" \t", true, false, false, 0, false, false, 0, 0, 0, 0),
            ("  ```rust", false, true, false, 3, false, false, 0, 0, 0, 0),
            ("\t````", false, true, true, 4, false, false, 0, 0, 0, 0),
            (
                "```inline```",
                false,
                false,
                false,
                0,
                false,
                false,
                0,
                0,
                0,
                0,
            ),
            ("``", false, false, false, 0, false, false, 0, 0, 0, 0),
            ("> ```", false, false, false, 0, false, false, 2, 1, 0, 0),
            (" > > $$ ", false, false, false, 0, false, false, 5, 2, 0, 0),
            (" $$ \t", false, false, false, 0, true, false, 0, 0, 0, 0),
            ("$$x", false, false, false, 0, false, false, 0, 0, 0, 0),
            ("> ", false, false, false, 0, false, false, 2, 1, 0, 0),
            (">", false, false, false, 0, false, false, 0, 0, 1, 1),
            ("  >", false, false, false, 0, false, false, 0, 0, 3, 1),
            ("> >", false, false, false, 0, false, false, 2, 1, 3, 2),
            (">>", false, false, false, 0, false, false, 0, 0, 2, 2),
            (">text", false, false, false, 0, false, false, 0, 0, 0, 0),
            ("text", false, false, false, 0, false, false, 0, 0, 0, 0),
            ("# h", false, false, false, 0, false, true, 0, 0, 0, 0),
            ("  ## h", false, false, false, 0, false, true, 0, 0, 0, 0),
            ("> # q", false, false, false, 0, false, false, 2, 1, 0, 0),
            ("#nospace", false, false, false, 0, false, false, 0, 0, 0, 0),
            (
                "####### too many",
                false,
                false,
                false,
                0,
                false,
                false,
                0,
                0,
                0,
                0,
            ),
        ] {
            assert_eq!(
                classify(line),
                LineStructure {
                    is_blank: blank,
                    is_fence: fence,
                    is_fence_close: fence_close,
                    fence_ticks,
                    is_math_delim: math,
                    is_heading: heading,
                    quote_prefix: quote,
                    quote_depth,
                    bare_quote_prefix: bare_quote,
                    bare_quote_depth: bare_depth,
                },
                "{line:?}"
            );
        }
    }
}
/// Raw source syntax; callers explicitly classify the projected content when needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineStructure {
    pub is_blank: bool,
    pub is_fence: bool,
    pub is_fence_close: bool,
    pub fence_ticks: u16,
    pub is_math_delim: bool,
    pub is_heading: bool,
    pub quote_prefix: usize,
    pub quote_depth: usize,
    pub bare_quote_prefix: usize,
    pub bare_quote_depth: usize,
}

pub(crate) fn classify(line: &str) -> LineStructure {
    let (quote_prefix, quote_depth) = super::indent::quote_prefix_metrics(line);
    let (bare_quote_prefix, bare_quote_depth) = super::indent::bare_quote_prefix_metrics(line);
    let parsed_fence = super::prefix::parse_fence_line(line);
    LineStructure {
        is_blank: line.trim().is_empty(),
        is_fence: parsed_fence.is_some(),
        is_fence_close: parsed_fence.is_some_and(|(_, info)| info.is_empty()),
        fence_ticks: parsed_fence.map_or(0, |(ticks, _)| ticks.min(u16::MAX as usize) as u16),
        is_math_delim: line.trim() == "$$",
        is_heading: super::prefix::parse_heading_prefix(line.trim_start_matches([' ', '\t']))
            .is_some(),
        quote_prefix,
        quote_depth,
        bare_quote_prefix,
        bare_quote_depth,
    }
}
