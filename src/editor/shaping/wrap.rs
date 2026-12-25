use gpui::*;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use crate::editor::RenderMode;
use crate::editor::geometry::MIN_LINE_CONTENT_WIDTH;
use crate::editor::render::image::{
    image_card_total_height_with_hint, inline_image_cards_total_height,
};
use crate::markdown::{
    InlineFlowSegment, ParsedLine, collect_inline_images, has_inline_images, segment_spans_for_flow,
};
use crate::theme::Theme;

use super::QUOTE_GUTTER;
use super::cache::{ShapedLineKey, ShapedRowCache, shape_line_or_cached, shape_spans_with_atoms};
use super::row_metrics::WrappedRowMetrics;
use super::runs::{LineShapingContext, build_line_runs_for_font_size};
use std::sync::Arc;

/// Horizontal inner padding on each side of a table cell (`px(8.0)`).
pub(crate) const TABLE_CELL_PADDING_X: Pixels = px(8.0);
/// Minimum outer width for each table cell (`min_w(px(60.0))`).
pub(crate) const TABLE_CELL_MIN_WIDTH: Pixels = px(60.0);
/// Combined left+right outer border width of a table row (`border_l_1` + `border_r_1`).
pub(crate) const TABLE_OUTER_BORDER_X: Pixels = px(2.0);
/// Right divider border width between adjacent table cells (`border_r_1`).
pub(crate) const TABLE_CELL_DIVIDER_X: Pixels = px(1.0);

/// Horizontal box geometry of a single table cell matching `render_table_row`'s flex layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TableCellBox {
    pub outer_x: Pixels,
    pub outer_width: Pixels,
    pub inner_x: Pixels,
    pub inner_width: Pixels,
}

#[inline]
pub(crate) fn table_alignment_to_text_align(align: crate::markdown::TableAlignment) -> TextAlign {
    match align {
        crate::markdown::TableAlignment::Center => TextAlign::Center,
        crate::markdown::TableAlignment::Right => TextAlign::Right,
        _ => TextAlign::Left,
    }
}

#[inline]
pub(crate) fn table_row_vertical_borders(is_header: bool) -> (Pixels, Pixels) {
    if is_header {
        (px(1.0), px(2.0))
    } else {
        (px(0.0), px(1.0))
    }
}

/// Computes `(row_inner_top, row_inner_height)` inside a table row's outer layout height,
/// accounting for quote edge padding, table margins, and horizontal borders.
pub(crate) fn table_row_content_rect(
    row_height: Pixels,
    is_header: bool,
    is_last_row: bool,
    quote_top_padding: Pixels,
    quote_bottom_padding: Pixels,
    base_font_size: f32,
    cell_line_height: Pixels,
) -> (Pixels, Pixels) {
    let table_margin = crate::editor::geometry::table_row_margin(base_font_size);
    let (border_top, border_bottom) = table_row_vertical_borders(is_header);
    let top_pad = quote_top_padding + if is_header { table_margin } else { px(0.0) } + border_top;
    let bottom_pad = quote_bottom_padding
        + if !is_header && is_last_row {
            table_margin
        } else {
            px(0.0)
        }
        + border_bottom;
    let row_inner_h = (row_height - top_pad - bottom_pad).max(cell_line_height);
    (top_pad, row_inner_h)
}

/// Picks the cell index containing `rel_x` (clamped to the first/last cell).
pub(crate) fn table_cell_index_for_x(boxes: &[TableCellBox], rel_x: Pixels) -> usize {
    if boxes.is_empty() {
        return 0;
    }
    boxes
        .iter()
        .position(|b| rel_x >= b.outer_x && rel_x < b.outer_x + b.outer_width)
        .unwrap_or_else(|| {
            if rel_x < boxes[0].outer_x {
                0
            } else {
                boxes.len() - 1
            }
        })
}

/// Result of shaping a single table cell and computing its centered row geometry.
pub(crate) struct ShapedTableCellMetrics {
    pub wrapped_line: Option<Arc<WrappedLine>>,
    pub row_metrics: WrappedRowMetrics,
    pub origin_y: Pixels,
}

