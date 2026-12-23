use std::cell::RefCell;
use std::rc::Rc;

use gpui::*;

use crate::buffer::{Selection, SourceLine};
use crate::editor::LineRenderContext;
use crate::editor::geometry::{
    IMAGE_CARD_MARGIN_Y, IMAGE_SOURCE_GAP, LineTextSpec, PaintedFlowSegment,
    PaintedLineGeometryCache,
};
use crate::editor::shaping::{render_shaped_line, render_shaped_line_slice};
use crate::markdown::{
    InlineFlowSegment, InlineImageRef, ParsedLine, collect_inline_images, segment_spans_for_flow,
};
use crate::theme::Theme;
pub use crate::ui::render_loading_metaball_animation;
use crate::ui::{Icon, IconName, IconSize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardAlign {
    Left,
    Center,
    Right,
}

#[inline]
pub(crate) fn is_line_selected(source_line: SourceLine, selection: Selection) -> bool {
    if selection.is_empty() {
        return false;
    }
    let (start, end) = selection.range();
    source_line >= start.line && source_line <= end.line
}

#[inline]
pub(crate) fn unique_image_element_id(line_idx: usize, col_start: usize) -> u64 {
    ((line_idx as u64) << 24) | ((col_start as u64) & 0x00FF_FFFF)
}

/// Computes the rendered `(width, height, has_known_dimensions)` of an image card
/// scaled by editor zoom (`base_font_size / 15.0`), constrained to `max_width`,
/// and honoring explicit HTML `width`/`height` hints when present.
pub(crate) fn image_card_display_size_with_hint(
    url: &str,
    doc_path: Option<&std::path::Path>,
    max_width: Pixels,
    base_font_size: f32,
    size_hint: Option<(Option<u32>, Option<u32>)>,
) -> (Pixels, Pixels, bool) {
    let max_w = max_width.max(px(1.0));
    let scale =
        (base_font_size / crate::config::UserPreferences::DEFAULT_EDITOR_FONT_SIZE).max(0.1);
    let cached_dims = if crate::http::is_url_loaded(url) {
        crate::http::read_cache(|cache| {
            cache.get_size(&crate::http::image_size_key(url, doc_path))
        })
        .filter(|(w, h)| *w > 0 && *h > 0)
    } else {
        None
    };

    if let Some((hint_w, hint_h)) = size_hint {
        match (hint_w, hint_h) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {
                let scaled_w = (w as f32) * scale;
                let display_w = px(scaled_w.min(f32::from(max_w))).max(px(1.0));
                let display_h = px((h as f32) * scale * (f32::from(display_w) / scaled_w))
                    .max(px(1.0));
                return (display_w, display_h, true);
            }
            (Some(w), None) if w > 0 => {
                let scaled_w = (w as f32) * scale;
                let display_w = px(scaled_w.min(f32::from(max_w))).max(px(1.0));
                let display_h = if let Some((cw, ch)) = cached_dims {
                    px((ch as f32) * f32::from(display_w) / (cw as f32)).max(px(1.0))
                } else {
                    px((140.0 * scale).round()).max(px(1.0))
                };
                return (display_w, display_h, cached_dims.is_some());
            }
            (None, Some(h)) if h > 0 => {
                let scaled_h = (h as f32) * scale;
                if let Some((cw, ch)) = cached_dims {
                    let nat_w = scaled_h * (cw as f32) / (ch as f32);
                    let display_w = px(nat_w.min(f32::from(max_w))).max(px(1.0));
                    let display_h = px(scaled_h * (f32::from(display_w) / nat_w)).max(px(1.0));
                    return (display_w, display_h, true);
                }
                return (max_w, px(scaled_h).max(px(1.0)), true);
            }
            _ => {}
        }
    }

    if crate::http::is_url_loaded(url) {
        if let Some((w, h)) = cached_dims {
            let scaled_w = (w as f32) * scale;
            let display_w = px(scaled_w.min(f32::from(max_w))).max(px(1.0));
            let display_h = px((h as f32) * f32::from(display_w) / (w as f32));
            (display_w, display_h, true)
        } else {
            (max_w, px((40.0 * scale).round()), false)
        }
    } else if crate::http::is_url_failed(url) {
        (max_w, px((40.0 * scale).round()), false)
    } else {
        (max_w, px((140.0 * scale).round()), false)
    }
}

/// Total vertical height occupied by an image preview card including top/bottom margins.
#[inline]
pub(crate) fn image_card_total_height(
    url: &str,
    doc_path: Option<&std::path::Path>,
    max_width: Pixels,
    base_font_size: f32,
) -> Pixels {
    image_card_total_height_with_hint(url, doc_path, max_width, base_font_size, None)
}

