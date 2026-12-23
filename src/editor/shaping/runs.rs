use gpui::*;

use crate::markdown::{InlineSpan, InlineTextVariant, MarkerKind};
use crate::theme::Theme;

#[cfg(test)]
pub(crate) mod preparation_metrics {
    std::thread_local! {
        static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub fn reset() {
        CALLS.set(0);
    }

    pub fn calls() -> usize {
        CALLS.get()
    }

    pub fn record() {
        CALLS.set(CALLS.get() + 1);
    }
}

/// Maps a raw document column to a byte offset in the visible rendered text.
/// `disclosure_col` must match the column used when building `spans`.
pub fn raw_col_to_visible_byte_with_selection(
    raw_col: usize,
    spans: &[InlineSpan],
    is_active_caret: bool,
    disclosure_col: usize,
    is_source: bool,
    is_selection_disclosure: bool,
) -> usize {
    let mut cur_visible_byte = 0;
    let mut target_byte = None;

    for span in spans {
        let is_visible = span.is_visible_for_selection(
            is_active_caret,
            disclosure_col,
            is_source,
            is_selection_disclosure,
        );
        let (s_start, s_end) = span.span_range;

        if !is_visible {
            if target_byte.is_none() && raw_col <= s_end {
                target_byte = Some(cur_visible_byte);
            }
            continue;
        }

        let start_byte = cur_visible_byte;
        let rendered_text = span.rendered_text(is_active_caret, disclosure_col, is_source);

        if target_byte.is_none() {
            if raw_col <= s_start {
                target_byte = Some(start_byte);
            } else if raw_col <= s_end {
                if span.is_collapsed_atom(is_active_caret, disclosure_col, is_source) {
                    let end_byte = start_byte + rendered_text.len();
                    let midpoint = s_start + (s_end - s_start) / 2;
                    target_byte = Some(if raw_col <= midpoint {
                        start_byte
                    } else {
                        end_byte
                    });
                } else {
                    let byte_offset: usize = rendered_text
                        .chars()
                        .take(raw_col - s_start)
                        .map(char::len_utf8)
                        .sum();
                    target_byte = Some(start_byte + byte_offset);
                }
            }
        }

        cur_visible_byte += rendered_text.len();
    }

    target_byte.unwrap_or(cur_visible_byte)
}

/// Maps a byte offset in the visible rendered text back to a raw document column.
pub fn visible_byte_to_raw_col_with_selection(
    visible_byte: usize,
    spans: &[InlineSpan],
    is_active_caret: bool,
    cursor_col: usize,
    is_source: bool,
    total_raw_len: usize,
    is_selection_disclosure: bool,
) -> usize {
    let mut cur_byte = 0;

    for span in spans {
        let is_visible = span.is_visible_for_selection(
            is_active_caret,
            cursor_col,
            is_source,
            is_selection_disclosure,
        );
        if !is_visible {
            continue;
        }

        let rendered_text = span.rendered_text(is_active_caret, cursor_col, is_source);
        let span_len = rendered_text.len();
        let span_end_byte = cur_byte + span_len;

        if visible_byte < span_end_byte {
            let offset_in_span_bytes = visible_byte.saturating_sub(cur_byte);
            if span.is_collapsed_atom(is_active_caret, cursor_col, is_source) {
                let midpoint = span_len / 2;
                return if offset_in_span_bytes <= midpoint {
                    span.group_range.0
                } else {
                    span.group_range.1.min(total_raw_len)
                };
            }
            if offset_in_span_bytes == 0
                && !is_source
                && !is_active_caret
                && span.group_range.0 < span.span_range.0
                && cur_byte == 0
            {
                return span.group_range.0;
            }
            let mut byte_count = 0;
            let mut char_count = 0;
            for c in rendered_text.chars() {
                if byte_count >= offset_in_span_bytes {
                    break;
                }
                byte_count += c.len_utf8();
                char_count += 1;
            }
            return (span.span_range.0 + char_count).min(total_raw_len);
        } else if visible_byte == span_end_byte {
            if !is_source && !is_active_caret && span.group_range.1 > span.span_range.1 {
                return span.group_range.1.min(total_raw_len);
            } else {
                return span.span_range.1.min(total_raw_len);
            }
        }

        cur_byte = span_end_byte;
    }

    total_raw_len
}

#[derive(Clone, Copy)]
pub struct LineShapingContext<'a> {
    pub theme: &'a Theme,
    pub override_color: Option<Hsla>,
    pub is_source: bool,
    pub is_monospace: bool,
    pub is_active_caret: bool,
    pub cursor_col: usize,
    pub is_selection_disclosure: bool,
    pub is_heading: bool,
    pub ime_preedit_cols: Option<(usize, usize)>,
}