/// Shapes a table cell (reusing `ShapedRowCache` when provided) and computes its
/// `WrappedRowMetrics` and vertically centered `origin_y` within the row content box.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shape_table_cell_metrics(
    spans: &[crate::markdown::InlineSpan],
    scx: LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    font_size: Pixels,
    line_height: Pixels,
    inner_cell_w: Pixels,
    row_inner_top: Pixels,
    row_inner_h: Pixels,
    source_line: Option<crate::buffer::SourceLine>,
    cell_idx: Option<usize>,
    buffer_revision: u64,
    shaped_rows: Option<&Rc<RefCell<ShapedRowCache>>>,
    text_system: &Rc<WindowTextSystem>,
    base_style: &TextStyle,
) -> ShapedTableCellMetrics {
    let wrap_width = Some(inner_cell_w);
    let wrapped_line = if let (Some(src_line), Some(cache)) = (source_line, shaped_rows) {
        let key = ShapedLineKey::new(
            buffer_revision,
            src_line.index(),
            cell_idx,
            scx.theme,
            font_size,
            wrap_width,
            None,
            &scx,
            hovered_link_range,
        );
        shape_line_or_cached(
            &key,
            spans,
            scx,
            hovered_link_range,
            font_size,
            wrap_width,
            text_system,
            base_style,
            Some(cache),
        )
        .and_then(|cached| cached.wrapped_line)
    } else {
        shape_spans_with_atoms(
            spans,
            scx,
            hovered_link_range,
            font_size,
            wrap_width,
            text_system,
            base_style,
        )
        .and_then(|mut lines| lines.drain(..).next())
        .map(Arc::new)
    };
    let row_metrics = match wrapped_line.as_deref() {
        Some(wl) => WrappedRowMetrics::compute_for_spans(wl, line_height, spans, &scx, font_size),
        None => WrappedRowMetrics::empty(line_height),
    };
    let origin_y = row_inner_top + (row_inner_h - row_metrics.total_height()).max(px(0.0)) / 2.0;
    ShapedTableCellMetrics {
        wrapped_line,
        row_metrics,
        origin_y,
    }
}

/// Computes horizontal cell boxes matching `render_table_row`'s border-box flex layout
/// (outer row borders, inter-cell dividers, `min_w(60px)`, and horizontal padding).
pub(crate) fn compute_table_cell_boxes(row_width: Pixels, num_cells: usize) -> Vec<TableCellBox> {
    if num_cells == 0 {
        return Vec::new();
    }
    let total_w = row_width.max(px(100.0));
    let content_w = (total_w - TABLE_OUTER_BORDER_X).max(px(10.0));
    let cell_outer_w = (content_w / (num_cells as f32)).max(TABLE_CELL_MIN_WIDTH);
    let mut x = px(1.0);
    (0..num_cells)
        .map(|idx| {
            let is_last = idx + 1 == num_cells;
            let border_r = if is_last {
                px(0.0)
            } else {
                TABLE_CELL_DIVIDER_X
            };
            let inner_width = (cell_outer_w - border_r - TABLE_CELL_PADDING_X * 2.0).max(px(10.0));
            let cell = TableCellBox {
                outer_x: x,
                outer_width: cell_outer_w,
                inner_x: x + TABLE_CELL_PADDING_X,
                inner_width,
            };
            x += cell_outer_w;
            cell
        })
        .collect()
}

#[inline]
pub fn quote_content_indent_px(parsed: &ParsedLine, space_width: Pixels) -> Pixels {
    px(parsed
        .quote
        .map_or(0.0, |quote| quote.content_indent as f32)
        * f32::from(space_width))
}

/// Computes the centered document content container width based on window width,
/// render mode, the configured [`EditorWidth`](crate::config::EditorWidth) preset,
/// and the current editor font size (scaling the preset proportionally with zoom).
pub fn compute_content_width_for(
    window_width: Pixels,
    mode: RenderMode,
    editor_width: crate::config::EditorWidth,
    font_size: f32,
) -> Pixels {
    let scale = (font_size / crate::config::UserPreferences::DEFAULT_EDITOR_FONT_SIZE).max(0.1);
    let available = window_width - crate::editor::layout::CONTENT_HORIZONTAL_PADDING;
    let capped = match editor_width.max_container_width(mode) {
        Some(max_w) => {
            let base_content_w =
                f32::from(max_w - crate::editor::layout::CONTENT_HORIZONTAL_PADDING);
            available.min(px((base_content_w * scale).round()))
        }
        None => available,
    };
    capped.max(px(200.0))
}

