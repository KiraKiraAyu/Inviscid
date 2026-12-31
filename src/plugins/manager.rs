//! Plugin discovery, registry, and sandboxed command/exporter execution.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};

use crate::buffer::{LineSource, SourceSnapshot};
use crate::config::{AppConfig, PluginsConfig};
use crate::export::stage_markdown_for_export;
use crate::notifications::MessageLevel;
use crate::sync::{RwLock, VersionReceiver, VersionedNotifier};
use crate::wasm::{
    PluginRuntime, ProtocolHostHandler, SandboxLimits, WasiCommandSpec, WasiMount, WasiMountAccess,
};

use super::manifest::{
    BlockOutputFormat, BlockRendererContribution, CommandContribution, CommandScope,
    ExporterContribution, ImporterContribution, LoadedPluginSpec, MAX_STATUS_ITEM_TEXT_CHARS,
    PLUGIN_API_VERSION, PLUGIN_MANIFEST_FILE, PluginManifest, PluginRuntimeKind,
    StatusItemAlignment, UiPanelContribution, WasiOutputMode, WasiStdinMode,
};
use super::ui_schema::{
    FormFieldDef, FormSpec, UiNode, truncate_status_text, validate_form_spec, validate_ui_node,
};

const MAX_HOST_ASSET_BYTES: u64 = 32 * 1024 * 1024; // 32 MiB

/// Export format descriptor exposed to menus and dialogs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginExporterEntry {
    pub full_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub exporter_id: String,
    pub label: String,
    pub extensions: Vec<String>,
    pub filter_name: Option<String>,
}

/// Command descriptor exposed to menus, Command Palette, and action dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCommandEntry {
    pub full_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub command_id: String,
    pub label: String,
    pub scope: CommandScope,
    pub form: Vec<FormFieldDef>,
}

/// Declarative sidebar panel descriptor exposed to the sidebar switcher and Command Palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPanelEntry {
    pub full_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub panel_id: String,
    pub title: String,
}

/// Request sent to a `protocol_v1` plugin sidebar panel renderer.
#[derive(Clone, Debug)]
pub struct PluginPanelRequest {
    pub document_text: String,
    pub selected_text: Option<String>,
    pub title: String,
    pub doc_path: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub is_dark_theme: bool,
    pub action_id: Option<String>,
    pub action_payload: Option<serde_json::Value>,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Validated declarative UI tree and optional side-effects returned by a sidebar panel.
#[derive(Clone, Debug)]
pub struct PluginPanelResponse {
    pub root: UiNode,
    pub message: Option<String>,
    pub replace_document: Option<String>,
    pub replace_selection: Option<String>,
    pub jump_line: Option<usize>,
}

/// Live status bar item state owned by [`PluginManager`] and updated via `ui.set_status_item`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginStatusItemState {
    pub full_id: String,
    pub plugin_id: String,
    pub item_id: String,
    pub label: String,
    pub text: String,
    pub tooltip: Option<String>,
    pub alignment: StatusItemAlignment,
    pub command_id: Option<String>,
}

/// Snapshot and metadata passed to a plugin exporter on a background thread.
#[derive(Clone)]
pub struct PluginExportRequest {
    pub snapshot: SourceSnapshot,
    pub title: String,
    pub doc_path: Option<PathBuf>,
    pub collocated_mode: bool,
    pub workspace_root: Option<PathBuf>,
    pub target_path: PathBuf,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Document/selection snapshot passed to a plugin command on a background thread.
#[derive(Clone, Debug)]
pub struct PluginCommandRequest {
    pub document_text: String,
    pub selected_text: Option<String>,
    pub title: String,
    pub doc_path: Option<PathBuf>,
    pub collocated_mode: bool,
    pub workspace_root: Option<PathBuf>,
    pub form_values: Option<serde_json::Value>,
    pub prompt_state: Option<serde_json::Value>,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Structured mutation/feedback returned by a plugin command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginCommandResult {
    pub replace_document: Option<String>,
    pub replace_selection: Option<String>,
    pub message: Option<String>,
    pub prompt: Option<FormSpec>,
    pub prompt_state: Option<serde_json::Value>,
}

/// Document importer descriptor exposed to the File menu and open dialogs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginImporterEntry {
    pub full_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub importer_id: String,
    pub label: String,
    pub extensions: Vec<String>,
    pub filter_name: Option<String>,
}

/// Request passed to a plugin importer on a background thread.
#[derive(Clone, Debug)]
pub struct PluginImportRequest {
    pub source_path: PathBuf,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Markdown result returned by a plugin importer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginImportResult {
    pub title: String,
    pub markdown: String,
    pub message: Option<String>,
}

/// Metadata summary for every discovered plugin (enabled or disabled) shown in Settings UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub runtime: PluginRuntimeKind,
    pub enabled: bool,
    pub plugin_dir: PathBuf,
    pub is_in_default_dir: bool,
    pub permissions: super::manifest::PluginPermissions,
    pub exporter_labels: Vec<String>,
    pub importer_labels: Vec<String>,
    pub command_labels: Vec<String>,
    pub block_renderer_languages: Vec<String>,
    pub ui_panel_labels: Vec<String>,
    pub status_item_labels: Vec<String>,
}

/// Diagnostic entry for a candidate plugin folder whose manifest failed validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLoadError {
    pub dir: PathBuf,
    pub error: String,
}

#[derive(Clone)]
struct RegisteredExporter {
    entry: PluginExporterEntry,
    plugin: LoadedPluginSpec,
    contribution: ExporterContribution,
}

#[derive(Clone)]
struct RegisteredImporter {
    entry: PluginImporterEntry,
    plugin: LoadedPluginSpec,
    contribution: ImporterContribution,
}

#[derive(Clone)]
struct RegisteredCommand {
    entry: PluginCommandEntry,
    plugin: LoadedPluginSpec,
    contribution: CommandContribution,
}

#[derive(Clone)]
struct RegisteredBlockRenderer {
    plugin: LoadedPluginSpec,
    contribution: BlockRendererContribution,
}

#[derive(Clone)]
struct RegisteredPanel {
    entry: PluginPanelEntry,
    plugin: LoadedPluginSpec,
    contribution: UiPanelContribution,
}

struct RegistrySnapshot {
    enabled_plugin_count: usize,
    installed: Vec<InstalledPluginSummary>,
    load_errors: Vec<PluginLoadError>,
    exporters: Vec<RegisteredExporter>,
    importers: Vec<RegisteredImporter>,
    commands: Vec<RegisteredCommand>,
    block_renderers: Vec<RegisteredBlockRenderer>,
    block_renderer_by_lang: HashMap<String, usize>,
    panels: Vec<RegisteredPanel>,
    status_items: Vec<PluginStatusItemState>,
    settings: HashMap<String, HashMap<String, toml::Value>>,
}

struct PluginManagerInner {
    runtime: Arc<PluginRuntime>,
    state: RwLock<RegistrySnapshot>,
    generation: AtomicU64,
    notifier: VersionedNotifier,
}

/// Process-wide handle managing discovered WASM plugins and executing them lazily.
#[derive(Clone)]
pub struct PluginManager {
    inner: Arc<PluginManagerInner>,
}

impl gpui::Global for PluginManager {}

impl PluginManager {
    pub fn from_config(config: &AppConfig) -> Self {
        let runtime = match PluginRuntime::new_default() {
            Ok(rt) => Arc::new(rt),
            Err(err) => {
                crate::notifications::warn(
                    "plugins",
                    format!("Failed to initialize plugin runtime: {err:#}"),
                );
                // Fall back to cache-less runtime so plugin errors stay isolated.
                Arc::new(
                    PluginRuntime::new_with_cache_dir(None)
                        .expect("cache-less PluginRuntime must initialize"),
                )
            }
        };
        Self::from_dirs_for_runtime(collect_plugin_dirs(config), config.plugins.clone(), runtime)
    }

    pub fn from_dirs_for_config(dirs: Vec<PathBuf>, plugins_cfg: PluginsConfig) -> Self {
        let runtime = PluginRuntime::new_with_cache_dir(None)
            .expect("cache-less PluginRuntime must initialize");
        Self::from_dirs_for_runtime(dirs, plugins_cfg, Arc::new(runtime))
    }

    pub fn from_dirs_for_runtime(
        dirs: Vec<PathBuf>,
        plugins_cfg: PluginsConfig,
        runtime: Arc<PluginRuntime>,
    ) -> Self {
        let snapshot = scan_plugins(&dirs, &plugins_cfg);
        Self {
            inner: Arc::new(PluginManagerInner {
                runtime,
                state: RwLock::new(snapshot),
                generation: AtomicU64::new(1),
                notifier: VersionedNotifier::new(),
            }),
        }
    }

    /// Re-scans plugin directories, drops cached compiled modules, and bumps [`Self::generation`].
    pub fn reload(&self, config: &AppConfig) -> usize {
        self.reload_from_dirs(collect_plugin_dirs(config), &config.plugins)
    }

    pub fn reload_from_dirs(&self, dirs: Vec<PathBuf>, plugins_cfg: &PluginsConfig) -> usize {
        self.inner.runtime.clear_module_cache();
        let snapshot = scan_plugins(&dirs, plugins_cfg);
        let count = snapshot.enabled_plugin_count;
        *self.inner.state.write() = snapshot;
        self.inner.generation.fetch_add(1, Ordering::Release);
        self.inner.notifier.notify();
        super::block_render::notify_plugin_reload();
        count
    }

