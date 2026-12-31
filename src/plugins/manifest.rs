//! Parsing and validation for `plugin.toml` manifests.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::ui_schema::{FormFieldDef, validate_form_fields};
use crate::export::MermaidPreprocessMode;

pub const PLUGIN_API_VERSION: u32 = 1;
pub const PLUGIN_MANIFEST_FILE: &str = "plugin.toml";
pub const MAX_STATUS_ITEM_TEXT_CHARS: usize = 32;

/// Execution model used by a plugin's `.wasm` entrypoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntimeKind {
    /// Standalone WASI Preview 1 CLI tool invoked via `_start()`.
    WasiCommand,
    /// Bidirectional JSON ABI (`inviscid_alloc` / `inviscid_dealloc` / `inviscid_invoke`).
    ProtocolV1,
}

/// Controls what payload is piped to a `wasi_command` exporter via stdin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasiStdinMode {
    #[default]
    None,
    Document,
    Selection,
}

/// Controls where a `wasi_command` exporter writes its produced output bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasiOutputMode {
    #[default]
    File,
    Stdout,
}

/// Execution scope declared by a plugin command contribution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandScope {
    Document,
    Selection,
    #[default]
    Any,
}

/// Capabilities explicitly granted to a plugin sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginPermissions {
    /// Grants read-only access to the active document's parent directory (or bundle dir).
    pub doc_dir_read: bool,
    /// Grants read-only access to the plugin's own directory (for templates/reference docs).
    pub plugin_dir_read: bool,
    /// Exact hosts or `*.suffix` wildcard hosts reachable via the host `http.request` proxy.
    pub http_hosts: Vec<String>,
}

/// Optional memory and execution timeout overrides declared in `plugin.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginLimits {
    pub memory_mb: Option<u32>,
    pub timeout_secs: Option<u32>,
}

/// Export format contribution exposed in the File menu.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExporterContribution {
    pub id: String,
    pub label: String,
    pub extensions: Vec<String>,
    #[serde(default)]
    pub filter_name: Option<String>,
    #[serde(default)]
    pub preprocess_mermaid: MermaidPreprocessMode,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub stdin: WasiStdinMode,
    #[serde(default)]
    pub output_mode: WasiOutputMode,
}

/// Document/selection transformation command exposed in the Edit menu and Command Palette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandContribution {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub scope: CommandScope,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub form: Vec<FormFieldDef>,
}

/// Alignment slot for a plugin status bar item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusItemAlignment {
    Left,
    #[default]
    Right,
}

/// Declarative sidebar panel contribution rendered via `protocol_v1` `kind: "render_panel"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPanelContribution {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
}

/// Live status bar item contribution updatable via `host_call("ui.set_status_item")`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusItemContribution {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub initial_text: String,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub alignment: StatusItemAlignment,
    #[serde(default)]
    pub command_id: Option<String>,
}

/// Output format produced by a fenced code block renderer plugin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockOutputFormat {
    #[default]
    Svg,
    Png,
}

/// Document importer contribution exposed in the File menu (`Import {format}...`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImporterContribution {
    pub id: String,
    pub label: String,
    pub extensions: Vec<String>,
    #[serde(default)]
    pub filter_name: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub output_mode: WasiOutputMode,
}

/// Custom fenced code block renderer contribution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRendererContribution {
    pub id: String,
    pub label: String,
    pub languages: Vec<String>,
    #[serde(default)]
    pub output_format: BlockOutputFormat,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub stdin: WasiStdinMode,
    #[serde(default)]
    pub output_mode: WasiOutputMode,
}

/// Extension points contributed by a plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginContributions {
    pub exporters: Vec<ExporterContribution>,
    pub importers: Vec<ImporterContribution>,
    pub commands: Vec<CommandContribution>,
    pub block_renderers: Vec<BlockRendererContribution>,
    pub ui_panels: Vec<UiPanelContribution>,
    pub status_items: Vec<StatusItemContribution>,
}