/// Computes the centered document content container width using the default `Standard` preset
/// at the default `15px` zoom level.
#[inline]
pub fn compute_content_width(window_width: Pixels, mode: RenderMode) -> Pixels {
    compute_content_width_for(
        window_width,
        mode,
        crate::config::EditorWidth::Standard,
        crate::config::UserPreferences::DEFAULT_EDITOR_FONT_SIZE,
    )
}

/// Effective width available to a parsed line after its outer quote and raw
/// visual indentation have been applied.
pub fn effective_content_width(
    content_width: Pixels,
    parsed: &ParsedLine,
    mode: RenderMode,
    indent_px: Pixels,
) -> Pixels {
    if mode == RenderMode::LivePreview
        && let Some(quote) = parsed.quote
    {
        let quote_depth = quote.depth.max(1);
        (content_width - QUOTE_GUTTER * quote_depth as f32 - indent_px).max(MIN_LINE_CONTENT_WIDTH)
    } else {
        content_width
    }
}

#[inline]
pub fn table_cell_font_metrics_for(
    is_header: bool,
    base_font_size: f32,
    line_height_factor: f32,
) -> (Pixels, Pixels) {
    let scale = base_font_size / 15.0;
    let lh_ratio = line_height_factor / 1.6;
    if is_header {
        (
            px((14.0 * scale).round()),
            px((22.0 * scale * lh_ratio).round()),
        )
    } else {
        (
            px((13.5 * scale).round()),
            px((20.0 * scale * lh_ratio).round()),
        )
    }
}

#[inline]
fn is_wide_char(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x115f
            | 0x2329..=0x232a
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe10..=0xfe19
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x20000..=0x3fffd
    )
}

/// Approximate character advance ratio (relative to `font_size`) used when no `TextSystem` is available.
#[inline]
pub fn char_advance_ratio_with_mono(c: char, is_monospace: bool) -> f32 {
    if is_wide_char(c) {
        1.05
    } else if is_monospace {
        0.60
    } else {
        match c {
            ' ' => 0.28,
            '.' | ',' | ':' | ';' | '!' | '|' | '\'' | '`' => 0.30,
            'i' | 'l' | 'j' | 'I' | 't' | 'f' | 'r' => 0.38,
            '[' | ']' | '(' | ')' | '{' | '}' | '/' | '\\' | '-' | '_' => 0.45,
            '0'..='9' => 0.58,
            'm' => 0.85,
            'w' => 0.75,
            'M' | 'W' => 0.90,
            'A'..='Z' => 0.68,
            '@' | '#' | '%' | '&' | '+' | '=' | '<' | '>' | '~' | '$' | '^' | '*' => 0.65,
            _ => 0.53,
        }
    }
}

