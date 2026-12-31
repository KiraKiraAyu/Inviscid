//! Global cache, asset registry, and bounded async runner for plugin block renderers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, Weak};

use resvg::usvg;

use crate::http::HttpWorkerPool;
use crate::mermaid::MermaidSvg;
use crate::sync::{Mutex, RwLock, VersionReceiver, VersionedNotifier};

use super::manager::PluginManager;
use super::manifest::BlockOutputFormat;

const MAX_BLOCK_SOURCE_BYTES: usize = 64 * 1024;
const MAX_BLOCK_LINES: usize = 1024;
const MAX_BLOCK_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_BLOCK_PNG_BYTES: usize = 8 * 1024 * 1024;
const MAX_BLOCK_SIDE: f32 = 8192.0;
const MAX_CACHED_BLOCKS: usize = 64;
const MAX_CACHED_BLOCK_BYTES: usize = 16 * 1024 * 1024;

type CacheKey = (u64, String, u64, bool);

/// Serializes tests that temporarily override the global [`PluginManager`] used by block rendering.
pub static TEST_GLOBAL_BLOCK_RENDERER_LOCK: parking_lot::RwLock<()> = parking_lot::RwLock::new(());

#[derive(Default)]
struct BlockCache {
    entries: HashMap<CacheKey, Option<MermaidSvg>>,
    lru: VecDeque<CacheKey>,
    total_bytes: usize,
}

impl BlockCache {
    fn get(&mut self, key: &CacheKey) -> Option<Option<MermaidSvg>> {
        let val = self.entries.get(key)?.clone();
        self.lru.retain(|k| k != key);
        self.lru.push_back(key.clone());
        Some(val)
    }

    fn contains(&self, key: &CacheKey) -> bool {
        self.entries.contains_key(key)
    }

    fn insert(&mut self, key: CacheKey, val: Option<MermaidSvg>) {
        self.lru.retain(|k| k != &key);
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(prev.as_ref().map_or(0, |d| d.raw_bytes().len()));
        }
        self.total_bytes = self
            .total_bytes
            .saturating_add(val.as_ref().map_or(0, |d| d.raw_bytes().len()));
        self.entries.insert(key.clone(), val);
        self.lru.push_back(key);

        while self.entries.len() > MAX_CACHED_BLOCKS || self.total_bytes > MAX_CACHED_BLOCK_BYTES {
            if let Some(evicted) = self.lru.pop_front() {
                if let Some(prev) = self.entries.remove(&evicted) {
                    self.total_bytes = self
                        .total_bytes
                        .saturating_sub(prev.as_ref().map_or(0, |d| d.raw_bytes().len()));
                }
            } else {
                break;
            }
        }
    }
}

static GLOBAL_PLUGIN_MANAGER: OnceLock<RwLock<Option<PluginManager>>> = OnceLock::new();
static BLOCK_CACHE: OnceLock<Mutex<BlockCache>> = OnceLock::new();
static BLOCK_ASSETS: OnceLock<RwLock<HashMap<String, Weak<[u8]>>>> = OnceLock::new();
static IN_FLIGHT: OnceLock<Mutex<HashSet<CacheKey>>> = OnceLock::new();
static BLOCK_NOTIFIER: OnceLock<VersionedNotifier> = OnceLock::new();
static WORKER_POOL: OnceLock<HttpWorkerPool> = OnceLock::new();

fn global_manager_slot() -> &'static RwLock<Option<PluginManager>> {
    GLOBAL_PLUGIN_MANAGER.get_or_init(|| RwLock::new(None))
}

fn cache() -> &'static Mutex<BlockCache> {
    BLOCK_CACHE.get_or_init(Default::default)
}

fn assets() -> &'static RwLock<HashMap<String, Weak<[u8]>>> {
    BLOCK_ASSETS.get_or_init(Default::default)
}

fn in_flight() -> &'static Mutex<HashSet<CacheKey>> {
    IN_FLIGHT.get_or_init(Default::default)
}

fn notifier() -> &'static VersionedNotifier {
    BLOCK_NOTIFIER.get_or_init(VersionedNotifier::new)
}

fn worker_pool() -> &'static HttpWorkerPool {
    WORKER_POOL.get_or_init(|| HttpWorkerPool::with_name_prefix(2, "inviscid-plugin-block"))
}