    pub fn subscribe(&self) -> VersionReceiver {
        self.inner.notifier.subscribe()
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    pub fn enabled_plugin_count(&self) -> usize {
        self.inner.state.read().enabled_plugin_count
    }

    pub fn installed_plugins(&self) -> Vec<InstalledPluginSummary> {
        self.inner.state.read().installed.clone()
    }

    pub fn load_errors(&self) -> Vec<PluginLoadError> {
        self.inner.state.read().load_errors.clone()
    }

    pub fn exporters(&self) -> Vec<PluginExporterEntry> {
        self.inner
            .state
            .read()
            .exporters
            .iter()
            .map(|r| r.entry.clone())
            .collect()
    }

    pub fn exporter_by_id(&self, full_id: &str) -> Option<PluginExporterEntry> {
        self.inner
            .state
            .read()
            .exporters
            .iter()
            .find(|r| r.entry.full_id == full_id)
            .map(|r| r.entry.clone())
    }

    pub fn importers(&self) -> Vec<PluginImporterEntry> {
        self.inner
            .state
            .read()
            .importers
            .iter()
            .map(|r| r.entry.clone())
            .collect()
    }

    pub fn importer_by_id(&self, full_id: &str) -> Option<PluginImporterEntry> {
        self.inner
            .state
            .read()
            .importers
            .iter()
            .find(|r| r.entry.full_id == full_id)
            .map(|r| r.entry.clone())
    }

    pub fn has_block_renderer(&self, lang: &str) -> bool {
        let lower = lang.trim().to_ascii_lowercase();
        self.inner
            .state
            .read()
            .block_renderer_by_lang
            .contains_key(&lower)
    }

    pub fn block_renderer_languages(&self) -> Vec<String> {
        let mut langs: Vec<String> = self
            .inner
            .state
            .read()
            .block_renderer_by_lang
            .keys()
            .cloned()
            .collect();
        langs.sort();
        langs
    }

    pub fn commands(&self) -> Vec<PluginCommandEntry> {
        self.inner
            .state
            .read()
            .commands
            .iter()
            .map(|r| r.entry.clone())
            .collect()
    }

    pub fn command_by_id(&self, full_id: &str) -> Option<PluginCommandEntry> {
        self.inner
            .state
            .read()
            .commands
            .iter()
            .find(|r| r.entry.full_id == full_id)
            .map(|r| r.entry.clone())
    }

    pub fn ui_panels(&self) -> Vec<PluginPanelEntry> {
        self.inner
            .state
            .read()
            .panels
            .iter()
            .map(|p| p.entry.clone())
            .collect()
    }

    pub fn ui_panel_by_id(&self, full_id: &str) -> Option<PluginPanelEntry> {
        self.inner
            .state
            .read()
            .panels
            .iter()
            .find(|p| p.entry.full_id == full_id)
            .map(|p| p.entry.clone())
    }

    pub fn status_items(&self) -> Vec<PluginStatusItemState> {
        self.inner.state.read().status_items.clone()
    }

    /// Invokes a `protocol_v1` sidebar panel renderer and validates its declarative [`UiNode`] tree.
    pub fn render_panel(
        &self,
        full_id: &str,
        req: &PluginPanelRequest,
    ) -> Result<PluginPanelResponse> {
        let (registered, plugin_settings) = {
            let guard = self.inner.state.read();
            let reg = guard
                .panels
                .iter()
                .find(|p| p.entry.full_id == full_id)
                .cloned()
                .ok_or_else(|| anyhow!("Unknown plugin UI panel '{full_id}'"))?;
            let settings = guard
                .settings
                .get(&reg.plugin.manifest.id)
                .cloned()
                .unwrap_or_default();
            (reg, settings)
        };

        if registered.plugin.manifest.runtime != PluginRuntimeKind::ProtocolV1 {
            bail!(
                "UI panel '{}' requires a protocol_v1 plugin",
                registered.entry.title
            );
        }

        let doc_dir = resolve_doc_dir(
            req.doc_path.as_deref(),
            false,
            req.workspace_root.as_deref(),
        );
        let limits = SandboxLimits::from_manifest(
            registered.plugin.manifest.limits.memory_mb,
            registered.plugin.manifest.limits.timeout_secs,
        );
        let request = serde_json::json!({
            "api_version": PLUGIN_API_VERSION,
            "kind": "render_panel",
            "id": registered.contribution.id,
            "payload": {
                "document": req.document_text,
                "selection": req.selected_text,
                "title": req.title,
                "theme": if req.is_dark_theme { "dark" } else { "light" },
                "action_id": req.action_id,
                "action_payload": req.action_payload,
            },
            "settings": toml_map_to_json(&plugin_settings),
        });

        let handler = Box::new(DefaultProtocolHostHandler::new(
            registered.plugin.manifest.id.clone(),
            registered.plugin.manifest.permissions.doc_dir_read,
            registered.plugin.manifest.permissions.http_hosts.clone(),
            doc_dir,
            None,
            Some(Arc::clone(&self.inner)),
        ));

        let result = self.inner.runtime.invoke_protocol_v1(
            &registered.plugin.entrypoint_path,
            &request,
            &limits,
            req.cancel.clone(),
            handler,
        )?;
        let data = unwrap_protocol_response(&registered.plugin.manifest.id, result.response)?;
        let ui_value = data.get("ui").cloned().ok_or_else(|| {
            anyhow!(
                "Plugin '{}' render_panel response missing 'ui' field",
                registered.plugin.manifest.id
            )
        })?;
        let root: UiNode = serde_json::from_value(ui_value).with_context(|| {
            format!(
                "Plugin '{}' returned invalid UI node schema",
                registered.plugin.manifest.id
            )
        })?;
        validate_ui_node(&root)?;

        Ok(PluginPanelResponse {
            root,
            message: data
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            replace_document: data
                .get("replace_document")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            replace_selection: data
                .get("replace_selection")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            jump_line: data
                .get("jump_line")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize),
        })
    }