/// Deserialized `plugin.toml` manifest schema (API v1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub api_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub runtime: PluginRuntimeKind,
    pub entrypoint: String,
    #[serde(default)]
    pub permissions: PluginPermissions,
    #[serde(default)]
    pub limits: PluginLimits,
    #[serde(default)]
    pub contributions: PluginContributions,
}

/// Validated plugin manifest paired with its resolved on-disk directory and WASM entrypoint.
#[derive(Clone, Debug)]
pub struct LoadedPluginSpec {
    pub manifest: PluginManifest,
    pub plugin_dir: PathBuf,
    pub entrypoint_path: PathBuf,
}

pub(crate) fn is_valid_identifier(id: &str) -> bool {
    if id.is_empty() || id.len() > 64 {
        return false;
    }
    let mut bytes = id.bytes();
    let first = bytes.next().unwrap();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn normalize_extension(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(trimmed)
}

fn normalize_block_language(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 32
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'.'))
    {
        return None;
    }
    Some(trimmed)
}

fn normalize_http_host_pattern(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains("://")
        || trimmed.contains('/')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
    {
        return None;
    }

    if trimmed == "::1" || trimmed == "[::1]" {
        return Some("::1".to_string());
    }

    if trimmed.contains(':') {
        return None;
    }

    let (is_wildcard, body) = if let Some(suffix) = trimmed.strip_prefix("*.") {
        (true, suffix)
    } else if trimmed.contains('*') {
        return None;
    } else {
        (false, trimmed.as_str())
    };

    if body.is_empty() || body.starts_with('.') || body.ends_with('.') {
        return None;
    }
    let labels: Vec<&str> = body.split('.').collect();
    if is_wildcard && labels.len() < 2 {
        return None;
    }
    for label in &labels {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return None;
        }
    }
    Some(trimmed)
}

fn resolve_contained_entrypoint(plugin_dir: &Path, entrypoint: &str) -> Result<PathBuf> {
    let trimmed = entrypoint.trim();
    if trimmed.is_empty() {
        bail!("Plugin entrypoint must not be empty");
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        bail!("Plugin entrypoint '{trimmed}' must be a relative path");
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Plugin entrypoint '{trimmed}' must not escape the plugin directory");
            }
        }
    }

    let canonical_dir = std::fs::canonicalize(plugin_dir).with_context(|| {
        format!(
            "Failed to canonicalize plugin directory '{}'",
            plugin_dir.display()
        )
    })?;
    let candidate = plugin_dir.join(rel);
    let canonical_entry = std::fs::canonicalize(&candidate).with_context(|| {
        format!(
            "Plugin entrypoint '{}' not found in '{}'",
            trimmed,
            plugin_dir.display()
        )
    })?;

    if !canonical_entry.starts_with(&canonical_dir) {
        bail!(
            "Plugin entrypoint '{}' resolves outside plugin directory '{}'",
            trimmed,
            plugin_dir.display()
        );
    }
    let meta = std::fs::metadata(&canonical_entry).with_context(|| {
        format!(
            "Failed to stat plugin entrypoint '{}'",
            canonical_entry.display()
        )
    })?;
    if !meta.is_file() {
        bail!("Plugin entrypoint '{trimmed}' is not a regular file");
    }
    Ok(canonical_entry)
}

impl PluginManifest {
    /// Loads and validates `plugin_dir/plugin.toml`.
    pub fn load_from_dir(plugin_dir: &Path) -> Result<LoadedPluginSpec> {
        let manifest_path = plugin_dir.join(PLUGIN_MANIFEST_FILE);
        let raw = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("Failed to read '{}'", manifest_path.display()))?;
        let mut manifest: PluginManifest = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse '{}'", manifest_path.display()))?;