/// Registers (or clears) the active process-wide [`PluginManager`] queried by block rendering.
pub fn set_global_plugin_manager(manager: Option<PluginManager>) {
    *global_manager_slot().write() = manager;
    notify_plugin_reload();
}

/// Invalidates in-flight deduplication and notifies open editors to re-evaluate plugin blocks.
pub(crate) fn notify_plugin_reload() {
    in_flight().lock().clear();
    notifier().notify();
}

pub(crate) fn subscribe_block_render_updates() -> VersionReceiver {
    notifier().subscribe()
}

pub(crate) fn block_render_version() -> usize {
    notifier().version() as usize
}

fn current_manager() -> Option<PluginManager> {
    global_manager_slot().read().clone()
}

fn source_from_lines(lines: &[String]) -> Option<String> {
    if lines.len() > MAX_BLOCK_LINES {
        return None;
    }
    let total_len = lines
        .iter()
        .try_fold(lines.len().saturating_sub(1), |acc, l| {
            acc.checked_add(l.len())
        })
        .filter(|len| *len <= MAX_BLOCK_SOURCE_BYTES)?;
    let mut source = String::with_capacity(total_len);
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            source.push('\n');
        }
        source.push_str(line);
    }
    Some(source)
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn register_block_asset(bytes: &[u8], ext: &str) -> (String, Arc<[u8]>) {
    let base_path = format!("plugin-block/{:016x}.{ext}", hash_bytes(bytes));
    let mut map = assets().write();
    map.retain(|_, w| w.strong_count() > 0);

    for suffix in 0.. {
        let path = if suffix == 0 {
            base_path.clone()
        } else {
            format!(
                "{}-{suffix}.{ext}",
                base_path.trim_end_matches(&format!(".{ext}"))
            )
        };
        if let Some(existing) = map.get(&path).and_then(Weak::upgrade) {
            if existing.as_ref() == bytes {
                return (path, existing);
            }
            continue;
        }
        let arc: Arc<[u8]> = Arc::from(bytes);
        map.insert(path.clone(), Arc::downgrade(&arc));
        return (path, arc);
    }
    unreachable!("plugin block asset suffix space exhausted")
}

pub(crate) fn load_plugin_block_asset(path: &str) -> Option<Vec<u8>> {
    assets().read().get(path)?.upgrade().map(|d| d.to_vec())
}

fn build_rendered_block(bytes: Vec<u8>, format: BlockOutputFormat) -> Option<MermaidSvg> {
    match format {
        BlockOutputFormat::Svg => {
            if bytes.is_empty() || bytes.len() > MAX_BLOCK_SVG_BYTES {
                return None;
            }
            let svg_str = std::str::from_utf8(&bytes).ok()?;
            let clean = crate::export::assets::strip_svg_xml_prolog(svg_str);
            if clean.is_empty() {
                return None;
            }
            let opts = usvg::Options::default();
            let tree = usvg::Tree::from_str(clean, &opts).ok()?;
            let size = tree.size();
            if !size.width().is_finite()
                || !size.height().is_finite()
                || size.width() <= 0.0
                || size.height() <= 0.0
                || size.width() > MAX_BLOCK_SIDE
                || size.height() > MAX_BLOCK_SIDE
            {
                return None;
            }
            let (asset_path, data) = register_block_asset(clean.as_bytes(), "svg");
            Some(MermaidSvg::from_rendered_bytes(
                asset_path,
                size.width().ceil() as u32,
                size.height().ceil() as u32,
                data,
                false,
            ))
        }
        BlockOutputFormat::Png => {
            if bytes.is_empty() || bytes.len() > MAX_BLOCK_PNG_BYTES {
                return None;
            }
            let (w, h) = crate::http::dimensions::extract_image_dimensions(&bytes)?;
            if w == 0 || h == 0 || w as f32 > MAX_BLOCK_SIDE || h as f32 > MAX_BLOCK_SIDE {
                return None;
            }
            let (asset_path, data) = register_block_asset(&bytes, "png");
            Some(MermaidSvg::from_rendered_bytes(
                asset_path, w, h, data, true,
            ))
        }
    }
}