    /// Executes a registered plugin exporter, writing the final output atomically to `req.target_path`.
    /// Returns an optional informational message emitted by the plugin.
    pub fn execute_exporter(
        &self,
        full_id: &str,
        req: &PluginExportRequest,
    ) -> Result<Option<String>> {
        let (registered, plugin_settings) = {
            let guard = self.inner.state.read();
            let reg = guard
                .exporters
                .iter()
                .find(|r| r.entry.full_id == full_id)
                .cloned()
                .ok_or_else(|| anyhow!("Unknown plugin exporter '{full_id}'"))?;
            let settings = guard
                .settings
                .get(&reg.plugin.manifest.id)
                .cloned()
                .unwrap_or_default();
            (reg, settings)
        };

        let temp_work =
            tempfile::tempdir().context("Failed to create temporary work dir for plugin export")?;
        let work_dir = temp_work.path();
        let staged_input_path = stage_markdown_for_export(
            &req.snapshot,
            work_dir,
            registered.contribution.preprocess_mermaid,
        )?;

        let primary_ext = registered
            .entry
            .extensions
            .first()
            .map(String::as_str)
            .unwrap_or("out");
        let output_filename = format!("output.{primary_ext}");
        let host_output_path = work_dir.join(&output_filename);
        let doc_dir = resolve_doc_dir(
            req.doc_path.as_deref(),
            req.collocated_mode,
            req.workspace_root.as_deref(),
        );
        let limits = SandboxLimits::from_manifest(
            registered.plugin.manifest.limits.memory_mb,
            registered.plugin.manifest.limits.timeout_secs,
        );

        match registered.plugin.manifest.runtime {
            PluginRuntimeKind::WasiCommand => {
                let mut mounts = vec![WasiMount {
                    host_path: work_dir.to_path_buf(),
                    guest_path: "/work".to_string(),
                    access: WasiMountAccess::ReadWrite,
                }];

                let doc_mounted = if registered.plugin.manifest.permissions.doc_dir_read
                    && let Some(dir) = doc_dir.as_ref().filter(|d| d.is_dir())
                {
                    mounts.push(WasiMount {
                        host_path: dir.clone(),
                        guest_path: "/doc".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    });
                    true
                } else {
                    false
                };

                let plugin_mounted = if registered.plugin.manifest.permissions.plugin_dir_read {
                    mounts.push(WasiMount {
                        host_path: registered.plugin.plugin_dir.clone(),
                        guest_path: "/plugin".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    });
                    true
                } else {
                    false
                };

                let vars = build_template_vars(
                    "/work/input.md",
                    &format!("/work/{output_filename}"),
                    "/work",
                    if doc_mounted { "/doc" } else { "/work" },
                    if plugin_mounted { "/plugin" } else { "/work" },
                    &req.title,
                    &registered.contribution.id,
                    &plugin_settings,
                );

                let argv0 = registered
                    .plugin
                    .entrypoint_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("plugin.wasm")
                    .to_string();
                let mut args = Vec::with_capacity(1 + registered.contribution.args.len());
                args.push(argv0);
                for arg in &registered.contribution.args {
                    args.push(expand_template(arg, &vars));
                }

                let stdin = match registered.contribution.stdin {
                    WasiStdinMode::None => Vec::new(),
                    WasiStdinMode::Document | WasiStdinMode::Selection => {
                        std::fs::read(&staged_input_path).with_context(|| {
                            format!(
                                "Failed to read staged input '{}'",
                                staged_input_path.display()
                            )
                        })?
                    }
                };

                let out = self.inner.runtime.run_wasi_command(&WasiCommandSpec {
                    wasm_path: registered.plugin.entrypoint_path.clone(),
                    args,
                    stdin,
                    mounts,
                    env: Vec::new(),
                    limits,
                    cancel: req.cancel.clone(),
                })?;

                if out.exit_code != 0 {
                    let stderr_text = String::from_utf8_lossy(&out.stderr);
                    let suffix = if stderr_text.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", stderr_text.trim())
                    };
                    bail!(
                        "Plugin '{}' exited with code {}{}",
                        registered.plugin.manifest.id,
                        out.exit_code,
                        suffix
                    );
                }

                let bytes = match registered.contribution.output_mode {
                    WasiOutputMode::File => {
                        if !host_output_path.is_file() {
                            let stderr_text = String::from_utf8_lossy(&out.stderr);
                            bail!(
                                "Plugin '{}' did not create expected output file '{}'{}",
                                registered.plugin.manifest.id,
                                output_filename,
                                if stderr_text.trim().is_empty() {
                                    String::new()
                                } else {
                                    format!(" (stderr: {})", stderr_text.trim())
                                }
                            );
                        }
                        std::fs::read(&host_output_path).with_context(|| {
                            format!(
                                "Failed to read plugin output '{}'",
                                host_output_path.display()
                            )
                        })?
                    }
                    WasiOutputMode::Stdout => out.stdout,
                };

                if bytes.is_empty() {
                    bail!(
                        "Plugin '{}' produced empty output for '{}'",
                        registered.plugin.manifest.id,
                        registered.entry.label
                    );
                }

                crate::fs::atomic_write(&req.target_path, &bytes).with_context(|| {
                    format!(
                        "Failed to write exported file to '{}'",
                        req.target_path.display()
                    )
                })?;
                Ok(None)
            }
            PluginRuntimeKind::ProtocolV1 => {
                let markdown = std::fs::read_to_string(&staged_input_path).with_context(|| {
                    format!(
                        "Failed to read staged input '{}'",
                        staged_input_path.display()
                    )
                })?;
                let mermaid_assets_dir = work_dir.join(".inviscid_mermaid");
                let request = serde_json::json!({
                    "api_version": PLUGIN_API_VERSION,
                    "kind": "export",
                    "id": registered.contribution.id,
                    "payload": {
                        "markdown": markdown,
                        "title": req.title,
                        "target_extension": primary_ext,
                        "has_mermaid_assets": mermaid_assets_dir.is_dir(),
                    },
                    "settings": toml_map_to_json(&plugin_settings),
                });

                let handler = Box::new(DefaultProtocolHostHandler::new(
                    registered.plugin.manifest.id.clone(),
                    registered.plugin.manifest.permissions.doc_dir_read,
                    registered.plugin.manifest.permissions.http_hosts.clone(),
                    doc_dir,
                    Some(work_dir.to_path_buf()),
                    Some(Arc::clone(&self.inner)),
                ));

                let result = self.inner.runtime.invoke_protocol_v1(
                    &registered.plugin.entrypoint_path,
                    &request,
                    &limits,
                    req.cancel.clone(),
                    handler,
                )?;
                let data =
                    unwrap_protocol_response(&registered.plugin.manifest.id, result.response)?;

                let bytes = if let Some(b64) = data.get("output_base64").and_then(|v| v.as_str()) {
                    decode_base64(b64).context("Invalid base64 in plugin output_base64")?
                } else if let Some(text) = data.get("output_text").and_then(|v| v.as_str()) {
                    text.as_bytes().to_vec()
                } else {
                    bail!(
                        "Plugin '{}' export response must include 'output_base64' or 'output_text'",
                        registered.plugin.manifest.id
                    );
                };

                if bytes.is_empty() {
                    bail!(
                        "Plugin '{}' produced empty output for '{}'",
                        registered.plugin.manifest.id,
                        registered.entry.label
                    );
                }

                crate::fs::atomic_write(&req.target_path, &bytes).with_context(|| {
                    format!(
                        "Failed to write exported file to '{}'",
                        req.target_path.display()
                    )
                })?;

                Ok(data
                    .get("message")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string))
            }
        }
    }

    /// Executes a registered plugin importer, converting `req.source_path` into UTF-8 Markdown.
    pub fn execute_importer(
        &self,
        full_id: &str,
        req: &PluginImportRequest,
    ) -> Result<PluginImportResult> {
        if !req.source_path.is_file() {
            bail!(
                "Import source file '{}' does not exist or is not a file",
                req.source_path.display()
            );
        }

        let (registered, plugin_settings) = {
            let guard = self.inner.state.read();
            let reg = guard
                .importers
                .iter()
                .find(|r| r.entry.full_id == full_id)
                .cloned()
                .ok_or_else(|| anyhow!("Unknown plugin importer '{full_id}'"))?;
            let settings = guard
                .settings
                .get(&reg.plugin.manifest.id)
                .cloned()
                .unwrap_or_default();
            (reg, settings)
        };

        let title = req
            .source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Imported")
            .to_string();
        let ext = req
            .source_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .or_else(|| registered.entry.extensions.first().cloned())
            .unwrap_or_else(|| "bin".to_string());
        let filename = req
            .source_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("source")
            .to_string();

        let limits = SandboxLimits::from_manifest(
            registered.plugin.manifest.limits.memory_mb,
            registered.plugin.manifest.limits.timeout_secs,
        );

        match registered.plugin.manifest.runtime {
            PluginRuntimeKind::WasiCommand => {
                let temp_work = tempfile::tempdir()
                    .context("Failed to create temporary work dir for plugin import")?;
                let work_dir = temp_work.path();
                let staged_name = format!("source.{ext}");
                let staged_source = work_dir.join(&staged_name);
                std::fs::copy(&req.source_path, &staged_source).with_context(|| {
                    format!(
                        "Failed to stage import file '{}'",
                        req.source_path.display()
                    )
                })?;
                let host_output_path = work_dir.join("output.md");

                let mut mounts = vec![WasiMount {
                    host_path: work_dir.to_path_buf(),
                    guest_path: "/work".to_string(),
                    access: WasiMountAccess::ReadWrite,
                }];
                let plugin_mounted = if registered.plugin.manifest.permissions.plugin_dir_read {
                    mounts.push(WasiMount {
                        host_path: registered.plugin.plugin_dir.clone(),
                        guest_path: "/plugin".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    });
                    true
                } else {
                    false
                };

                let vars = build_template_vars(
                    &format!("/work/{staged_name}"),
                    "/work/output.md",
                    "/work",
                    "/work",
                    if plugin_mounted { "/plugin" } else { "/work" },
                    &title,
                    &registered.contribution.id,
                    &plugin_settings,
                );
                let argv0 = registered
                    .plugin
                    .entrypoint_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("plugin.wasm")
                    .to_string();
                let mut args = Vec::with_capacity(1 + registered.contribution.args.len());
                args.push(argv0);
                for arg in &registered.contribution.args {
                    args.push(expand_template(arg, &vars));
                }

                let out = self.inner.runtime.run_wasi_command(&WasiCommandSpec {
                    wasm_path: registered.plugin.entrypoint_path.clone(),
                    args,
                    stdin: Vec::new(),
                    mounts,
                    env: Vec::new(),
                    limits,
                    cancel: req.cancel.clone(),
                })?;

                if out.exit_code != 0 {
                    let stderr_text = String::from_utf8_lossy(&out.stderr);
                    let suffix = if stderr_text.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", stderr_text.trim())
                    };
                    bail!(
                        "Plugin '{}' exited with code {}{}",
                        registered.plugin.manifest.id,
                        out.exit_code,
                        suffix
                    );
                }

                let bytes = match registered.contribution.output_mode {
                    WasiOutputMode::File => {
                        if !host_output_path.is_file() {
                            let stderr_text = String::from_utf8_lossy(&out.stderr);
                            bail!(
                                "Plugin '{}' did not create expected output file 'output.md'{}",
                                registered.plugin.manifest.id,
                                if stderr_text.trim().is_empty() {
                                    String::new()
                                } else {
                                    format!(" (stderr: {})", stderr_text.trim())
                                }
                            );
                        }
                        std::fs::read(&host_output_path).with_context(|| {
                            format!(
                                "Failed to read imported Markdown '{}'",
                                host_output_path.display()
                            )
                        })?
                    }
                    WasiOutputMode::Stdout => out.stdout,
                };
                let markdown = String::from_utf8(bytes).with_context(|| {
                    format!(
                        "Plugin '{}' produced non-UTF-8 Markdown for '{}'",
                        registered.plugin.manifest.id, registered.entry.label
                    )
                })?;
                Ok(PluginImportResult {
                    title,
                    markdown,
                    message: None,
                })
            }
            PluginRuntimeKind::ProtocolV1 => {
                let meta = std::fs::metadata(&req.source_path)?;
                if meta.len() > MAX_HOST_ASSET_BYTES {
                    bail!(
                        "Import file '{}' ({} bytes) exceeds maximum ({MAX_HOST_ASSET_BYTES} bytes)",
                        req.source_path.display(),
                        meta.len()
                    );
                }
                let raw_bytes = std::fs::read(&req.source_path)?;
                let request = serde_json::json!({
                    "api_version": PLUGIN_API_VERSION,
                    "kind": "import",
                    "id": registered.contribution.id,
                    "payload": {
                        "filename": filename,
                        "extension": ext,
                        "content_base64": crate::export::assets::encode_base64(&raw_bytes),
                    },
                    "settings": toml_map_to_json(&plugin_settings),
                });

                let handler = Box::new(DefaultProtocolHostHandler::new(
                    registered.plugin.manifest.id.clone(),
                    registered.plugin.manifest.permissions.doc_dir_read,
                    registered.plugin.manifest.permissions.http_hosts.clone(),
                    req.source_path.parent().map(Path::to_path_buf),
                    None,
                    Some(Arc::clone(&self.inner)),
                ));

                let result = self.inner.runtime.invoke_protocol_v1(
                    &registered.plugin.entrypoint_path,
                    &request,
                    &limits,
                    req.cancel.clone(),
                    handler,
                )?;
                let data =
                    unwrap_protocol_response(&registered.plugin.manifest.id, result.response)?;
                let markdown = data
                    .get("markdown")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        anyhow!(
                            "Plugin '{}' import response missing string field 'markdown'",
                            registered.plugin.manifest.id
                        )
                    })?
                    .to_string();
                let resp_title = data
                    .get("title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or(title);
                let message = data
                    .get("message")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                Ok(PluginImportResult {
                    title: resp_title,
                    markdown,
                    message,
                })
            }
        }
    }

    /// Executes the registered block renderer for `lang`, returning raw SVG or PNG bytes.
    pub fn execute_block_renderer(
        &self,
        lang: &str,
        source: &str,
        is_dark: bool,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(Vec<u8>, BlockOutputFormat)> {
        let lower = lang.trim().to_ascii_lowercase();
        let (registered, plugin_settings) = {
            let guard = self.inner.state.read();
            let idx = *guard
                .block_renderer_by_lang
                .get(&lower)
                .ok_or_else(|| anyhow!("No plugin block renderer registered for '{lower}'"))?;
            let reg = guard.block_renderers[idx].clone();
            let settings = guard
                .settings
                .get(&reg.plugin.manifest.id)
                .cloned()
                .unwrap_or_default();
            (reg, settings)
        };

        let output_format = registered.contribution.output_format;
        let out_ext = match output_format {
            BlockOutputFormat::Svg => "svg",
            BlockOutputFormat::Png => "png",
        };
        let theme_name = if is_dark { "dark" } else { "light" };
        let limits = SandboxLimits::from_manifest(
            registered.plugin.manifest.limits.memory_mb,
            registered.plugin.manifest.limits.timeout_secs,
        );

        match registered.plugin.manifest.runtime {
            PluginRuntimeKind::WasiCommand => {
                let temp_work = tempfile::tempdir()
                    .context("Failed to create temporary work dir for block render")?;
                let work_dir = temp_work.path();
                std::fs::write(work_dir.join("input.txt"), source.as_bytes())?;
                let output_filename = format!("output.{out_ext}");
                let host_output_path = work_dir.join(&output_filename);

                let mut mounts = vec![WasiMount {
                    host_path: work_dir.to_path_buf(),
                    guest_path: "/work".to_string(),
                    access: WasiMountAccess::ReadWrite,
                }];
                let plugin_mounted = if registered.plugin.manifest.permissions.plugin_dir_read {
                    mounts.push(WasiMount {
                        host_path: registered.plugin.plugin_dir.clone(),
                        guest_path: "/plugin".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    });
                    true
                } else {
                    false
                };

                let mut vars = build_template_vars(
                    "/work/input.txt",
                    &format!("/work/{output_filename}"),
                    "/work",
                    "/work",
                    if plugin_mounted { "/plugin" } else { "/work" },
                    &lower,
                    &registered.contribution.id,
                    &plugin_settings,
                );
                vars.insert("theme".to_string(), theme_name.to_string());
                vars.insert("language".to_string(), lower.clone());

                let argv0 = registered
                    .plugin
                    .entrypoint_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("plugin.wasm")
                    .to_string();
                let mut args = Vec::with_capacity(1 + registered.contribution.args.len());
                args.push(argv0);
                for arg in &registered.contribution.args {
                    args.push(expand_template(arg, &vars));
                }

                let stdin = match registered.contribution.stdin {
                    WasiStdinMode::None => Vec::new(),
                    WasiStdinMode::Document | WasiStdinMode::Selection => {
                        source.as_bytes().to_vec()
                    }
                };

                let out = self.inner.runtime.run_wasi_command(&WasiCommandSpec {
                    wasm_path: registered.plugin.entrypoint_path.clone(),
                    args,
                    stdin,
                    mounts,
                    env: Vec::new(),
                    limits,
                    cancel,
                })?;
                if out.exit_code != 0 {
                    let stderr_text = String::from_utf8_lossy(&out.stderr);
                    bail!(
                        "Block renderer '{}' exited with code {}{}",
                        registered.plugin.manifest.id,
                        out.exit_code,
                        if stderr_text.trim().is_empty() {
                            String::new()
                        } else {
                            format!(": {}", stderr_text.trim())
                        }
                    );
                }

                let bytes = match registered.contribution.output_mode {
                    WasiOutputMode::File => {
                        std::fs::read(&host_output_path).with_context(|| {
                            format!(
                                "Block renderer '{}' did not produce '{}'",
                                registered.plugin.manifest.id, output_filename
                            )
                        })?
                    }
                    WasiOutputMode::Stdout => out.stdout,
                };
                Ok((bytes, output_format))
            }
            PluginRuntimeKind::ProtocolV1 => {
                let request = serde_json::json!({
                    "api_version": PLUGIN_API_VERSION,
                    "kind": "render_block",
                    "id": registered.contribution.id,
                    "payload": {
                        "language": lower,
                        "source": source,
                        "theme": theme_name,
                    },
                    "settings": toml_map_to_json(&plugin_settings),
                });

                let handler = Box::new(DefaultProtocolHostHandler::new(
                    registered.plugin.manifest.id.clone(),
                    registered.plugin.manifest.permissions.doc_dir_read,
                    registered.plugin.manifest.permissions.http_hosts.clone(),
                    None,
                    None,
                    Some(Arc::clone(&self.inner)),
                ));

                let result = self.inner.runtime.invoke_protocol_v1(
                    &registered.plugin.entrypoint_path,
                    &request,
                    &limits,
                    cancel,
                    handler,
                )?;
                let data =
                    unwrap_protocol_response(&registered.plugin.manifest.id, result.response)?;

                let bytes = match output_format {
                    BlockOutputFormat::Svg => data
                        .get("svg")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            anyhow!(
                                "Block renderer '{}' response missing string field 'svg'",
                                registered.plugin.manifest.id
                            )
                        })?
                        .as_bytes()
                        .to_vec(),
                    BlockOutputFormat::Png => {
                        let b64 = data
                            .get("png_base64")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| {
                                anyhow!(
                                    "Block renderer '{}' response missing string field 'png_base64'",
                                    registered.plugin.manifest.id
                                )
                            })?;
                        decode_base64(b64).context("Invalid base64 in block renderer png_base64")?
                    }
                };
                Ok((bytes, output_format))
            }
        }
    }

    /// Executes a registered plugin command against the captured document/selection snapshot.
    pub fn execute_command(
        &self,
        full_id: &str,
        req: &PluginCommandRequest,
    ) -> Result<PluginCommandResult> {
        let (registered, plugin_settings) = {
            let guard = self.inner.state.read();
            let reg = guard
                .commands
                .iter()
                .find(|r| r.entry.full_id == full_id)
                .cloned()
                .ok_or_else(|| anyhow!("Unknown plugin command '{full_id}'"))?;
            let settings = guard
                .settings
                .get(&reg.plugin.manifest.id)
                .cloned()
                .unwrap_or_default();
            (reg, settings)
        };

        if registered.contribution.scope == CommandScope::Selection
            && req.selected_text.as_deref().is_none_or(str::is_empty)
        {
            bail!(
                "Command '{}' requires a non-empty text selection",
                registered.entry.label
            );
        }

        let doc_dir = resolve_doc_dir(
            req.doc_path.as_deref(),
            req.collocated_mode,
            req.workspace_root.as_deref(),
        );
        let limits = SandboxLimits::from_manifest(
            registered.plugin.manifest.limits.memory_mb,
            registered.plugin.manifest.limits.timeout_secs,
        );

        match registered.plugin.manifest.runtime {
            PluginRuntimeKind::ProtocolV1 => {
                let request = serde_json::json!({
                    "api_version": PLUGIN_API_VERSION,
                    "kind": "command",
                    "id": registered.contribution.id,
                    "payload": {
                        "document": req.document_text,
                        "selection": req.selected_text,
                        "title": req.title,
                        "form_values": req.form_values,
                        "prompt_state": req.prompt_state,
                    },
                    "settings": toml_map_to_json(&plugin_settings),
                });

                let handler = Box::new(DefaultProtocolHostHandler::new(
                    registered.plugin.manifest.id.clone(),
                    registered.plugin.manifest.permissions.doc_dir_read,
                    registered.plugin.manifest.permissions.http_hosts.clone(),
                    doc_dir,
                    None,
                    Some(Arc::clone(&self.inner)),
                ));

                let result = self.inner.runtime.invoke_protocol_v1(
                    &registered.plugin.entrypoint_path,
                    &request,
                    &limits,
                    req.cancel.clone(),
                    handler,
                )?;
                let data =
                    unwrap_protocol_response(&registered.plugin.manifest.id, result.response)?;

                let prompt = if let Some(prompt_val) = data.get("prompt").filter(|v| !v.is_null()) {
                    let spec: FormSpec =
                        serde_json::from_value(prompt_val.clone()).with_context(|| {
                            format!(
                                "Plugin '{}' returned invalid prompt form schema",
                                registered.plugin.manifest.id
                            )
                        })?;
                    validate_form_spec(&spec)?;
                    Some(spec)
                } else {
                    None
                };

                Ok(PluginCommandResult {
                    replace_document: data
                        .get("replace_document")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    replace_selection: data
                        .get("replace_selection")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    message: data
                        .get("message")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    prompt,
                    prompt_state: data.get("prompt_state").cloned(),
                })
            }
            PluginRuntimeKind::WasiCommand => {
                let is_selection = registered.contribution.scope == CommandScope::Selection;
                let stdin_text = if is_selection {
                    req.selected_text.as_deref().unwrap_or("")
                } else {
                    req.document_text.as_str()
                };

                let mut mounts = Vec::new();
                let doc_mounted = if registered.plugin.manifest.permissions.doc_dir_read
                    && let Some(dir) = doc_dir.as_ref().filter(|d| d.is_dir())
                {
                    mounts.push(WasiMount {
                        host_path: dir.clone(),
                        guest_path: "/doc".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    });
                    true
                } else {
                    false
                };
                let plugin_mounted = if registered.plugin.manifest.permissions.plugin_dir_read {
                    mounts.push(WasiMount {
                        host_path: registered.plugin.plugin_dir.clone(),
                        guest_path: "/plugin".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    });
                    true
                } else {
                    false
                };

                let mut vars = build_template_vars(
                    "",
                    "",
                    "",
                    if doc_mounted { "/doc" } else { "" },
                    if plugin_mounted { "/plugin" } else { "" },
                    &req.title,
                    &registered.contribution.id,
                    &plugin_settings,
                );
                if let Some(obj) = req.form_values.as_ref().and_then(|v| v.as_object()) {
                    for (k, v) in obj {
                        let formatted = match v {
                            serde_json::Value::String(s) => Some(s.clone()),
                            serde_json::Value::Number(n) => Some(n.to_string()),
                            serde_json::Value::Bool(b) => Some(b.to_string()),
                            _ => None,
                        };
                        if let Some(val) = formatted {
                            vars.insert(format!("form.{k}"), val);
                        }
                    }
                }
                let argv0 = registered
                    .plugin
                    .entrypoint_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("plugin.wasm")
                    .to_string();
                let mut args = Vec::with_capacity(1 + registered.contribution.args.len());
                args.push(argv0);
                for arg in &registered.contribution.args {
                    args.push(expand_template(arg, &vars));
                }

                let out = self.inner.runtime.run_wasi_command(&WasiCommandSpec {
                    wasm_path: registered.plugin.entrypoint_path.clone(),
                    args,
                    stdin: stdin_text.as_bytes().to_vec(),
                    mounts,
                    env: Vec::new(),
                    limits,
                    cancel: req.cancel.clone(),
                })?;

                if out.exit_code != 0 {
                    let stderr_text = String::from_utf8_lossy(&out.stderr);
                    bail!(
                        "Plugin command '{}' exited with code {}{}",
                        registered.entry.label,
                        out.exit_code,
                        if stderr_text.trim().is_empty() {
                            String::new()
                        } else {
                            format!(": {}", stderr_text.trim())
                        }
                    );
                }

                let replacement = String::from_utf8(out.stdout).with_context(|| {
                    format!(
                        "Plugin command '{}' produced non-UTF-8 stdout",
                        registered.entry.label
                    )
                })?;

                if is_selection {
                    Ok(PluginCommandResult {
                        replace_selection: Some(replacement),
                        ..Default::default()
                    })
                } else {
                    Ok(PluginCommandResult {
                        replace_document: Some(replacement),
                        ..Default::default()
                    })
                }
            }
        }
    }
}