#[inline]
pub(crate) fn image_card_total_height_with_hint(
    url: &str,
    doc_path: Option<&std::path::Path>,
    max_width: Pixels,
    base_font_size: f32,
    size_hint: Option<(Option<u32>, Option<u32>)>,
) -> Pixels {
    let (_, img_h, _) =
        image_card_display_size_with_hint(url, doc_path, max_width, base_font_size, size_hint);
    img_h + IMAGE_CARD_MARGIN_Y * 2.0
}

/// Total height for expanded inline images, including the flex gap before each card.
pub(crate) fn inline_image_cards_total_height(
    images: &[InlineImageRef],
    doc_path: Option<&std::path::Path>,
    available_w: Pixels,
    base_font_size: f32,
) -> Pixels {
    images
        .iter()
        .map(|image| {
            image_card_total_height_with_hint(
                &image.url,
                doc_path,
                available_w,
                base_font_size,
                image.size_hint,
            ) + IMAGE_SOURCE_GAP
        })
        .fold(px(0.0), |total, height| total + height)
}

pub(super) fn render_image_line(
    source_line: SourceLine,
    parsed: &ParsedLine,
    lrc: &LineRenderContext,
    spec: &LineTextSpec,
    alt: &str,
    url: &str,
) -> AnyElement {
    let fallback_ref = InlineImageRef {
        alt: alt.to_string(),
        url: url.to_string(),
        size_hint: None,
        group_range: (0, parsed.raw_text.chars().count()),
        span_indices: 0..parsed.spans.len(),
    };
    let inner = render_mixed_flow_content_with_fallback(
        source_line,
        parsed,
        lrc,
        spec,
        Some(lrc.theme.text_secondary),
        CardAlign::Center,
        Some(fallback_ref),
    );
    div()
        .w_full()
        .pl(lrc.indent_px)
        .pt(spec.padding_top)
        .pb(spec.padding_bottom)
        .child(inner)
        .into_any_element()
}

pub(super) fn render_mixed_flow_content(
    source_line: SourceLine,
    parsed: &ParsedLine,
    lrc: &LineRenderContext,
    spec: &LineTextSpec,
    override_color: Option<Hsla>,
    align: CardAlign,
) -> AnyElement {
    render_mixed_flow_content_with_fallback(
        source_line,
        parsed,
        lrc,
        spec,
        override_color,
        align,
        None,
    )
}

fn render_mixed_flow_content_with_fallback(
    source_line: SourceLine,
    parsed: &ParsedLine,
    lrc: &LineRenderContext,
    spec: &LineTextSpec,
    override_color: Option<Hsla>,
    align: CardAlign,
    fallback_image: Option<InlineImageRef>,
) -> AnyElement {
    let is_selected_line = is_line_selected(source_line, lrc.selection);
    let should_show_source = lrc.is_active_line || lrc.is_disclosure_line || is_selected_line;

    if should_show_source {
        let mut active_lrc = *lrc;
        if is_selected_line {
            active_lrc.is_active_line = true;
            active_lrc.is_disclosure_line = true;
        }
        let text_canvas = render_shaped_line(
            source_line,
            parsed,
            &active_lrc,
            spec.font_size,
            spec.line_height,
            override_color,
            spec.shaping_mode,
        );
        let mut images = collect_inline_images(&parsed.spans);
        if images.is_empty()
            && let Some(fallback) = fallback_image
        {
            images.push(fallback);
        }

        let mut container = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(IMAGE_SOURCE_GAP)
            .child(div().w_full().child(text_canvas));

        for img_ref in images {
            let card = render_image_preview_card(
                source_line,
                None,
                &img_ref.alt,
                &img_ref.url,
                img_ref.size_hint,
                img_ref.group_range,
                spec.available_width,
                lrc.font_size,
                align,
                false,
                true,
                lrc.disclosure_col,
                lrc.is_selection_disclosure,
                lrc.doc_path,
                lrc.theme,
                lrc.catalog,
                lrc.painted_lines.cloned(),
            );
            container = container.child(card);
        }
        container.into_any_element()
    } else {
        let segments = segment_spans_for_flow(&parsed.spans);
        let mut container = div().w_full().flex().flex_col();
        if segments.is_empty()
            && let Some(fallback) = fallback_image
        {
            let card = render_image_preview_card(
                source_line,
                None,
                &fallback.alt,
                &fallback.url,
                fallback.size_hint,
                fallback.group_range,
                spec.available_width,
                lrc.font_size,
                align,
                true,
                false,
                lrc.disclosure_col,
                lrc.is_selection_disclosure,
                lrc.doc_path,
                lrc.theme,
                lrc.catalog,
                lrc.painted_lines.cloned(),
            );
            return container.child(card).into_any_element();
        }

        for segment in segments {
            match segment {
                InlineFlowSegment::Text {
                    seg_idx,
                    span_indices,
                    spans,
                } => {
                    let text_canvas = render_shaped_line_slice(
                        source_line,
                        parsed,
                        spans,
                        span_indices,
                        Some(seg_idx),
                        lrc,
                        spec.font_size,
                        spec.line_height,
                        override_color,
                        spec.shaping_mode,
                    );
                    container = container.child(text_canvas);
                }
                InlineFlowSegment::Image(img_ref) => {
                    let card = render_image_preview_card(
                        source_line,
                        None,
                        &img_ref.alt,
                        &img_ref.url,
                        img_ref.size_hint,
                        img_ref.group_range,
                        spec.available_width,
                        lrc.font_size,
                        align,
                        true,
                        false,
                        lrc.disclosure_col,
                        lrc.is_selection_disclosure,
                        lrc.doc_path,
                        lrc.theme,
                        lrc.catalog,
                        lrc.painted_lines.cloned(),
                    );
                    container = container.child(card);
                }
            }
        }
        container.into_any_element()
    }
}