pub(crate) fn has_block_renderer(lang: &str) -> bool {
    let lower = lang.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "mermaid" {
        return false;
    }
    current_manager().is_some_and(|mgr| mgr.has_block_renderer(&lower))
}

pub(crate) fn get_cached_block(lang: &str, lines: &[String], is_dark: bool) -> Option<MermaidSvg> {
    let mgr = current_manager()?;
    let lower = lang.trim().to_ascii_lowercase();
    let source = source_from_lines(lines)?;
    let key = (mgr.generation(), lower, hash_str(&source), is_dark);
    cache().lock().get(&key).flatten()
}

pub(crate) fn is_block_cached(lang: &str, lines: &[String], is_dark: bool) -> bool {
    let Some(mgr) = current_manager() else {
        return true;
    };
    let lower = lang.trim().to_ascii_lowercase();
    let Some(source) = source_from_lines(lines) else {
        return true;
    };
    let key = (mgr.generation(), lower, hash_str(&source), is_dark);
    cache().lock().contains(&key)
}

pub(crate) fn schedule_block_render(lang: &str, lines: &[String], is_dark: bool) {
    let Some(mgr) = current_manager() else {
        return;
    };
    let lower = lang.trim().to_ascii_lowercase();
    if !mgr.has_block_renderer(&lower) {
        return;
    }
    let Some(source) = source_from_lines(lines) else {
        return;
    };
    let generation = mgr.generation();
    let key = (generation, lower.clone(), hash_str(&source), is_dark);
    if cache().lock().contains(&key) {
        return;
    }
    {
        let mut active = in_flight().lock();
        if !active.insert(key.clone()) {
            return;
        }
    }

    worker_pool().spawn(move || {
        let rendered = match mgr.execute_block_renderer(&lower, &source, is_dark, None) {
            Ok((bytes, fmt)) => build_rendered_block(bytes, fmt),
            Err(err) => {
                crate::notifications::warn(
                    "plugins",
                    format!("Block renderer '{lower}' failed: {err:#}"),
                );
                None
            }
        };
        cache().lock().insert(key.clone(), rendered);
        in_flight().lock().remove(&key);
        notifier().notify();
    });
}