        if manifest.api_version != PLUGIN_API_VERSION {
            bail!(
                "Unsupported plugin api_version {} (expected {})",
                manifest.api_version,
                PLUGIN_API_VERSION
            );
        }
        if !is_valid_identifier(&manifest.id) {
            bail!(
                "Invalid plugin id '{}': must match ^[a-z0-9][a-z0-9_-]{{0,63}}$",
                manifest.id
            );
        }
        if manifest.name.trim().is_empty() {
            bail!("Plugin '{}' name must not be empty", manifest.id);
        }
        if manifest.version.trim().is_empty() {
            bail!("Plugin '{}' version must not be empty", manifest.id);
        }

        let entrypoint_path = resolve_contained_entrypoint(plugin_dir, &manifest.entrypoint)?;

        let mut normalized_hosts = Vec::with_capacity(manifest.permissions.http_hosts.len());
        for host in &manifest.permissions.http_hosts {
            let norm = normalize_http_host_pattern(host).ok_or_else(|| {
                anyhow::anyhow!(
                    "Plugin '{}' has invalid http_hosts entry '{}'",
                    manifest.id,
                    host
                )
            })?;
            if !normalized_hosts.contains(&norm) {
                normalized_hosts.push(norm);
            }
        }
        manifest.permissions.http_hosts = normalized_hosts;

        let mut seen_exporters = HashSet::new();
        for exporter in &mut manifest.contributions.exporters {
            if !is_valid_identifier(&exporter.id) {
                bail!(
                    "Plugin '{}' has invalid exporter id '{}'",
                    manifest.id,
                    exporter.id
                );
            }
            if !seen_exporters.insert(exporter.id.clone()) {
                bail!(
                    "Plugin '{}' declares duplicate exporter id '{}'",
                    manifest.id,
                    exporter.id
                );
            }
            if exporter.label.trim().is_empty() {
                bail!(
                    "Plugin '{}' exporter '{}' must have a non-empty label",
                    manifest.id,
                    exporter.id
                );
            }
            let mut normalized_exts = Vec::with_capacity(exporter.extensions.len());
            for ext in &exporter.extensions {
                let norm = normalize_extension(ext).ok_or_else(|| {
                    anyhow::anyhow!(
                        "Plugin '{}' exporter '{}' has invalid extension '{}'",
                        manifest.id,
                        exporter.id,
                        ext
                    )
                })?;
                if !normalized_exts.contains(&norm) {
                    normalized_exts.push(norm);
                }
            }
            if normalized_exts.is_empty() {
                bail!(
                    "Plugin '{}' exporter '{}' must declare at least one file extension",
                    manifest.id,
                    exporter.id
                );
            }
            exporter.extensions = normalized_exts;
        }

        let mut seen_importers = HashSet::new();
        for importer in &mut manifest.contributions.importers {
            if !is_valid_identifier(&importer.id) {
                bail!(
                    "Plugin '{}' has invalid importer id '{}'",
                    manifest.id,
                    importer.id
                );
            }
            if !seen_importers.insert(importer.id.clone()) {
                bail!(
                    "Plugin '{}' declares duplicate importer id '{}'",
                    manifest.id,
                    importer.id
                );
            }
            if importer.label.trim().is_empty() {
                bail!(
                    "Plugin '{}' importer '{}' must have a non-empty label",
                    manifest.id,
                    importer.id
                );
            }
            let mut normalized_exts = Vec::with_capacity(importer.extensions.len());
            for ext in &importer.extensions {
                let norm = normalize_extension(ext).ok_or_else(|| {
                    anyhow::anyhow!(
                        "Plugin '{}' importer '{}' has invalid extension '{}'",
                        manifest.id,
                        importer.id,
                        ext
                    )
                })?;
                if !normalized_exts.contains(&norm) {
                    normalized_exts.push(norm);
                }
            }
            if normalized_exts.is_empty() {
                bail!(
                    "Plugin '{}' importer '{}' must declare at least one file extension",
                    manifest.id,
                    importer.id
                );
            }
            importer.extensions = normalized_exts;
        }

