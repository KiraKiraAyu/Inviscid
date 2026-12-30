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
use crate::sync::RwLock;
use crate::wasm::{
    PluginRuntime, ProtocolHostHandler, SandboxLimits, WasiCommandSpec, WasiMount, WasiMountAccess,
};

use super::manifest::{
    CommandContribution, CommandScope, ExporterContribution, LoadedPluginSpec, PLUGIN_API_VERSION,
    PLUGIN_MANIFEST_FILE, PluginManifest, PluginRuntimeKind, WasiOutputMode, WasiStdinMode,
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

/// Command descriptor exposed to menus and action dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCommandEntry {
    pub full_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub command_id: String,
    pub label: String,
    pub scope: CommandScope,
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
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Structured mutation/feedback returned by a plugin command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginCommandResult {
    pub replace_document: Option<String>,
    pub replace_selection: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone)]
struct RegisteredExporter {
    entry: PluginExporterEntry,
    plugin: LoadedPluginSpec,
    contribution: ExporterContribution,
}

#[derive(Clone)]
struct RegisteredCommand {
    entry: PluginCommandEntry,
    plugin: LoadedPluginSpec,
    contribution: CommandContribution,
}

struct RegistrySnapshot {
    enabled_plugin_count: usize,
    exporters: Vec<RegisteredExporter>,
    commands: Vec<RegisteredCommand>,
    settings: HashMap<String, HashMap<String, toml::Value>>,
}

struct PluginManagerInner {
    runtime: Arc<PluginRuntime>,
    state: RwLock<RegistrySnapshot>,
    generation: AtomicU64,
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
        count
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    pub fn enabled_plugin_count(&self) -> usize {
        self.inner.state.read().enabled_plugin_count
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
                    doc_dir,
                    Some(work_dir.to_path_buf()),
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
                    },
                    "settings": toml_map_to_json(&plugin_settings),
                });

                let handler = Box::new(DefaultProtocolHostHandler::new(
                    registered.plugin.manifest.id.clone(),
                    registered.plugin.manifest.permissions.doc_dir_read,
                    doc_dir,
                    None,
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

                let vars = build_template_vars(
                    "",
                    "",
                    "",
                    if doc_mounted { "/doc" } else { "" },
                    if plugin_mounted { "/plugin" } else { "" },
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
    if !plugins_cfg.enabled {
        return RegistrySnapshot {
            enabled_plugin_count: 0,
            exporters: Vec::new(),
            commands: Vec::new(),
            settings: plugins_cfg.settings.clone(),
        };
    }

    let disabled: HashSet<&str> = plugins_cfg.disabled.iter().map(String::as_str).collect();
    let mut seen_plugin_ids: HashSet<String> = HashSet::new();
    let mut exporters = Vec::new();
    let mut commands = Vec::new();
    let mut enabled_plugin_count = 0usize;

    for root in dirs {
        if !root.is_dir() {
            continue;
        }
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
                    crate::notifications::warn(
                        "plugins",
                        format!(
                            "Skipping invalid plugin in '{}': {err:#}",
                            plugin_dir.display()
                        ),
                    );
                    continue;
                }
            };

            let id = loaded.manifest.id.clone();
            if disabled.contains(id.as_str()) {
                continue;
            }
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
                    },
                    plugin: loaded.clone(),
                    contribution: contrib.clone(),
                });
            }
        }
    }

    RegistrySnapshot {
        enabled_plugin_count,
        exporters,
        commands,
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
    doc_dir: Option<PathBuf>,
    work_dir: Option<PathBuf>,
}

impl DefaultProtocolHostHandler {
    fn new(
        plugin_id: String,
        doc_dir_read: bool,
        doc_dir: Option<PathBuf>,
        work_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            plugin_id,
            doc_dir_read,
            doc_dir,
            work_dir,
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
            other => bail!("Unsupported host_call op '{other}'"),
        }
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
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

        let mut denied =
            DefaultProtocolHostHandler::new("test".to_string(), false, Some(doc_dir.clone()), None);
        assert!(
            denied
                .handle_host_call(serde_json::json!({"op": "read_doc_asset", "path": "ok.txt"}))
                .unwrap_err()
                .to_string()
                .contains("doc_dir_read")
        );

        let mut allowed =
            DefaultProtocolHostHandler::new("test".to_string(), true, Some(doc_dir), None);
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
}