pub(crate) fn render_block_sync(lang: &str, lines: &[String], is_dark: bool) -> Option<MermaidSvg> {
    let mgr = current_manager()?;
    let lower = lang.trim().to_ascii_lowercase();
    if !mgr.has_block_renderer(&lower) {
        return None;
    }
    let source = source_from_lines(lines)?;
    let key = (mgr.generation(), lower.clone(), hash_str(&source), is_dark);
    if let Some(hit) = cache().lock().get(&key) {
        return hit;
    }
    let rendered = match mgr.execute_block_renderer(&lower, &source, is_dark, None) {
        Ok((bytes, fmt)) => build_rendered_block(bytes, fmt),
        Err(err) => {
            crate::notifications::warn(
                "plugins",
                format!("Block renderer '{lower}' failed: {err:#}"),
            );
            None
        }
    };
    cache().lock().insert(key, rendered.clone());
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PluginsConfig;
    use crate::export::{
        ExportOptions, MermaidPreprocessMode, render_markdown_to_html, stage_markdown_for_export,
    };
    use crate::markdown::{BlockKind, MarkdownScanner};
    use crate::plugins::manifest::PLUGIN_MANIFEST_FILE;
    use crate::wasm::PluginRuntime;
    use gpui::AssetSource;

    fn make_proto_block_wasm(json_resp: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"
            (module
                (memory (export "memory") 1)
                (global $bump (mut i32) (i32.const 1024))
                (data (i32.const 0) "{escaped}")
                (func (export "inviscid_alloc") (param $len i32) (result i32)
                    (local $ptr i32)
                    (local.set $ptr (global.get $bump))
                    (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
                    (local.get $ptr)
                )
                (func (export "inviscid_dealloc") (param i32 i32))
                (func (export "inviscid_invoke") (param i32 i32) (result i64)
                    (i64.or (i64.shl (i64.const 0) (i64.const 32)) (i64.const {len}))
                )
            )
            "#,
            escaped = json_resp.replace('\\', "\\\\").replace('"', "\\\""),
            len = json_resp.len(),
        ))
        .unwrap()
    }

    #[test]
    fn custom_svg_and_png_blocks_integrate_with_scanner_html_and_preprocess() {
        let _guard = TEST_GLOBAL_BLOCK_RENDERER_LOCK.write();
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");

        // SVG block renderer plugin
        let svg_dir = plugins_root.join("d2_svg");
        std::fs::create_dir_all(&svg_dir).unwrap();
        let svg_resp = r##"{"ok":true,"data":{"svg":"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"60\"><rect width=\"120\" height=\"60\" fill=\"#2288ff\"/></svg>"}}"##;
        std::fs::write(svg_dir.join("d2.wasm"), make_proto_block_wasm(svg_resp)).unwrap();
        std::fs::write(
            svg_dir.join(PLUGIN_MANIFEST_FILE),
            r#"
api_version = 1
id = "d2_svg"
name = "D2 SVG"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "d2.wasm"

[[contributions.block_renderers]]
id = "d2"
label = "D2"
languages = ["d2"]
output_format = "svg"
"#,
        )
        .unwrap();

        // PNG block renderer plugin (1x1 valid PNG)
        let png_bytes = crate::export::preprocess::rasterize_svg_to_png(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="12"><rect width="16" height="12" fill="red"/></svg>"#,
            1.0,
        )
        .unwrap();
        let png_b64 = crate::export::assets::encode_base64(&png_bytes);
        let png_dir = plugins_root.join("chart_png");
        std::fs::create_dir_all(&png_dir).unwrap();
        let png_resp = format!(r#"{{"ok":true,"data":{{"png_base64":"{png_b64}"}}}}"#);
        std::fs::write(png_dir.join("chart.wasm"), make_proto_block_wasm(&png_resp)).unwrap();
        std::fs::write(
            png_dir.join(PLUGIN_MANIFEST_FILE),
            r#"
api_version = 1
id = "chart_png"
name = "Chart PNG"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "chart.wasm"

[[contributions.block_renderers]]
id = "chart"
label = "Chart"
languages = ["chart"]
output_format = "png"
"#,
        )
        .unwrap();

        let runtime = Arc::new(PluginRuntime::new_with_cache_dir(None).unwrap());
        let mgr = PluginManager::from_dirs_for_runtime(
            vec![plugins_root],
            PluginsConfig::default(),
            runtime,
        );
        set_global_plugin_manager(Some(mgr));

        let lines = vec![
            "```d2".to_string(),
            "a -> b".to_string(),
            "```".to_string(),
            "".to_string(),
            "```chart".to_string(),
            "bar 1 2 3".to_string(),
            "```".to_string(),
        ];

        // Scanner integration
        let scanned = MarkdownScanner::scan_source(&lines);
        assert!(matches!(
            scanned[0].kind,
            BlockKind::MermaidBlock {
                is_fence_start: true
            }
        ));
        let d2_diagram = scanned[0]
            .spans
            .iter()
            .find_map(|s| s.mermaid.as_ref())
            .expect("d2 diagram preview missing");
        assert!(!d2_diagram.rendered.is_png());
        assert_eq!(d2_diagram.rendered.width, 120);
        assert!(
            crate::assets::Assets
                .load(&d2_diagram.rendered.asset_path)
                .unwrap()
                .is_some()
        );

        let chart_diagram = scanned[4]
            .spans
            .iter()
            .find_map(|s| s.mermaid.as_ref())
            .expect("chart png preview missing");
        assert!(chart_diagram.rendered.is_png());
        assert_eq!(chart_diagram.rendered.width, 16);

        // HTML export integration
        let html = render_markdown_to_html(
            &lines,
            &ExportOptions {
                title: "Blocks",
                doc_path: None,
                theme: &crate::theme::DEFAULT_THEME,
            },
        );
        assert!(html.contains("<svg"));
        assert!(html.contains("data:image/png;base64,"));

        // Export preprocessing staging
        let staged_path =
            stage_markdown_for_export(&lines, temp.path(), MermaidPreprocessMode::Svg).unwrap();
        let staged = std::fs::read_to_string(staged_path).unwrap();
        assert!(staged.contains("![](.inviscid_mermaid/diagram_0.svg)"));
        assert!(staged.contains("![](.inviscid_mermaid/diagram_1.png)"));

        set_global_plugin_manager(None);
    }
}
