//! Optional export preprocessing for fenced Mermaid diagrams.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result, anyhow};
use resvg::{tiny_skia, usvg};

use crate::buffer::LineSource;
use crate::markdown::{BlockKind, MarkdownScanner, ParsedLine};

use super::assets::strip_svg_xml_prolog;

const MERMAID_ASSETS_DIR_NAME: &str = ".inviscid_mermaid";
const DEFAULT_RASTER_SCALE: f32 = 2.0;
const MAX_RASTER_SIDE_PX: f32 = 4096.0;

/// Controls how fenced `mermaid` blocks are transformed before handing Markdown to an external
/// exporter (such as Pandoc).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MermaidPreprocessMode {
    #[default]
    None,
    Png,
    Svg,
}

fn cached_fontdb() -> &'static Arc<usvg::fontdb::Database> {
    static FONT_DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONT_DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
}

/// Rasterizes an SVG string into an opaque-white-backed PNG byte buffer.
pub(crate) fn rasterize_svg_to_png(svg_str: &str, scale: f32) -> Result<Vec<u8>> {
    let options = usvg::Options {
        fontdb: Arc::clone(cached_fontdb()),
        ..Default::default()
    };
    let tree =
        usvg::Tree::from_str(svg_str, &options).context("Failed to parse SVG for PNG export")?;
    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);

    let mut eff_scale = scale.max(0.25);
    let max_dim = (src_w * eff_scale).max(src_h * eff_scale);
    if max_dim > MAX_RASTER_SIDE_PX {
        eff_scale *= MAX_RASTER_SIDE_PX / max_dim;
    }

    let px_w = (src_w * eff_scale).ceil().max(1.0) as u32;
    let px_h = (src_h * eff_scale).ceil().max(1.0) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h).ok_or_else(|| {
        anyhow!("Failed to allocate {px_w}x{px_h} PNG pixmap for Mermaid diagram")
    })?;
    pixmap.fill(tiny_skia::Color::WHITE);

    let transform = tiny_skia::Transform::from_scale(eff_scale, eff_scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    pixmap
        .encode_png()
        .context("Failed to encode rasterized Mermaid diagram as PNG")
}

fn visible_plain_line_text(parsed: &ParsedLine) -> String {
    let mut out = String::new();
    for span in &parsed.spans {
        if span.is_marker() {
            continue;
        }
        out.push_str(&span.text);
    }
    out
}

fn leading_quote_prefix(parsed: &ParsedLine) -> &str {
    let len = parsed.quote.map_or(0, |q| {
        crate::markdown::quote_prefix_len_for_depth(&parsed.raw_text, q.depth)
    });
    &parsed.raw_text[..len]
}