impl<'a> LineShapingContext<'a> {
    pub fn new(
        theme: &'a Theme,
        override_color: Option<Hsla>,
        is_source: bool,
        is_active_caret: bool,
        cursor_col: usize,
    ) -> Self {
        Self {
            theme,
            override_color,
            is_source,
            is_monospace: is_source,
            is_active_caret,
            cursor_col,
            is_selection_disclosure: false,
            is_heading: false,
            ime_preedit_cols: None,
        }
    }

    pub fn with_monospace(mut self, is_monospace: bool) -> Self {
        self.is_monospace = is_monospace;
        self
    }

    pub fn with_selection_disclosure(mut self, is_selection_disclosure: bool) -> Self {
        self.is_selection_disclosure = is_selection_disclosure;
        self
    }

    pub fn with_heading(mut self, is_heading: bool) -> Self {
        self.is_heading = is_heading;
        self
    }

    pub fn with_ime_preedit(mut self, ime_preedit_cols: Option<(usize, usize)>) -> Self {
        self.ime_preedit_cols = ime_preedit_cols.filter(|(s, e)| s < e);
        self
    }
}

#[inline]
fn char_offset_to_byte(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

/// Styled runs and atomic inline-object advances prepared for GPUI shaping.
pub(crate) struct PreparedLineRuns {
    pub text: String,
    pub runs: Vec<TextRun>,
    pub inline_atoms: Vec<InlineAtom>,
}

/// Resolved typography and optional badge styling for a scaled inline HTML span.
pub(crate) struct ScaledTextRunStyle {
    pub font_size: Pixels,
    pub run: TextRun,
    pub pad_x: Pixels,
    pub pad_y: Pixels,
    pub badge: Option<(Hsla, Hsla)>,
}

fn compute_span_run_style(
    span: &InlineSpan,
    scx: &LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    base_style: &TextStyle,
) -> (Font, Hsla, Option<Hsla>, Option<UnderlineStyle>, Option<StrikethroughStyle>) {
    let pres = span.presentation();
    let mut font = base_style.font();
    let mut color = scx.override_color.unwrap_or(scx.theme.text_primary);
    let mut background_color = None;
    let mut strikethrough = None;
    let mut underline = None;

    if scx.is_source
        || scx.is_monospace
        || pres.uses_monospace()
        || span.syntax_token.is_some()
    {
        font.family = crate::platform::platform_monospace_font().into();
    } else {
        font.family = crate::platform::platform_ui_font().into();
    }

    if let Some(token) = span.syntax_token {
        color = token.color(scx.theme);
        if token.is_italic() {
            font.style = FontStyle::Italic;
        }
    }

    match span.marker {
        Some(MarkerKind::Escape) => {
            color = scx.theme.escape_marker;
        }
        Some(MarkerKind::Comment) => {
            color = scx.theme.syntax_comment;
        }
        Some(MarkerKind::Link) => {
            let link_group = span.link_range.unwrap_or(span.group_range);
            let is_link_hovered = hovered_link_range
                .is_some_and(|range| link_group == range || span.span_range == range);
            if is_link_hovered {
                color = scx.theme.link_fg;
                underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(scx.theme.link_fg),
                    wavy: false,
                });
            } else {
                color = scx.theme.heading_marker;
            }
        }
        Some(MarkerKind::Syntax | MarkerKind::HiddenBlock | MarkerKind::Anchor) => {
            color = scx.theme.heading_marker;
        }
        None => {
            if pres.shows_code_colors() {
                color = scx.theme.inline_code_fg;
                background_color = Some(scx.theme.inline_code_bg);
            } else if pres.shows_mark_background() {
                background_color = Some(scx.theme.search_match);
            }
            if span.is_link {
                let link_group = span.link_range.unwrap_or(span.group_range);
                let is_link_hovered = hovered_link_range
                    .is_some_and(|range| link_group == range || span.span_range == range);
                if !pres.code {
                    color = scx.theme.link_fg;
                }
                if is_link_hovered {
                    underline = Some(UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(scx.theme.link_fg),
                        wavy: false,
                    });
                }
            }
        }
    }

    if scx.is_source
        && span
            .math
            .as_ref()
            .is_some_and(|math| math.is_display && math.source == "$$")
    {
        color = scx.theme.heading_marker;
    }

    if scx.is_heading || pres.bold {
        font.weight = FontWeight::BOLD;
    }
    if pres.italic {
        font.style = FontStyle::Italic;
    }
    if pres.strikethrough {
        strikethrough = Some(StrikethroughStyle {
            thickness: px(1.0),
            color: Some(color),
        });
    }
    if pres.underline && underline.is_none() {
        underline = Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: false,
        });
    }

    (font, color, background_color, underline, strikethrough)
}

