//! Local-directory, config-driven WASM plugin system.

mod manager;
pub mod manifest;

pub use manager::{
    PluginCommandEntry, PluginCommandRequest, PluginCommandResult, PluginExportRequest,
    PluginExporterEntry, PluginManager, snapshot_to_string,
};
pub use manifest::{
    CommandContribution, CommandScope, ExporterContribution, LoadedPluginSpec, PLUGIN_API_VERSION,
    PluginContributions, PluginLimits, PluginManifest, PluginPermissions, PluginRuntimeKind,
    WasiOutputMode, WasiStdinMode,
};