        let mut seen_commands = HashSet::new();
        for command in &manifest.contributions.commands {
            if !is_valid_identifier(&command.id) {
                bail!(
                    "Plugin '{}' has invalid command id '{}'",
                    manifest.id,
                    command.id
                );
            }
            if !seen_commands.insert(command.id.clone()) {
                bail!(
                    "Plugin '{}' declares duplicate command id '{}'",
                    manifest.id,
                    command.id
                );
            }
            if command.label.trim().is_empty() {
                bail!(
                    "Plugin '{}' command '{}' must have a non-empty label",
                    manifest.id,
                    command.id
                );
            }
            if !command.form.is_empty() {
                validate_form_fields(&command.form).with_context(|| {
                    format!(
                        "Plugin '{}' command '{}' has invalid form definition",
                        manifest.id, command.id
                    )
                })?;
            }
        }

        let mut seen_panels = HashSet::new();
        for panel in &manifest.contributions.ui_panels {
            if !is_valid_identifier(&panel.id) {
                bail!(
                    "Plugin '{}' has invalid ui_panel id '{}'",
                    manifest.id,
                    panel.id
                );
            }
            if !seen_panels.insert(panel.id.clone()) {
                bail!(
                    "Plugin '{}' declares duplicate ui_panel id '{}'",
                    manifest.id,
                    panel.id
                );
            }
            if panel.title.trim().is_empty() {
                bail!(
                    "Plugin '{}' ui_panel '{}' must have a non-empty title",
                    manifest.id,
                    panel.id
                );
            }
        }

        let mut seen_status_items = HashSet::new();
        for item in &manifest.contributions.status_items {
            if !is_valid_identifier(&item.id) {
                bail!(
                    "Plugin '{}' has invalid status_item id '{}'",
                    manifest.id,
                    item.id
                );
            }
            if !seen_status_items.insert(item.id.clone()) {
                bail!(
                    "Plugin '{}' declares duplicate status_item id '{}'",
                    manifest.id,
                    item.id
                );
            }
            if item.label.trim().is_empty() {
                bail!(
                    "Plugin '{}' status_item '{}' must have a non-empty label",
                    manifest.id,
                    item.id
                );
            }
            if item.initial_text.chars().count() > MAX_STATUS_ITEM_TEXT_CHARS {
                bail!(
                    "Plugin '{}' status_item '{}' initial_text exceeds {MAX_STATUS_ITEM_TEXT_CHARS} chars",
                    manifest.id,
                    item.id
                );
            }
        }

        let mut seen_renderers = HashSet::new();
        let mut seen_languages = HashSet::new();
        for renderer in &mut manifest.contributions.block_renderers {
            if !is_valid_identifier(&renderer.id) {
                bail!(
                    "Plugin '{}' has invalid block_renderer id '{}'",
                    manifest.id,
                    renderer.id
                );
            }
            if !seen_renderers.insert(renderer.id.clone()) {
                bail!(
                    "Plugin '{}' declares duplicate block_renderer id '{}'",
                    manifest.id,
                    renderer.id
                );
            }
            if renderer.label.trim().is_empty() {
                bail!(
                    "Plugin '{}' block_renderer '{}' must have a non-empty label",
                    manifest.id,
                    renderer.id
                );
            }
            let mut normalized_langs = Vec::with_capacity(renderer.languages.len());
            for lang in &renderer.languages {
                let norm = normalize_block_language(lang).ok_or_else(|| {
                    anyhow::anyhow!(
                        "Plugin '{}' block_renderer '{}' has invalid language '{}'",
                        manifest.id,
                        renderer.id,
                        lang
                    )
                })?;
                if norm == "mermaid" {
                    bail!(
                        "Plugin '{}' block_renderer '{}' cannot override built-in language 'mermaid'",
                        manifest.id,
                        renderer.id
                    );
                }
                if !seen_languages.insert(norm.clone()) {
                    bail!(
                        "Plugin '{}' declares duplicate block_renderer language '{}'",
                        manifest.id,
                        norm
                    );
                }
                normalized_langs.push(norm);
            }
            if normalized_langs.is_empty() {
                bail!(
                    "Plugin '{}' block_renderer '{}' must declare at least one language",
                    manifest.id,
                    renderer.id
                );
            }
            renderer.languages = normalized_langs;
        }