/// Stages a Markdown document into `work_dir/input.md`, optionally rendering fenced Mermaid
/// diagrams into `work_dir/.inviscid_mermaid/diagram_<n>.{png,svg}` and replacing each block
/// with a standard relative Markdown image reference.
pub(crate) fn stage_markdown_for_export(
    source: &(impl LineSource + ?Sized),
    work_dir: &Path,
    mermaid_mode: MermaidPreprocessMode,
) -> Result<PathBuf> {
    let input_path = work_dir.join("input.md");

    if mermaid_mode == MermaidPreprocessMode::None {
        let mut raw = String::new();
        for (idx, line) in source.source_lines().enumerate() {
            if idx > 0 {
                raw.push('\n');
            }
            raw.push_str(&line);
        }
        std::fs::write(&input_path, raw.as_bytes()).with_context(|| {
            format!(
                "Failed to write staged Markdown to '{}'",
                input_path.display()
            )
        })?;
        return Ok(input_path);
    }

    let parsed_lines = MarkdownScanner::scan_source(source);
    let mut output_lines: Vec<String> = Vec::with_capacity(parsed_lines.len());
    let mut assets_dir: Option<PathBuf> = None;
    let mut diagram_idx: usize = 0;

    let mut idx = 0;
    while idx < parsed_lines.len() {
        let parsed = &parsed_lines[idx];
        match parsed.kind {
            BlockKind::MermaidBlock {
                is_fence_start: true,
            } => {
                let quote_prefix = leading_quote_prefix(parsed).to_string();
                let stripped = crate::markdown::strip_quote_prefix(&parsed.raw_text);
                let fence_lang = crate::markdown::fence_info(stripped)
                    .and_then(|info| info.split_whitespace().next())
                    .map(|l| l.to_ascii_lowercase())
                    .unwrap_or_else(|| "mermaid".to_string());
                let mut original_lines = vec![parsed.raw_text.clone()];
                let mut content_lines = Vec::new();
                idx += 1;

                while idx < parsed_lines.len() {
                    let cur = &parsed_lines[idx];
                    match cur.kind {
                        BlockKind::MermaidBlockContent => {
                            original_lines.push(cur.raw_text.clone());
                            content_lines.push(visible_plain_line_text(cur));
                            idx += 1;
                        }
                        BlockKind::MermaidBlock {
                            is_fence_start: false,
                        } => {
                            original_lines.push(cur.raw_text.clone());
                            idx += 1;
                            break;
                        }
                        _ => break,
                    }
                }

                let rendered = if fence_lang == "mermaid" {
                    crate::mermaid::prepare_mermaid_lines_for_theme(&content_lines, false)
                } else {
                    crate::plugins::block_render::render_block_sync(
                        &fence_lang,
                        &content_lines,
                        false,
                    )
                };
                let replaced = rendered.and_then(|diagram| {
                    let (ext, bytes) = if diagram.is_png() {
                        ("png", diagram.raw_bytes().to_vec())
                    } else {
                        let clean_svg = strip_svg_xml_prolog(diagram.svg_str());
                        if clean_svg.is_empty() {
                            return None;
                        }
                        match mermaid_mode {
                            MermaidPreprocessMode::None => return None,
                            MermaidPreprocessMode::Svg => ("svg", clean_svg.as_bytes().to_vec()),
                            MermaidPreprocessMode::Png => {
                                match rasterize_svg_to_png(clean_svg, DEFAULT_RASTER_SCALE) {
                                    Ok(png) => ("png", png),
                                    Err(err) => {
                                        crate::notifications::warn(
                                            "export",
                                            format!(
                                                "Failed to rasterize diagram {diagram_idx}: {err:#}"
                                            ),
                                        );
                                        return None;
                                    }
                                }
                            }
                        }
                    };

                    let dir =
                        assets_dir.get_or_insert_with(|| work_dir.join(MERMAID_ASSETS_DIR_NAME));
                    if let Err(err) = std::fs::create_dir_all(dir.as_path()) {
                        crate::notifications::warn(
                            "export",
                            format!(
                                "Failed to create Mermaid staging dir '{}': {err}",
                                dir.display()
                            ),
                        );
                        return None;
                    }
                    let filename = format!("diagram_{diagram_idx}.{ext}");
                    let asset_path = dir.join(&filename);
                    if let Err(err) = std::fs::write(&asset_path, bytes) {
                        crate::notifications::warn(
                            "export",
                            format!(
                                "Failed to write staged Mermaid asset '{}': {err}",
                                asset_path.display()
                            ),
                        );
                        return None;
                    }
                    diagram_idx += 1;
                    Some(format!(
                        "{quote_prefix}![]({MERMAID_ASSETS_DIR_NAME}/{filename})"
                    ))
                });

                if let Some(image_line) = replaced {
                    output_lines.push(image_line);
                } else {
                    output_lines.extend(original_lines);
                }
            }
            _ => {
                output_lines.push(parsed.raw_text.clone());
                idx += 1;
            }
        }
    }

    let staged = output_lines.join("\n");
    std::fs::write(&input_path, staged.as_bytes()).with_context(|| {
        format!(
            "Failed to write staged Markdown to '{}'",
            input_path.display()
        )
    })?;
    Ok(input_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_markdown_preprocess_png_rewrites_valid_and_preserves_invalid_mermaid() {
        let temp = tempfile::tempdir().unwrap();
        let lines = vec![
            "# Title".to_string(),
            "".to_string(),
            "Inline math $x^2$ stays untouched.".to_string(),
            "".to_string(),
            "```mermaid".to_string(),
            "flowchart LR".to_string(),
            "    A[Start] --> B[End]".to_string(),
            "```".to_string(),
            "".to_string(),
            "```mermaid".to_string(),
            "not a valid mermaid diagram".to_string(),
            "```".to_string(),
        ];

        let input_path =
            stage_markdown_for_export(&lines, temp.path(), MermaidPreprocessMode::Png).unwrap();
        let staged = std::fs::read_to_string(&input_path).unwrap();

        assert!(staged.contains("# Title"));
        assert!(staged.contains("Inline math $x^2$ stays untouched."));
        assert!(
            staged.contains("![](.inviscid_mermaid/diagram_0.png)"),
            "staged markdown was:\n{staged}"
        );
        assert!(staged.contains("not a valid mermaid diagram"));

        let png_bytes = std::fs::read(temp.path().join(".inviscid_mermaid/diagram_0.png")).unwrap();
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png_bytes.len() > 100);
    }

    #[test]
    fn stage_markdown_preprocess_svg_writes_clean_svg_asset() {
        let temp = tempfile::tempdir().unwrap();
        let lines = vec![
            "```mermaid".to_string(),
            "flowchart TD".to_string(),
            "    A[One] --> B[Two]".to_string(),
            "```".to_string(),
        ];

        let input_path =
            stage_markdown_for_export(&lines, temp.path(), MermaidPreprocessMode::Svg).unwrap();
        let staged = std::fs::read_to_string(&input_path).unwrap();
        assert_eq!(staged.trim(), "![](.inviscid_mermaid/diagram_0.svg)");

        let svg =
            std::fs::read_to_string(temp.path().join(".inviscid_mermaid/diagram_0.svg")).unwrap();
        assert!(svg.starts_with("<svg"));
    }

    #[test]
    fn stage_markdown_none_leaves_mermaid_block_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let lines = vec![
            "```mermaid".to_string(),
            "flowchart LR".to_string(),
            "    A --> B".to_string(),
            "```".to_string(),
        ];
        let input_path =
            stage_markdown_for_export(&lines, temp.path(), MermaidPreprocessMode::None).unwrap();
        let staged = std::fs::read_to_string(&input_path).unwrap();
        assert!(staged.contains("```mermaid"));
        assert!(!temp.path().join(".inviscid_mermaid").exists());
    }
}