pub(crate) fn build_scaled_text_run_style(
    span: &InlineSpan,
    variant: InlineTextVariant,
    scx: &LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    base_font_size: Pixels,
    base_style: &TextStyle,
) -> ScaledTextRunStyle {
    let (font, color, mut background_color, underline, strikethrough) =
        compute_span_run_style(span, scx, hovered_link_range, base_style);
    let font_size = base_font_size * variant.font_scale();
    let (pad_x, pad_y, badge) = if variant.is_badge() {
        background_color = None;
        (
            px((f32::from(base_font_size) * 0.30).max(4.0)),
            px(1.5),
            Some((scx.theme.inline_code_bg, scx.theme.table_cell_border)),
        )
    } else {
        (px(0.0), px(0.0), None)
    };
    let run = TextRun {
        len: span.display_text().len(),
        font,
        color,
        background_color,
        underline,
        strikethrough,
    };
    ScaledTextRunStyle {
        font_size,
        run,
        pad_x,
        pad_y,
        badge,
    }
}

pub(crate) fn measure_scaled_text_width(
    text: &str,
    style: &ScaledTextRunStyle,
    text_system: Option<&std::rc::Rc<WindowTextSystem>>,
    is_mono: bool,
) -> Pixels {
    if let Some(ts) = text_system {
        let shaped = ts.shape_line(
            SharedString::from(text.to_owned()),
            style.font_size,
            std::slice::from_ref(&style.run),
            None,
        );
        return (shaped.width + style.pad_x * 2.0).max(px(1.0));
    }
    let fs = f32::from(style.font_size);
    let text_w: f32 = text
        .chars()
        .map(|c| super::wrap::char_advance_ratio_with_mono(c, is_mono) * fs)
        .sum();
    px((text_w + f32::from(style.pad_x) * 2.0).max(1.0))
}

#[cfg(test)]
pub fn build_line_runs(
    spans: &[InlineSpan],
    scx: LineShapingContext,
    hovered_link_range: Option<(usize, usize)>,
    base_style: &TextStyle,
) -> (String, Vec<TextRun>) {
    let prepared = build_line_runs_impl(spans, scx, hovered_link_range, None, None, base_style);
    (prepared.text, prepared.runs)
}