pub fn resolve_image_source(url: &str, doc_path: Option<&std::path::Path>) -> ImageSource {
    let clean = url.trim();
    if let Some(path) = crate::http::parse_file_url_path(clean, doc_path) {
        ImageSource::Resource(Resource::Path(path.into()))
    } else {
        ImageSource::Resource(Resource::Uri(clean.to_string().into()))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_image_preview_card(
    source_line: SourceLine,
    cell_idx: Option<usize>,
    alt: &str,
    url: &str,
    size_hint: Option<(Option<u32>, Option<u32>)>,
    group_range: (usize, usize),
    max_width: Pixels,
    base_font_size: f32,
    align: CardAlign,
    record_flow_bounds: bool,
    is_active_caret: bool,
    disclosure_col: usize,
    is_selection_disclosure: bool,
    doc_path: Option<&std::path::Path>,
    theme: &Theme,
    catalog: &crate::i18n::MessageCatalog,
    painted_lines: Option<Rc<RefCell<PaintedLineGeometryCache>>>,
) -> AnyElement {
    let line_idx = source_line.index();
    let elem_id = unique_image_element_id(line_idx, group_range.0);
    let alt_string = if alt.is_empty() {
        "Image".to_string()
    } else {
        alt.to_string()
    };
    let image_source = resolve_image_source(url, doc_path);
    let accent_color = theme.text_accent;
    let muted_color = theme.text_muted;
    let failed_text: SharedString = catalog
        .format(
            crate::i18n::TextKey::EditorImageLoadFailed,
            &[("alt", &alt_string)],
        )
        .into();

    let (display_w, display_h, has_dims) =
        image_card_display_size_with_hint(url, doc_path, max_width, base_font_size, size_hint);
    let mut img_element = img(image_source)
        .id(ElementId::NamedInteger("editor_img".into(), elem_id))
        .w(display_w)
        .max_w_full()
        .rounded(px(6.0))
        .with_loading(move || {
            div()
                .w_full()
                .h(px(140.0))
                .flex()
                .items_center()
                .justify_center()
                .child(render_loading_metaball_animation(
                    ElementId::NamedInteger("loading_metaball".into(), elem_id),
                    accent_color,
                    px(48.0),
                ))
                .into_any_element()
        })
        .with_fallback(move || {
            div()
                .w_full()
                .h(px(40.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .text_size(px(12.0))
                .text_color(muted_color)
                .child(
                    Icon::new(IconName::ImageBroken)
                        .size(IconSize::Small)
                        .color(muted_color),
                )
                .child(failed_text.clone())
                .into_any_element()
        });
    if has_dims {
        img_element = img_element.h(display_h);
    }

    let wrapper = div().w_full().my(IMAGE_CARD_MARGIN_Y).flex().flex_col();
    let wrapper = match align {
        CardAlign::Left => wrapper.items_start(),
        CardAlign::Center => wrapper.items_center(),
        CardAlign::Right => wrapper.items_end(),
    };
    let card = wrapper.child(img_element).into_any_element();

    if record_flow_bounds {
        FlowBoundsElement {
            child: card,
            painted_lines,
            source_line,
            cell_idx,
            is_active_caret,
            disclosure_col,
            is_selection_disclosure,
            group_range,
        }
        .into_any_element()
    } else {
        card
    }
}

struct FlowBoundsElement {
    child: AnyElement,
    painted_lines: Option<Rc<RefCell<PaintedLineGeometryCache>>>,
    source_line: SourceLine,
    cell_idx: Option<usize>,
    is_active_caret: bool,
    disclosure_col: usize,
    is_selection_disclosure: bool,
    group_range: (usize, usize),
}

impl Element for FlowBoundsElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
        if let Some(cache) = &self.painted_lines {
            cache.borrow_mut().record_flow_segment(
                self.source_line,
                self.cell_idx,
                self.is_active_caret,
                self.disclosure_col,
                self.is_selection_disclosure,
                PaintedFlowSegment::Image {
                    bounds,
                    group_range: self.group_range,
                },
            );
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