/// Converts a `SourceSnapshot` into a single UTF-8 String separated by `\n`.
pub fn snapshot_to_string(snapshot: &SourceSnapshot) -> String {
    let mut out = String::new();
    for (idx, line) in snapshot.source_lines().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out
}

fn collect_plugin_dirs(config: &AppConfig) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(default_dir) = AppConfig::plugins_dir() {
        dirs.push(default_dir);
    }
    for extra in &config.plugins.extra_dirs {
        if !dirs.contains(extra) {
            dirs.push(extra.clone());
        }
    }
    dirs
}

fn scan_plugins(dirs: &[PathBuf], plugins_cfg: &PluginsConfig) -> RegistrySnapshot {
    let default_dir_canonical =
        AppConfig::plugins_dir().and_then(|d| std::fs::canonicalize(d).ok());
    let disabled: HashSet<&str> = plugins_cfg.disabled.iter().map(String::as_str).collect();
    let mut seen_plugin_ids: HashSet<String> = HashSet::new();
    let mut installed = Vec::new();
    let mut load_errors = Vec::new();
    let mut exporters = Vec::new();
    let mut importers = Vec::new();
    let mut commands = Vec::new();
    let mut block_renderers = Vec::new();
    let mut block_renderer_by_lang: HashMap<String, usize> = HashMap::new();
    let mut panels = Vec::new();
    let mut status_items = Vec::new();
    let mut enabled_plugin_count = 0usize;

    for (dir_idx, root) in dirs.iter().enumerate() {
        if !root.is_dir() {
            continue;
        }
        let is_default_root = dir_idx == 0
            && default_dir_canonical
                .as_ref()
                .is_some_and(|canon| std::fs::canonicalize(root).ok().as_ref() == Some(canon));
        let entries = match std::fs::read_dir(root) {
            Ok(iter) => iter,
            Err(err) => {
                crate::notifications::warn(
                    "plugins",
                    format!(
                        "Failed to read plugins directory '{}': {err}",
                        root.display()
                    ),
                );
                continue;
            }
        };

        let mut candidate_dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join(PLUGIN_MANIFEST_FILE).is_file())
            .collect();
        candidate_dirs.sort();

        for plugin_dir in candidate_dirs {
            let loaded = match PluginManifest::load_from_dir(&plugin_dir) {
                Ok(spec) => spec,
                Err(err) => {
                    let err_msg = format!("{err:#}");
                    crate::notifications::warn(
                        "plugins",
                        format!(
                            "Skipping invalid plugin in '{}': {err_msg}",
                            plugin_dir.display()
                        ),
                    );
                    load_errors.push(PluginLoadError {
                        dir: plugin_dir,
                        error: err_msg,
                    });
                    continue;
                }
            };

            let id = loaded.manifest.id.clone();
            if !seen_plugin_ids.insert(id.clone()) {
                crate::notifications::warn(
                    "plugins",
                    format!(
                        "Duplicate plugin id '{}' in '{}'; keeping earlier definition",
                        id,
                        plugin_dir.display()
                    ),
                );
                continue;
            }

            let is_enabled = plugins_cfg.enabled && !disabled.contains(id.as_str());
            let exporter_labels: Vec<String> = loaded
                .manifest
                .contributions
                .exporters
                .iter()
                .map(|e| e.label.clone())
                .collect();
            let importer_labels: Vec<String> = loaded
                .manifest
                .contributions
                .importers
                .iter()
                .map(|i| i.label.clone())
                .collect();
            let command_labels: Vec<String> = loaded
                .manifest
                .contributions
                .commands
                .iter()
                .map(|c| c.label.clone())
                .collect();
            let block_renderer_languages: Vec<String> = loaded
                .manifest
                .contributions
                .block_renderers
                .iter()
                .flat_map(|b| b.languages.iter().cloned())
                .collect();
            let ui_panel_labels: Vec<String> = loaded
                .manifest
                .contributions
                .ui_panels
                .iter()
                .map(|p| p.title.clone())
                .collect();
            let status_item_labels: Vec<String> = loaded
                .manifest
                .contributions
                .status_items
                .iter()
                .map(|s| s.label.clone())
                .collect();

            installed.push(InstalledPluginSummary {
                id: id.clone(),
                name: loaded.manifest.name.clone(),
                version: loaded.manifest.version.clone(),
                description: loaded.manifest.description.clone(),
                runtime: loaded.manifest.runtime,
                enabled: is_enabled,
                plugin_dir: loaded.plugin_dir.clone(),
                is_in_default_dir: is_default_root,
                permissions: loaded.manifest.permissions.clone(),
                exporter_labels,
                importer_labels,
                command_labels,
                block_renderer_languages,
                ui_panel_labels,
                status_item_labels,
            });

            if !is_enabled {
                continue;
            }

            enabled_plugin_count += 1;
            let plugin_name = loaded.manifest.name.clone();

            for contrib in &loaded.manifest.contributions.exporters {
                let full_id = format!("plugin:{}:{}", id, contrib.id);
                exporters.push(RegisteredExporter {
                    entry: PluginExporterEntry {
                        full_id,
                        plugin_id: id.clone(),
                        plugin_name: plugin_name.clone(),
                        exporter_id: contrib.id.clone(),
                        label: contrib.label.clone(),
                        extensions: contrib.extensions.clone(),
                        filter_name: contrib.filter_name.clone(),
                    },
                    plugin: loaded.clone(),
                    contribution: contrib.clone(),
                });
            }

            for contrib in &loaded.manifest.contributions.importers {
                let full_id = format!("plugin:{}:{}", id, contrib.id);
                importers.push(RegisteredImporter {
                    entry: PluginImporterEntry {
                        full_id,
                        plugin_id: id.clone(),
                        plugin_name: plugin_name.clone(),
                        importer_id: contrib.id.clone(),
                        label: contrib.label.clone(),
                        extensions: contrib.extensions.clone(),
                        filter_name: contrib.filter_name.clone(),
                    },
                    plugin: loaded.clone(),
                    contribution: contrib.clone(),
                });
            }

            for contrib in &loaded.manifest.contributions.commands {
                let full_id = format!("plugin:{}:{}", id, contrib.id);
                commands.push(RegisteredCommand {
                    entry: PluginCommandEntry {
                        full_id,
                        plugin_id: id.clone(),
                        plugin_name: plugin_name.clone(),
                        command_id: contrib.id.clone(),
                        label: contrib.label.clone(),
                        scope: contrib.scope,
                        form: contrib.form.clone(),
                    },
                    plugin: loaded.clone(),
                    contribution: contrib.clone(),
                });
            }

            for contrib in &loaded.manifest.contributions.ui_panels {
                let full_id = format!("plugin:{}:{}", id, contrib.id);
                panels.push(RegisteredPanel {
                    entry: PluginPanelEntry {
                        full_id,
                        plugin_id: id.clone(),
                        plugin_name: plugin_name.clone(),
                        panel_id: contrib.id.clone(),
                        title: contrib.title.clone(),
                    },
                    plugin: loaded.clone(),
                    contribution: contrib.clone(),
                });
            }

            for contrib in &loaded.manifest.contributions.status_items {
                let full_id = format!("plugin:{}:{}", id, contrib.id);
                status_items.push(PluginStatusItemState {
                    full_id,
                    plugin_id: id.clone(),
                    item_id: contrib.id.clone(),
                    label: contrib.label.clone(),
                    text: truncate_status_text(&contrib.initial_text, MAX_STATUS_ITEM_TEXT_CHARS),
                    tooltip: contrib.tooltip.clone(),
                    alignment: contrib.alignment,
                    command_id: contrib.command_id.clone(),
                });
            }

            for contrib in &loaded.manifest.contributions.block_renderers {
                let idx = block_renderers.len();
                let mut registered_any = false;
                for lang in &contrib.languages {
                    if block_renderer_by_lang.contains_key(lang) {
                        crate::notifications::warn(
                            "plugins",
                            format!(
                                "Block renderer language '{lang}' in plugin '{id}' ignored; already registered by another plugin"
                            ),
                        );
                        continue;
                    }
                    block_renderer_by_lang.insert(lang.clone(), idx);
                    registered_any = true;
                }
                if registered_any {
                    block_renderers.push(RegisteredBlockRenderer {
                        plugin: loaded.clone(),
                        contribution: contrib.clone(),
                    });
                }
            }
        }
    }

    RegistrySnapshot {
        enabled_plugin_count,
        installed,
        load_errors,
        exporters,
        importers,
        commands,
        block_renderers,
        block_renderer_by_lang,
        panels,
        status_items,
        settings: plugins_cfg.settings.clone(),
    }
}

