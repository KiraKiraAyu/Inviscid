//! Local-directory, config-driven WASM plugin system.

pub mod block_render;
pub mod http_proxy;
pub mod installer;
mod manager;
pub mod manifest;
pub mod registry;
pub mod ui_schema;

pub use block_render::{TEST_GLOBAL_BLOCK_RENDERER_LOCK, set_global_plugin_manager};
pub use manager::{
    InstalledPluginSummary, PluginCommandEntry, PluginCommandRequest, PluginCommandResult,
    PluginExportRequest, PluginExporterEntry, PluginImportRequest, PluginImportResult,
    PluginImporterEntry, PluginLoadError, PluginManager, PluginPanelEntry, PluginPanelRequest,
    PluginPanelResponse, PluginStatusItemState, snapshot_to_string,
};
pub use manifest::{
    BlockOutputFormat, BlockRendererContribution, CommandContribution, CommandScope,
    ExporterContribution, ImporterContribution, LoadedPluginSpec, MAX_STATUS_ITEM_TEXT_CHARS,
    PLUGIN_API_VERSION, PluginContributions, PluginLimits, PluginManifest, PluginPermissions,
    PluginRuntimeKind, StatusItemAlignment, StatusItemContribution, UiPanelContribution,
    WasiOutputMode, WasiStdinMode,
};
pub use registry::{PluginRegistryIndex, RegistryPluginEntry};
pub use ui_schema::{
    FormFieldDef, FormFieldKind, FormSpec, TextTone, UiNode, truncate_status_text,
    validate_form_spec, validate_ui_node,
};