pub(crate) fn build_line_runs_for_font_size(
    spans: &[InlineSpan],
    scx: LineShapingContext,
    hovered_link_range: Option<(usize, usize)>,
    font_size: Pixels,
    text_system: Option<&std::rc::Rc<WindowTextSystem>>,
    base_style: &TextStyle,
) -> PreparedLineRuns {
    build_line_runs_impl(
        spans,
        scx,
        hovered_link_range,
        Some(font_size),
        text_system,
        base_style,
    )
}

fn build_line_runs_impl(
    spans: &[InlineSpan],
    scx: LineShapingContext,
    hovered_link_range: Option<(usize, usize)>,
    font_size: Option<Pixels>,
    text_system: Option<&std::rc::Rc<WindowTextSystem>>,
    base_style: &TextStyle,
) -> PreparedLineRuns {
    #[cfg(test)]
    preparation_metrics::record();
    let mut line_str = String::new();
    let mut runs = Vec::new();
    let mut inline_atoms = Vec::new();

    for span in spans {
        let is_visible = span.is_visible_for_selection(
            scx.is_active_caret,
            scx.cursor_col,
            scx.is_source,
            scx.is_selection_disclosure,
        );
        if !is_visible {
            continue;
        }

        let rendered_text = span.rendered_text(scx.is_active_caret, scx.cursor_col, scx.is_source);
        if rendered_text.is_empty() {
            continue;
        }

        let span_byte_start = line_str.len();
        let span_byte_len = rendered_text.len();
        line_str.push_str(&rendered_text);

        let uses_atom = span.uses_inline_atom(scx.is_active_caret, scx.cursor_col, scx.is_source);
        let atomic_col = span.is_collapsed_atom(scx.is_active_caret, scx.cursor_col, scx.is_source);
        if uses_atom && let Some(fs) = font_size {
            let width = if span.is_hard_break {
                px(0.0)
            } else if let Some(math) = span.math.as_ref() {
                super::wrap::math_render_size(&math.rendered, fs).width
            } else if let Some(variant) = span.text_variant {
                let scaled_style = build_scaled_text_run_style(
                    span,
                    variant,
                    &scx,
                    hovered_link_range,
                    fs,
                    base_style,
                );
                let is_mono = scx.is_source
                    || scx.is_monospace
                    || span.presentation().uses_monospace();
                measure_scaled_text_width(span.display_text(), &scaled_style, text_system, is_mono)
            } else {
                px(0.0)
            };
            inline_atoms.push(InlineAtom {
                start: span_byte_start,
                end: span_byte_start + span_byte_len,
                width,
            });
        }

        let (font, mut color, background_color, underline, strikethrough) =
            compute_span_run_style(span, &scx, hovered_link_range, base_style);

        if uses_atom {
            color = color.opacity(0.0);
        }

        if let Some((pre_start, pre_end)) = scx.ime_preedit_cols
            && pre_start < pre_end
            && !atomic_col
            && span.math.is_none()
            && span.span_range.0 < pre_end
            && span.span_range.1 > pre_start
        {
            let s = span.span_range.0;
            let e = span.span_range.1;
            let char_count = rendered_text.chars().count();
            let mid_start = pre_start.max(s);
            let mid_end = pre_end.min(e).min(s + char_count);
            if mid_start < mid_end {
                let b_start = char_offset_to_byte(&rendered_text, mid_start - s);
                let b_end = char_offset_to_byte(&rendered_text, mid_end - s);
                let preedit_underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(color),
                    wavy: false,
                });
                for (len, run_underline) in [
                    (b_start, underline),
                    (b_end.saturating_sub(b_start), preedit_underline),
                    (span_byte_len.saturating_sub(b_end), underline),
                ] {
                    if len > 0 {
                        runs.push(TextRun {
                            len,
                            font: font.clone(),
                            color,
                            background_color,
                            underline: run_underline,
                            strikethrough,
                        });
                    }
                }
                continue;
            }
        }

        runs.push(TextRun {
            len: span_byte_len,
            font,
            color,
            background_color,
            underline,
            strikethrough,
        });
    }

    PreparedLineRuns {
        text: line_str,
        runs,
        inline_atoms,
    }
}