/// Resolves the directory exposed as `/doc` to plugins.
///
/// In collocated mode, `index.md` lives inside its bundle folder alongside its assets, so
/// `doc_path.parent()` is always the directory containing the document's relative resources.
fn resolve_doc_dir(
    doc_path: Option<&Path>,
    _collocated_mode: bool,
    workspace_root: Option<&Path>,
) -> Option<PathBuf> {
    doc_path
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| workspace_root.map(Path::to_path_buf))
}

#[allow(clippy::too_many_arguments)]
fn build_template_vars(
    input: &str,
    output: &str,
    work_dir: &str,
    doc_dir: &str,
    plugin_dir: &str,
    title: &str,
    format: &str,
    settings: &HashMap<String, toml::Value>,
) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    vars.insert("input".to_string(), input.to_string());
    vars.insert("output".to_string(), output.to_string());
    vars.insert("work_dir".to_string(), work_dir.to_string());
    vars.insert("doc_dir".to_string(), doc_dir.to_string());
    vars.insert("plugin_dir".to_string(), plugin_dir.to_string());
    vars.insert("title".to_string(), title.to_string());
    vars.insert("format".to_string(), format.to_string());
    for (k, v) in settings {
        if let Some(formatted) = format_toml_scalar(v) {
            vars.insert(format!("setting.{k}"), formatted);
        }
    }
    vars
}