        let canonical_plugin_dir = std::fs::canonicalize(plugin_dir)?;
        Ok(LoadedPluginSpec {
            manifest,
            plugin_dir: canonical_plugin_dir,
            entrypoint_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_plugin_files(dir: &Path, manifest: &str, wasm_name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(PLUGIN_MANIFEST_FILE), manifest).unwrap();
        if !wasm_name.is_empty() {
            std::fs::write(dir.join(wasm_name), b"\0asm\x01\x00\x00\x00").unwrap();
        }
    }

    #[test]
    fn loads_valid_pandoc_style_manifest_and_normalizes_extensions() {
        let temp = tempfile::tempdir().unwrap();
        let plugin_dir = temp.path().join("pandoc");
        write_plugin_files(
            &plugin_dir,
            r#"
api_version = 1
id = "pandoc"
name = "Pandoc"
version = "0.1.0"
runtime = "wasi_command"
entrypoint = "pandoc.wasm"

[permissions]
doc_dir_read = true
plugin_dir_read = true

[limits]
memory_mb = 512
timeout_secs = 60

[[contributions.exporters]]
id = "docx"
label = "Word (.docx)"
extensions = [".DOCX", "docx"]
filter_name = "Word Document"
preprocess_mermaid = "png"
args = ["${input}", "--to=docx", "-o", "${output}"]
"#,
            "pandoc.wasm",
        );

        let spec = PluginManifest::load_from_dir(&plugin_dir).unwrap();
        assert_eq!(spec.manifest.id, "pandoc");
        assert_eq!(spec.manifest.runtime, PluginRuntimeKind::WasiCommand);
        assert!(spec.manifest.permissions.doc_dir_read);
        assert_eq!(spec.manifest.limits.memory_mb, Some(512));
        let exp = &spec.manifest.contributions.exporters[0];
        assert_eq!(exp.extensions, vec!["docx"]);
        assert_eq!(exp.preprocess_mermaid, MermaidPreprocessMode::Png);
    }

    #[test]
    fn rejects_unsupported_api_version() {
        let temp = tempfile::tempdir().unwrap();
        write_plugin_files(
            temp.path(),
            r#"
api_version = 99
id = "bad"
name = "Bad"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "p.wasm"
"#,
            "p.wasm",
        );
        let err = PluginManifest::load_from_dir(temp.path()).unwrap_err();
        assert!(err.to_string().contains("api_version"));
    }

    #[test]
    fn rejects_entrypoint_path_traversal() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("evil.wasm");
        std::fs::write(&outer, b"\0asm\x01\x00\x00\x00").unwrap();
        let plugin_dir = temp.path().join("p");
        write_plugin_files(
            &plugin_dir,
            r#"
api_version = 1
id = "escape"
name = "Escape"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "../evil.wasm"
"#,
            "",
        );
        let err = PluginManifest::load_from_dir(&plugin_dir).unwrap_err();
        assert!(err.to_string().contains("escape"));
    }

    #[test]
    fn rejects_duplicate_exporter_ids_and_empty_extensions() {
        let temp = tempfile::tempdir().unwrap();
        let dup_dir = temp.path().join("dup");
        write_plugin_files(
            &dup_dir,
            r#"
api_version = 1
id = "dup"
name = "Dup"
version = "0.1.0"
runtime = "wasi_command"
entrypoint = "p.wasm"

[[contributions.exporters]]
id = "docx"
label = "Word"
extensions = ["docx"]

[[contributions.exporters]]
id = "docx"
label = "Word 2"
extensions = ["docx"]
"#,
            "p.wasm",
        );
        assert!(
            PluginManifest::load_from_dir(&dup_dir)
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );

        let empty_ext_dir = temp.path().join("empty_ext");
        write_plugin_files(
            &empty_ext_dir,
            r#"
api_version = 1
id = "empty"
name = "Empty"
version = "0.1.0"
runtime = "wasi_command"
entrypoint = "p.wasm"

[[contributions.exporters]]
id = "docx"
label = "Word"
extensions = []
"#,
            "p.wasm",
        );
        assert!(
            PluginManifest::load_from_dir(&empty_ext_dir)
                .unwrap_err()
                .to_string()
                .contains("extension")
        );
    }