/// Computes wrapped visual line count by shaping the styled runs with GPUI's `shape_text`,
/// the same path used for painting, so layout heights match rendered wrapping exactly.
/// Falls back to token- and boundary-aware estimation when no text system is available.
#[allow(clippy::too_many_arguments)]
pub fn calculate_visual_lines_with_runs(
    text: &str,
    runs: &[TextRun],
    font: Font,
    font_size: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_monospace: bool,
) -> usize {
    calculate_visual_lines_with_atoms(
        text,
        runs,
        &[],
        font,
        font_size,
        available_width,
        soft_wrap,
        text_system,
        is_monospace,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_visual_lines_for_spans(
    spans: &[crate::markdown::InlineSpan],
    scx: LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    font: Font,
    font_size: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_monospace: bool,
) -> usize {
    let prepared = build_line_runs_for_font_size(
        spans,
        scx,
        hovered_link_range,
        font_size,
        text_system,
        &TextStyle::default(),
    );
    calculate_visual_lines_with_atoms(
        &prepared.text,
        &prepared.runs,
        &prepared.inline_atoms,
        font,
        font_size,
        available_width,
        soft_wrap,
        text_system,
        is_monospace,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_visual_lines_with_atoms(
    text: &str,
    runs: &[TextRun],
    inline_atoms: &[InlineAtom],
    font: Font,
    font_size: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_monospace: bool,
) -> usize {
    if !soft_wrap || text.is_empty() || available_width <= px(0.0) {
        return text.split_terminator('\u{2028}').count().max(1);
    }

    if let Some(ts) = text_system {
        let default_runs;
        let runs = if runs.is_empty() {
            default_runs = [TextRun {
                len: text.len(),
                font,
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            &default_runs[..]
        } else {
            runs
        };
        match ts.shape_text_with_atoms(
            SharedString::from(text.to_string()),
            font_size,
            runs,
            inline_atoms,
            Some(available_width),
            None,
        ) {
            Ok(lines) => {
                return lines
                    .iter()
                    .map(|line| line.wrap_boundaries.len() + 1)
                    .sum::<usize>()
                    .max(1);
            }
            Err(err) => {
                crate::notifications::warn(
                    "editor",
                    format!("shape_text failed while measuring wrapped lines: {err:#}"),
                );
            }
        }
    }

    calculate_wrapped_visual_lines_with_atoms_fallback(
        text,
        runs,
        inline_atoms,
        font_size,
        available_width,
        soft_wrap,
        is_monospace,
    )
}

/// Token- and boundary-aware line wrap estimation with per-run monospace awareness used when `TextSystem` is unavailable.
pub fn calculate_wrapped_visual_lines_with_runs_fallback(
    text: &str,
    runs: &[TextRun],
    font_size: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    fallback_is_monospace: bool,
) -> usize {
    calculate_wrapped_visual_lines_with_atoms_fallback(
        text,
        runs,
        &[],
        font_size,
        available_width,
        soft_wrap,
        fallback_is_monospace,
    )
}

fn calculate_wrapped_visual_lines_with_atoms_fallback(
    text: &str,
    runs: &[TextRun],
    inline_atoms: &[InlineAtom],
    font_size: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    fallback_is_monospace: bool,
) -> usize {
    if !soft_wrap || text.is_empty() || available_width <= px(0.0) {
        return text.split_terminator('\u{2028}').count().max(1);
    }
    let fs = f32::from(font_size);
    let avail = f32::from(available_width);
    if avail <= 0.0 {
        return 1;
    }

    let is_run_mono: Vec<bool> = runs
        .iter()
        .map(|r| {
            fallback_is_monospace
                || r.font.family.to_lowercase().contains("mono")
                || r.font.family.as_ref() == crate::platform::platform_monospace_font()
        })
        .collect();

    let mut visual_lines = 1;
    let mut current_line_w = 0.0;
    let mut pending_word_w = 0.0;

    let mut current_run_idx = 0;
    let mut current_run_end = runs.first().map(|r| r.len).unwrap_or(text.len());
    let mut next_atom_idx = 0;

    for (byte_ix, c) in text.char_indices() {
        if c == '\u{2028}' {
            if byte_ix + c.len_utf8() < text.len() {
                visual_lines += 1;
            }
            current_line_w = 0.0;
            pending_word_w = 0.0;
            continue;
        }
        while next_atom_idx < inline_atoms.len() && inline_atoms[next_atom_idx].end <= byte_ix {
            next_atom_idx += 1;
        }
        if let Some(atom) = inline_atoms.get(next_atom_idx)
            && byte_ix >= atom.start
            && byte_ix < atom.end
        {
            if byte_ix == atom.start {
                let atom_w = f32::from(atom.width).max(0.0);
                current_line_w += pending_word_w;
                pending_word_w = 0.0;
                if current_line_w > 0.0 && current_line_w + atom_w > avail {
                    visual_lines += 1;
                    current_line_w = atom_w;
                } else {
                    current_line_w += atom_w;
                }
            }
            continue;
        }

        while byte_ix >= current_run_end && current_run_idx + 1 < runs.len() {
            current_run_idx += 1;
            current_run_end += runs[current_run_idx].len;
        }
        let is_mono = is_run_mono
            .get(current_run_idx)
            .copied()
            .unwrap_or(fallback_is_monospace);
        let char_w = fs * char_advance_ratio_with_mono(c, is_mono);
        let is_cjk = is_wide_char(c);
        let is_space = c == ' ' || c == '\t';
        let is_break_punct = matches!(
            c,
            '/' | '\\'
                | '-'
                | '_'
                | '.'
                | ','
                | ':'
                | ';'
                | '?'
                | '!'
                | ')'
                | ']'
                | '}'
                | '&'
                | '='
                | '%'
        );

        if is_space {
            current_line_w += pending_word_w;
            pending_word_w = 0.0;
            if current_line_w + char_w > avail {
                visual_lines += 1;
                current_line_w = 0.0;
            } else {
                current_line_w += char_w;
            }
        } else if is_cjk {
            current_line_w += pending_word_w;
            pending_word_w = 0.0;
            if current_line_w + char_w > avail {
                visual_lines += 1;
                current_line_w = char_w;
            } else {
                current_line_w += char_w;
            }
        } else if is_break_punct {
            pending_word_w += char_w;
            if current_line_w + pending_word_w > avail {
                if current_line_w > 0.0 {
                    visual_lines += 1;
                }
                while pending_word_w > avail {
                    visual_lines += 1;
                    pending_word_w -= avail;
                }
                current_line_w = pending_word_w;
                pending_word_w = 0.0;
            } else {
                current_line_w += pending_word_w;
                pending_word_w = 0.0;
            }
        } else {
            pending_word_w += char_w;
            if pending_word_w > avail {
                if current_line_w > 0.0 {
                    visual_lines += 1;
                }
                while pending_word_w > avail {
                    visual_lines += 1;
                    pending_word_w -= avail;
                }
            } else if current_line_w + pending_word_w > avail && current_line_w > 0.0 {
                visual_lines += 1;
                current_line_w = 0.0;
            }
        }
    }

    if current_line_w + pending_word_w > avail {
        visual_lines += 1;
    }

    visual_lines.max(1)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_spans_block_metrics(
    spans: &[crate::markdown::InlineSpan],
    scx: LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    base_font: Font,
    font_size: Pixels,
    line_height: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_monospace: bool,
    source_line: Option<crate::buffer::SourceLine>,
    cell_idx: Option<usize>,
    segment_idx: Option<usize>,
    buffer_revision: u64,
    theme: &Theme,
    override_color: Option<Hsla>,
    shaped_rows: Option<&Rc<RefCell<ShapedRowCache>>>,
) -> (usize, Pixels, Option<WrappedRowMetrics>) {
    let wrap_width = (soft_wrap && available_width > px(0.0)).then_some(available_width);

    if let Some(ts) = text_system
        && font_size > px(0.0)
        && available_width > px(0.0)
    {
        let wrapped = if let (Some(src_line), Some(cache)) = (source_line, shaped_rows) {
            let key = ShapedLineKey::new(
                buffer_revision,
                src_line.index(),
                cell_idx,
                theme,
                font_size,
                wrap_width,
                override_color,
                &scx,
                hovered_link_range,
            )
            .with_segment(segment_idx);
            shape_line_or_cached(
                &key,
                spans,
                scx,
                hovered_link_range,
                font_size,
                wrap_width,
                ts,
                &TextStyle::default(),
                Some(cache),
            )
            .and_then(|cached| cached.wrapped_line)
        } else {
            shape_spans_with_atoms(
                spans,
                scx,
                hovered_link_range,
                font_size,
                wrap_width,
                ts,
                &TextStyle::default(),
            )
            .and_then(|lines| lines.into_iter().next())
            .map(Arc::new)
        };
        if let Some(wrapped_line) = wrapped {
            let metrics = WrappedRowMetrics::compute_for_spans(
                &wrapped_line,
                line_height,
                spans,
                &scx,
                font_size,
            );
            let visual_lines = metrics.row_count();
            let total_height = metrics.total_height();
            return (visual_lines, total_height, Some(metrics));
        }
        return (1, line_height.max(px(0.0)), None);
    }

    let math_runs = super::row_metrics::collect_math_runs(
        spans,
        scx.is_active_caret,
        scx.cursor_col,
        scx.is_source,
        scx.is_selection_disclosure,
    );
    let visual_lines = calculate_visual_lines_for_spans(
        spans,
        scx,
        hovered_link_range,
        base_font,
        font_size,
        available_width,
        soft_wrap,
        text_system,
        is_monospace,
    );
    let max_math_height = math_runs
        .iter()
        .map(|(math, _)| super::row_metrics::math_render_metrics(&math.rendered, font_size).height)
        .fold(px(0.0), Pixels::max);
    let total_height =
        WrappedRowMetrics::fallback_block_height(visual_lines, line_height, max_math_height);
    (visual_lines, total_height, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_spans_block_height(
    spans: &[crate::markdown::InlineSpan],
    scx: LineShapingContext<'_>,
    hovered_link_range: Option<(usize, usize)>,
    base_font: Font,
    font_size: Pixels,
    line_height: Pixels,
    available_width: Pixels,
    soft_wrap: bool,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_monospace: bool,
    source_line: Option<crate::buffer::SourceLine>,
    cell_idx: Option<usize>,
    segment_idx: Option<usize>,
    buffer_revision: u64,
    theme: &Theme,
    override_color: Option<Hsla>,
    shaped_rows: Option<&Rc<RefCell<ShapedRowCache>>>,
) -> (usize, Pixels) {
    let (visual_lines, total_height, _) = measure_spans_block_metrics(
        spans,
        scx,
        hovered_link_range,
        base_font,
        font_size,
        line_height,
        available_width,
        soft_wrap,
        text_system,
        is_monospace,
        source_line,
        cell_idx,
        segment_idx,
        buffer_revision,
        theme,
        override_color,
        shaped_rows,
    );
    (visual_lines, total_height)
}

#[allow(clippy::too_many_arguments)]
pub fn calculate_table_row_height_with_metrics(
    cells: &[crate::markdown::TableCell],
    is_header: bool,
    is_active: bool,
    cursor_col: usize,
    container_width: Pixels,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_selection_disclosure: bool,
    ime_preedit_cols: Option<(usize, usize)>,
    base_font_size: f32,
    line_height_factor: f32,
) -> Pixels {
    calculate_table_row_height_cached(
        cells,
        is_header,
        is_active,
        cursor_col,
        container_width,
        text_system,
        is_selection_disclosure,
        ime_preedit_cols,
        base_font_size,
        line_height_factor,
        None,
        0,
        &crate::theme::DEFAULT_THEME,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn calculate_table_row_height_cached(
    cells: &[crate::markdown::TableCell],
    is_header: bool,
    is_active: bool,
    cursor_col: usize,
    container_width: Pixels,
    text_system: Option<&Rc<WindowTextSystem>>,
    is_selection_disclosure: bool,
    ime_preedit_cols: Option<(usize, usize)>,
    base_font_size: f32,
    line_height_factor: f32,
    source_line: Option<crate::buffer::SourceLine>,
    buffer_revision: u64,
    theme: &Theme,
    hovered_link_range: Option<(usize, usize)>,
    shaped_rows: Option<&Rc<RefCell<ShapedRowCache>>>,
    doc_path: Option<&Path>,
) -> Pixels {
    let scale = base_font_size / 15.0;
    let lh_ratio = line_height_factor / 1.6;
    let min_h = if is_header {
        px((34.0 * scale * lh_ratio).round())
    } else {
        px((30.0 * scale * lh_ratio).round())
    };
    if cells.is_empty() {
        return min_h;
    }

    let cell_boxes = compute_table_cell_boxes(container_width, cells.len());

    let (font_size, line_height) =
        table_cell_font_metrics_for(is_header, base_font_size, line_height_factor);
    let cell_font = font(crate::platform::platform_ui_font());
    let disclosure_cell_idx = if is_active {
        Some(crate::markdown::table::get_cell_index_for_col(
            cells, cursor_col,
        ))
    } else {
        None
    };

    let mut max_plain_cell_height = px(0.0);
    let mut max_image_cell_height = px(0.0);

    for (c_idx, cell) in cells.iter().enumerate() {
        let inner_cell_w = cell_boxes[c_idx].inner_width;
        let is_disclosure_cell = disclosure_cell_idx == Some(c_idx);
        let scx = LineShapingContext::new(theme, None, false, is_disclosure_cell, cursor_col)
            .with_selection_disclosure(is_selection_disclosure)
            .with_ime_preedit(ime_preedit_cols);

        if has_inline_images(&cell.spans) {
            let cell_h = if is_disclosure_cell {
                let (_, text_h) = measure_spans_block_height(
                    &cell.spans,
                    scx,
                    hovered_link_range,
                    cell_font.clone(),
                    font_size,
                    line_height,
                    inner_cell_w,
                    true,
                    text_system,
                    false,
                    source_line,
                    Some(c_idx),
                    None,
                    buffer_revision,
                    theme,
                    None,
                    shaped_rows,
                );
                let images = collect_inline_images(&cell.spans);
                text_h
                    + inline_image_cards_total_height(
                        &images,
                        doc_path,
                        inner_cell_w,
                        base_font_size,
                    )
            } else {
                let mut sum_h = px(0.0);
                for segment in segment_spans_for_flow(&cell.spans) {
                    match segment {
                        InlineFlowSegment::Text { seg_idx, spans, .. } => {
                            let (_, seg_h) = measure_spans_block_height(
                                spans,
                                scx,
                                hovered_link_range,
                                cell_font.clone(),
                                font_size,
                                line_height,
                                inner_cell_w,
                                true,
                                text_system,
                                false,
                                source_line,
                                Some(c_idx),
                                Some(seg_idx),
                                buffer_revision,
                                theme,
                                None,
                                shaped_rows,
                            );
                            sum_h += seg_h;
                        }
                        InlineFlowSegment::Image(img) => {
                            sum_h += image_card_total_height_with_hint(
                                &img.url,
                                doc_path,
                                inner_cell_w,
                                base_font_size,
                                img.size_hint,
                            );
                        }
                    }
                }
                sum_h
            };
            max_image_cell_height = max_image_cell_height.max(cell_h);
            continue;
        }

        let (_, cell_h) = measure_spans_block_height(
            &cell.spans,
            scx,
            hovered_link_range,
            cell_font.clone(),
            font_size,
            line_height,
            inner_cell_w,
            true,
            text_system,
            false,
            source_line,
            Some(c_idx),
            None,
            buffer_revision,
            theme,
            None,
            shaped_rows,
        );
        max_plain_cell_height = max_plain_cell_height.max(cell_h);
    }

    let pad = if is_header {
        px((12.0 * scale).round())
    } else {
        px((10.0 * scale).round())
    };
    (pad + max_plain_cell_height.max(max_image_cell_height)).max(min_h)
}

pub(crate) fn math_render_size(math: &crate::math::MathSvg, font_size: Pixels) -> Size<Pixels> {
    let m = super::row_metrics::math_render_metrics(math, font_size);
    size(m.width, m.height)
}

#[cfg(test)]
mod math_render_geometry_tests {
    use super::super::row_metrics::math_render_metrics;
    use super::{compute_table_cell_boxes, math_render_size};
    use gpui::px;

    #[test]
    fn math_is_scaled_up_from_the_editor_font_size() {
        let math = crate::math::prepare_latex(r"\omega", false).unwrap();
        let font_size = px(16.0);
        let size = math_render_size(&math, font_size);
        let metrics = math_render_metrics(&math, font_size);

        assert_eq!(
            size.width,
            px(math.width_milli_em as f32 * 16.0 * 1.2 / 1000.0)
        );
        assert_eq!(
            size.height,
            px(math.height_milli_em as f32 * 16.0 * 1.2 / 1000.0)
        );
        assert!(
            (f32::from(metrics.ascent + metrics.descent) - f32::from(size.height)).abs() < 1e-4
        );
    }

    #[test]
    fn table_cell_boxes_account_for_outer_and_divider_borders() {
        let boxes = compute_table_cell_boxes(px(302.0), 3);
        assert_eq!(boxes.len(), 3);
        assert_eq!(boxes[0].outer_x, px(1.0));
        assert_eq!(boxes[0].outer_width, px(100.0));
        assert_eq!(boxes[0].inner_width, px(83.0));
        assert_eq!(boxes[1].inner_width, px(83.0));
        assert_eq!(boxes[2].inner_width, px(84.0));
    }
}