fn format_toml_scalar(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

fn toml_map_to_json(map: &HashMap<String, toml::Value>) -> serde_json::Value {
    serde_json::to_value(map).unwrap_or_else(|_| serde_json::Value::Object(Default::default()))
}

/// Expands `${key}` placeholders in a single left-to-right pass so substituted values
/// containing `${...}` are never re-expanded.
pub(crate) fn expand_template(template: &str, vars: &HashMap<String, String>) -> String {
    if !template.contains("${") {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("${") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find('}') {
            let key = &after_open[..close];
            if let Some(val) = vars.get(key) {
                out.push_str(val);
            } else {
                out.push_str("${");
                out.push_str(key);
                out.push('}');
            }
            rest = &after_open[close + 1..];
        } else {
            out.push_str("${");
            out.push_str(after_open);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn unwrap_protocol_response(
    plugin_id: &str,
    value: serde_json::Value,
) -> Result<serde_json::Value> {
    let ok = value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    if ok {
        Ok(value
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    } else {
        let err = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unspecified plugin error");
        bail!("Plugin '{plugin_id}' returned error: {err}")
    }
}

struct DefaultProtocolHostHandler {
    plugin_id: String,
    doc_dir_read: bool,
    http_hosts: Vec<String>,
    doc_dir: Option<PathBuf>,
    work_dir: Option<PathBuf>,
    manager: Option<Arc<PluginManagerInner>>,
}

impl DefaultProtocolHostHandler {
    fn new(
        plugin_id: String,
        doc_dir_read: bool,
        http_hosts: Vec<String>,
        doc_dir: Option<PathBuf>,
        work_dir: Option<PathBuf>,
        manager: Option<Arc<PluginManagerInner>>,
    ) -> Self {
        Self {
            plugin_id,
            doc_dir_read,
            http_hosts,
            doc_dir,
            work_dir,
            manager,
        }
    }

    fn read_asset(&self, rel_path: &str) -> Result<serde_json::Value> {
        let rel = Path::new(rel_path);
        if rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            bail!("read_doc_asset path '{rel_path}' must be a relative path within allowed root");
        }

        // Allow plugins to read staged Mermaid assets generated inside work_dir/.inviscid_mermaid/.
        if let Some(work_dir) = &self.work_dir
            && rel_path.starts_with(".inviscid_mermaid/")
            && let Ok(canonical_root) = std::fs::canonicalize(work_dir)
            && let Ok(canonical_file) = std::fs::canonicalize(work_dir.join(rel))
            && canonical_file.starts_with(&canonical_root)
            && canonical_file.is_file()
        {
            return encode_file_asset(&canonical_file);
        }

        if !self.doc_dir_read {
            bail!(
                "Plugin '{}' does not have 'doc_dir_read' permission",
                self.plugin_id
            );
        }
        let doc_dir = self
            .doc_dir
            .as_ref()
            .ok_or_else(|| anyhow!("No document directory available for read_doc_asset"))?;
        let canonical_root = std::fs::canonicalize(doc_dir)
            .with_context(|| format!("Failed to resolve document dir '{}'", doc_dir.display()))?;
        let canonical_file = std::fs::canonicalize(doc_dir.join(rel))
            .with_context(|| format!("Asset '{rel_path}' not found in document dir"))?;
        if !canonical_file.starts_with(&canonical_root) {
            bail!("read_doc_asset path '{rel_path}' escapes document directory");
        }
        if !canonical_file.is_file() {
            bail!("read_doc_asset target '{rel_path}' is not a regular file");
        }
        encode_file_asset(&canonical_file)
    }
}

fn encode_file_asset(path: &Path) -> Result<serde_json::Value> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_HOST_ASSET_BYTES {
        bail!(
            "Asset '{}' ({} bytes) exceeds maximum ({MAX_HOST_ASSET_BYTES} bytes)",
            path.display(),
            meta.len()
        );
    }
    let bytes = std::fs::read(path)?;
    let mime = crate::export::assets::detect_image_mime(path, &bytes);
    Ok(serde_json::json!({
        "base64": crate::export::assets::encode_base64(&bytes),
        "mime": mime,
        "len": bytes.len(),
    }))
}

impl ProtocolHostHandler for DefaultProtocolHostHandler {
    fn handle_host_call(&mut self, request: serde_json::Value) -> Result<serde_json::Value> {
        let op = request
            .get("op")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("host_call request missing string field 'op'"))?;
        match op {
            "log" => {
                let message = request
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let level = match request.get("level").and_then(|v| v.as_str()) {
                    Some("warn") => MessageLevel::Warn,
                    Some("error") => MessageLevel::Error,
                    _ => MessageLevel::Info,
                };
                crate::notifications::global_store().push(
                    level,
                    "plugins",
                    format!("[{}] {}", self.plugin_id, message),
                );
                Ok(serde_json::json!({}))
            }
            "notify" => {
                let message = request
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let formatted = format!("[{}] {}", self.plugin_id, message);
                let _ = match request.get("level").and_then(|v| v.as_str()) {
                    Some("warn") => crate::notifications::warn("plugins", formatted),
                    Some("error") => crate::notifications::error("plugins", formatted),
                    _ => crate::notifications::info("plugins", formatted),
                };
                Ok(serde_json::json!({}))
            }
            "read_doc_asset" => {
                let path = request
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("read_doc_asset requires string field 'path'"))?;
                self.read_asset(path)
            }
            "http.request" => {
                super::http_proxy::execute_proxied_http_request(&request, &self.http_hosts)
            }
            "ui.set_status_item" => {
                let item_id = request
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("ui.set_status_item requires string field 'id'"))?;
                let text = request
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("ui.set_status_item requires string field 'text'"))?;
                let tooltip = request
                    .get("tooltip")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let Some(mgr) = &self.manager else {
                    bail!("ui.set_status_item unavailable in standalone host handler");
                };
                let mut found = false;
                {
                    let mut state = mgr.state.write();
                    if let Some(item) = state
                        .status_items
                        .iter_mut()
                        .find(|s| s.plugin_id == self.plugin_id && s.item_id == item_id)
                    {
                        item.text = truncate_status_text(text, MAX_STATUS_ITEM_TEXT_CHARS);
                        if let Some(tt) = tooltip {
                            item.tooltip = if tt.is_empty() { None } else { Some(tt) };
                        }
                        found = true;
                    }
                }
                if !found {
                    bail!(
                        "Plugin '{}' does not declare status_item '{item_id}'",
                        self.plugin_id
                    );
                }
                mgr.notifier.notify();
                Ok(serde_json::json!({}))
            }
            other => bail!("Unsupported host_call op '{other}'"),
        }
    }
}

pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut buf = [0u8; 4];
    let mut buf_len = 0usize;
    let mut pad_count = 0usize;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad_count += 1;
                0
            }
            _ => bail!("Invalid base64 byte: 0x{b:02x}"),
        };
        if pad_count > 0 && b != b'=' {
            bail!("Unexpected non-padding byte after '=' in base64");
        }
        buf[buf_len] = val;
        buf_len += 1;
        if buf_len == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad_count < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad_count == 0 {
                out.push((buf[2] << 6) | buf[3]);
            }
            buf_len = 0;
            pad_count = 0;
        }
    }

    if buf_len != 0 {
        bail!("Truncated base64 input");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_template_is_single_pass_and_handles_settings() {
        let mut vars = HashMap::new();
        vars.insert("input".to_string(), "/work/${output}".to_string());
        vars.insert("output".to_string(), "/work/out.docx".to_string());
        vars.insert(
            "setting.ref_doc".to_string(),
            "/plugin/ref.docx".to_string(),
        );

        let expanded = expand_template("${input}:${output}:${setting.ref_doc}:${unknown}", &vars);
        assert_eq!(
            expanded,
            "/work/${output}:/work/out.docx:/plugin/ref.docx:${unknown}"
        );
    }

    #[test]
    fn decode_base64_matches_rfc4648_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(decode_base64(encoded).unwrap(), plain.as_bytes());
        }
        assert!(decode_base64("abc").is_err());
        assert!(decode_base64("ab=c").is_err());
    }

    #[test]
    fn manager_runs_wasi_exporter_and_respects_reload_and_disable() {
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");
        let plugin_dir = plugins_root.join("copy_export");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        // Reads /work/input.md and writes its contents to /work/output.out.
        let wasm = wat::parse_str(
            r#"
            (module
                (import "wasi_snapshot_preview1" "path_open"
                    (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_read"
                    (func $fd_read (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_write"
                    (func $fd_write (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_close"
                    (func $fd_close (param i32) (result i32)))
                (memory (export "memory") 1)
                (data (i32.const 100) "input.md")
                (data (i32.const 120) "output.out")
                (func (export "_start") (local $in_fd i32) (local $out_fd i32) (local $nread i32)
                    (drop (call $path_open (i32.const 3) (i32.const 0) (i32.const 100) (i32.const 8)
                                           (i32.const 0) (i64.const 2) (i64.const 2) (i32.const 0) (i32.const 200)))
                    (local.set $in_fd (i32.load (i32.const 200)))
                    (i32.store (i32.const 0) (i32.const 512))
                    (i32.store (i32.const 4) (i32.const 4096))
                    (drop (call $fd_read (local.get $in_fd) (i32.const 0) (i32.const 1) (i32.const 204)))
                    (local.set $nread (i32.load (i32.const 204)))
                    (drop (call $fd_close (local.get $in_fd)))

                    (drop (call $path_open (i32.const 3) (i32.const 0) (i32.const 120) (i32.const 10)
                                           (i32.const 9) (i64.const 64) (i64.const 64) (i32.const 0) (i32.const 208)))
                    (local.set $out_fd (i32.load (i32.const 208)))
                    (i32.store (i32.const 0) (i32.const 512))
                    (i32.store (i32.const 4) (local.get $nread))
                    (drop (call $fd_write (local.get $out_fd) (i32.const 0) (i32.const 1) (i32.const 212)))
                    (drop (call $fd_close (local.get $out_fd)))
                )
            )
            "#,
        )
        .unwrap();
        std::fs::write(plugin_dir.join("copy.wasm"), wasm).unwrap();
        std::fs::write(
            plugin_dir.join(PLUGIN_MANIFEST_FILE),
            r#"
api_version = 1
id = "copy_export"
name = "Copy Export"
version = "0.1.0"
runtime = "wasi_command"
entrypoint = "copy.wasm"

[[contributions.exporters]]
id = "out"
label = "Copy (.out)"
extensions = ["out"]
preprocess_mermaid = "none"
"#,
        )
        .unwrap();

        let runtime = Arc::new(PluginRuntime::new_with_cache_dir(None).unwrap());
        let mgr = PluginManager::from_dirs_for_runtime(
            vec![plugins_root.clone()],
            PluginsConfig::default(),
            runtime,
        );
        assert_eq!(mgr.enabled_plugin_count(), 1);
        assert_eq!(mgr.exporters()[0].full_id, "plugin:copy_export:out");

        let target = temp.path().join("exported.out");
        let snapshot = vec!["# Hello".to_string(), "Plugin world".to_string()].source_snapshot();
        mgr.execute_exporter(
            "plugin:copy_export:out",
            &PluginExportRequest {
                snapshot,
                title: "test".to_string(),
                doc_path: None,
                collocated_mode: false,
                workspace_root: None,
                target_path: target.clone(),
                cancel: None,
            },
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "# Hello\nPlugin world"
        );

        let gen_before = mgr.generation();
        let mut disabled_cfg = PluginsConfig::default();
        disabled_cfg.disabled.push("copy_export".to_string());
        assert_eq!(mgr.reload_from_dirs(vec![plugins_root], &disabled_cfg), 0);
        assert_eq!(mgr.generation(), gen_before + 1);
        assert!(mgr.exporters().is_empty());
    }

    #[test]
    fn default_host_handler_enforces_doc_dir_read_and_blocks_traversal() {
        let temp = tempfile::tempdir().unwrap();
        let doc_dir = temp.path().join("doc");
        std::fs::create_dir_all(&doc_dir).unwrap();
        std::fs::write(temp.path().join("secret.txt"), b"nope").unwrap();
        std::fs::write(doc_dir.join("ok.txt"), b"allowed").unwrap();

        let mut denied = DefaultProtocolHostHandler::new(
            "test".to_string(),
            false,
            Vec::new(),
            Some(doc_dir.clone()),
            None,
            None,
        );
        assert!(
            denied
                .handle_host_call(serde_json::json!({"op": "read_doc_asset", "path": "ok.txt"}))
                .unwrap_err()
                .to_string()
                .contains("doc_dir_read")
        );

        let mut allowed = DefaultProtocolHostHandler::new(
            "test".to_string(),
            true,
            Vec::new(),
            Some(doc_dir),
            None,
            None,
        );
        assert!(
            allowed
                .handle_host_call(
                    serde_json::json!({"op": "read_doc_asset", "path": "../secret.txt"})
                )
                .is_err()
        );
        let ok = allowed
            .handle_host_call(serde_json::json!({"op": "read_doc_asset", "path": "ok.txt"}))
            .unwrap();
        assert_eq!(
            decode_base64(ok["base64"].as_str().unwrap()).unwrap(),
            b"allowed"
        );
    }

    #[test]
    fn manager_runs_protocol_v1_command_and_export() {
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");
        let plugin_dir = plugins_root.join("echo_proto");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        let cmd_json = r#"{"ok":true,"data":{"replace_document":"REPLACED","message":"Done"}}"#;
        let export_json =
            r#"{"ok":true,"data":{"output_base64":"UEtBQw==","message":"Exported OK"}}"#;
        let wasm = wat::parse_str(format!(
            r#"
            (module
                (memory (export "memory") 1)
                (global $bump (mut i32) (i32.const 1024))
                (data (i32.const 0) "{escaped_cmd}")
                (data (i32.const 256) "{escaped_export}")
                (func (export "inviscid_alloc") (param $len i32) (result i32)
                    (local $ptr i32)
                    (local.set $ptr (global.get $bump))
                    (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
                    (local.get $ptr)
                )
                (func (export "inviscid_dealloc") (param i32 i32))
                (func (export "inviscid_invoke") (param $req_ptr i32) (param $req_len i32) (result i64)
                    ;; Return export JSON when request payload contains "export" at byte 25
                    ;; (or simply check length: export request JSON is longer than command JSON?
                    ;; Better: scan for `"kind":"export"` byte 'e' at the kind value).
                    (local $i i32)
                    (local $end i32)
                    (local.set $i (local.get $req_ptr))
                    (local.set $end (i32.add (local.get $req_ptr) (local.get $req_len)))
                    (block $done
                        (loop $scan
                            (br_if $done (i32.ge_u (i32.add (local.get $i) (i32.const 6)) (local.get $end)))
                            ;; Match ASCII "export"
                            (if (i32.and
                                    (i32.eq (i32.load8_u (local.get $i)) (i32.const 101))
                                    (i32.and
                                        (i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const 1))) (i32.const 120))
                                        (i32.and
                                            (i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const 2))) (i32.const 112))
                                            (i32.and
                                                (i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const 3))) (i32.const 111))
                                                (i32.and
                                                    (i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const 4))) (i32.const 114))
                                                    (i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const 5))) (i32.const 116)))))))
                                (then
                                    (return (i64.or (i64.shl (i64.const 256) (i64.const 32))
                                                    (i64.const {export_len})))))
                            (local.set $i (i32.add (local.get $i) (i32.const 1)))
                            (br $scan)
                        )
                    )
                    (i64.or (i64.shl (i64.const 0) (i64.const 32))
                            (i64.const {cmd_len}))
                )
            )
            "#,
            escaped_cmd = cmd_json.replace('"', "\\\""),
            escaped_export = export_json.replace('"', "\\\""),
            cmd_len = cmd_json.len(),
            export_len = export_json.len(),
        ))
        .unwrap();
        std::fs::write(plugin_dir.join("echo.wasm"), wasm).unwrap();
        std::fs::write(
            plugin_dir.join(PLUGIN_MANIFEST_FILE),
            r#"
api_version = 1
id = "echo_proto"
name = "Echo Protocol"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "echo.wasm"

[[contributions.exporters]]
id = "bin"
label = "Binary (.bin)"
extensions = ["bin"]

[[contributions.commands]]
id = "replace"
label = "Replace Doc"
scope = "document"
"#,
        )
        .unwrap();

        let runtime = Arc::new(PluginRuntime::new_with_cache_dir(None).unwrap());
        let mgr = PluginManager::from_dirs_for_runtime(
            vec![plugins_root],
            PluginsConfig::default(),
            runtime,
        );
        let result = mgr
            .execute_command(
                "plugin:echo_proto:replace",
                &PluginCommandRequest {
                    document_text: "original".to_string(),
                    selected_text: None,
                    title: "doc".to_string(),
                    doc_path: None,
                    collocated_mode: false,
                    workspace_root: None,
                    form_values: None,
                    prompt_state: None,
                    cancel: None,
                },
            )
            .unwrap();
        assert_eq!(result.replace_document.as_deref(), Some("REPLACED"));
        assert_eq!(result.message.as_deref(), Some("Done"));

        let target = temp.path().join("proto.bin");
        let export_msg = mgr
            .execute_exporter(
                "plugin:echo_proto:bin",
                &PluginExportRequest {
                    snapshot: vec!["# Proto".to_string()].source_snapshot(),
                    title: "doc".to_string(),
                    doc_path: None,
                    collocated_mode: false,
                    workspace_root: None,
                    target_path: target.clone(),
                    cancel: None,
                },
            )
            .unwrap();
        assert_eq!(export_msg.as_deref(), Some("Exported OK"));
        assert_eq!(std::fs::read(&target).unwrap(), b"PKAC");
    }

    #[test]
    fn manager_runs_wasi_and_protocol_importers() {
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");

        // WASI importer: reads /work/source.txt and writes /work/output.md.
        let wasi_dir = plugins_root.join("wasi_imp");
        std::fs::create_dir_all(&wasi_dir).unwrap();
        let wasi_wasm = wat::parse_str(
            r#"
            (module
                (import "wasi_snapshot_preview1" "path_open"
                    (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_read"
                    (func $fd_read (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_write"
                    (func $fd_write (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_close"
                    (func $fd_close (param i32) (result i32)))
                (memory (export "memory") 1)
                (data (i32.const 100) "source.txt")
                (data (i32.const 120) "output.md")
                (func (export "_start") (local $in_fd i32) (local $out_fd i32) (local $nread i32)
                    (drop (call $path_open (i32.const 3) (i32.const 0) (i32.const 100) (i32.const 10)
                                           (i32.const 0) (i64.const 2) (i64.const 2) (i32.const 0) (i32.const 200)))
                    (local.set $in_fd (i32.load (i32.const 200)))
                    (i32.store (i32.const 0) (i32.const 512))
                    (i32.store (i32.const 4) (i32.const 4096))
                    (drop (call $fd_read (local.get $in_fd) (i32.const 0) (i32.const 1) (i32.const 204)))
                    (local.set $nread (i32.load (i32.const 204)))
                    (drop (call $fd_close (local.get $in_fd)))

                    (drop (call $path_open (i32.const 3) (i32.const 0) (i32.const 120) (i32.const 9)
                                           (i32.const 9) (i64.const 64) (i64.const 64) (i32.const 0) (i32.const 208)))
                    (local.set $out_fd (i32.load (i32.const 208)))
                    (i32.store (i32.const 0) (i32.const 512))
                    (i32.store (i32.const 4) (local.get $nread))
                    (drop (call $fd_write (local.get $out_fd) (i32.const 0) (i32.const 1) (i32.const 212)))
                    (drop (call $fd_close (local.get $out_fd)))
                )
            )
            "#,
        )
        .unwrap();
        std::fs::write(wasi_dir.join("imp.wasm"), wasi_wasm).unwrap();
        std::fs::write(
            wasi_dir.join(PLUGIN_MANIFEST_FILE),
            r#"
api_version = 1
id = "wasi_imp"
name = "WASI Importer"
version = "0.1.0"
runtime = "wasi_command"
entrypoint = "imp.wasm"

[[contributions.importers]]
id = "txt"
label = "Text (.txt)"
extensions = ["txt"]
"#,
        )
        .unwrap();

        // Protocol v1 importer.
        let proto_dir = plugins_root.join("proto_imp");
        std::fs::create_dir_all(&proto_dir).unwrap();
        let resp = r##"{"ok":true,"data":{"title":"Custom Title","markdown":"# Imported MD","message":"Imported!"}}"##;
        let proto_wasm = wat::parse_str(format!(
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
            escaped = resp.replace('"', "\\\""),
            len = resp.len(),
        ))
        .unwrap();
        std::fs::write(proto_dir.join("imp.wasm"), proto_wasm).unwrap();
        std::fs::write(
            proto_dir.join(PLUGIN_MANIFEST_FILE),
            r#"
api_version = 1
id = "proto_imp"
name = "Proto Importer"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "imp.wasm"

[[contributions.importers]]
id = "custom"
label = "Custom (.cst)"
extensions = ["cst"]
"#,
        )
        .unwrap();

        let src_txt = temp.path().join("notes.txt");
        std::fs::write(&src_txt, "# From WASI").unwrap();
        let src_cst = temp.path().join("notes.cst");
        std::fs::write(&src_cst, b"raw-bytes").unwrap();

        let runtime = Arc::new(PluginRuntime::new_with_cache_dir(None).unwrap());
        let mgr = PluginManager::from_dirs_for_runtime(
            vec![plugins_root],
            PluginsConfig::default(),
            runtime,
        );
        assert_eq!(mgr.importers().len(), 2);

        let r1 = mgr
            .execute_importer(
                "plugin:wasi_imp:txt",
                &PluginImportRequest {
                    source_path: src_txt,
                    cancel: None,
                },
            )
            .unwrap();
        assert_eq!(r1.title, "notes");
        assert_eq!(r1.markdown, "# From WASI");

        let r2 = mgr
            .execute_importer(
                "plugin:proto_imp:custom",
                &PluginImportRequest {
                    source_path: src_cst,
                    cancel: None,
                },
            )
            .unwrap();
        assert_eq!(r2.title, "Custom Title");
        assert_eq!(r2.markdown, "# Imported MD");
        assert_eq!(r2.message.as_deref(), Some("Imported!"));
    }

    #[test]
    fn default_host_handler_proxies_allowlisted_http_request() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nfrom-host",
                )
                .unwrap();
        });

        let mut denied = DefaultProtocolHostHandler::new(
            "http_test".to_string(),
            false,
            Vec::new(),
            None,
            None,
            None,
        );
        assert!(
            denied
                .handle_host_call(serde_json::json!({
                    "op": "http.request",
                    "url": format!("http://{addr}/data"),
                }))
                .is_err()
        );

        let mut allowed = DefaultProtocolHostHandler::new(
            "http_test".to_string(),
            false,
            vec!["127.0.0.1".to_string()],
            None,
            None,
            None,
        );
        let resp = allowed
            .handle_host_call(serde_json::json!({
                "op": "http.request",
                "url": format!("http://{addr}/data"),
            }))
            .unwrap();
        assert_eq!(resp["status"], 200);
        assert_eq!(resp["body_text"], "from-host");
        server.join().unwrap();
    }
}