    #[test]
    fn example_pandoc_manifest_parses_and_matches_contract() {
        let raw = include_str!("../../examples/plugins/pandoc/plugin.toml");
        let manifest: PluginManifest = toml::from_str(raw).unwrap();
        assert_eq!(manifest.api_version, 1);
        assert_eq!(manifest.id, "pandoc");
        assert_eq!(manifest.runtime, PluginRuntimeKind::WasiCommand);
        let ids: Vec<&str> = manifest
            .contributions
            .exporters
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(ids, vec!["docx", "epub", "latex", "odt", "pptx", "rtf"]);
        assert_eq!(
            manifest.contributions.exporters[0].preprocess_mermaid,
            MermaidPreprocessMode::Png
        );
        let import_ids: Vec<&str> = manifest
            .contributions
            .importers
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(
            import_ids,
            vec!["docx", "epub", "html", "odt", "rtf", "latex"]
        );
    }

    #[test]
    fn validates_http_hosts_importers_and_block_renderers() {
        let temp = tempfile::tempdir().unwrap();
        let ok_dir = temp.path().join("ok");
        write_plugin_files(
            &ok_dir,
            r#"
api_version = 1
id = "phase3"
name = "Phase 3"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "p.wasm"

[permissions]
http_hosts = ["API.Example.com", "*.docs.example.com", "localhost", "[::1]"]

[[contributions.importers]]
id = "docx_in"
label = "Word (.docx)"
extensions = [".DOCX"]

[[contributions.block_renderers]]
id = "d2"
label = "D2 Diagram"
languages = ["D2", "d2lang"]
output_format = "svg"
"#,
            "p.wasm",
        );
        let loaded = PluginManifest::load_from_dir(&ok_dir).unwrap();
        assert_eq!(
            loaded.manifest.permissions.http_hosts,
            vec!["api.example.com", "*.docs.example.com", "localhost", "::1"]
        );
        assert_eq!(
            loaded.manifest.contributions.importers[0].extensions,
            vec!["docx"]
        );
        assert_eq!(
            loaded.manifest.contributions.block_renderers[0].languages,
            vec!["d2", "d2lang"]
        );

        for bad_host in [
            "*",
            "*.com",
            "https://example.com",
            "example.com/path",
            "bad host",
            "example.com:8080",
            "foo.*.bar",
        ] {
            let dir = temp.path().join("bad_host");
            let _ = std::fs::remove_dir_all(&dir);
            write_plugin_files(
                &dir,
                &format!(
                    r#"
api_version = 1
id = "bad_host"
name = "Bad"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "p.wasm"

[permissions]
http_hosts = ["{bad_host}"]
"#
                ),
                "p.wasm",
            );
            assert!(
                PluginManifest::load_from_dir(&dir).is_err(),
                "expected host '{bad_host}' to be rejected"
            );
        }

        let mermaid_dir = temp.path().join("mermaid_override");
        write_plugin_files(
            &mermaid_dir,
            r#"
api_version = 1
id = "bad_mermaid"
name = "Bad"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "p.wasm"

[[contributions.block_renderers]]
id = "m"
label = "Override"
languages = ["Mermaid"]
"#,
            "p.wasm",
        );
        assert!(
            PluginManifest::load_from_dir(&mermaid_dir)
                .unwrap_err()
                .to_string()
                .contains("mermaid")
        );
    }
}
