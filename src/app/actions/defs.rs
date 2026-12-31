use std::path::PathBuf;

use crate::app::menu::ActiveMenu;
use crate::buffer::Position;
use crate::config::WorkspaceState;
use crate::editor::RenderMode;
use gpui::Action;
use gpui::actions;

actions!(
    inviscid,
    [
        NewTab,
        CloseTab,
        CloseWorkspace,
        ClearRecentWorkspaces,
        NextTab,
        PrevTab,
        OpenFile,
        OpenFolder,
        SaveFile,
        SaveFileAs,
        ExportHtml,
        ExportPdf,
        ReloadFile,
        KeepLocalChanges,
        NewWindow,
        ToggleRenderMode,
        ToggleSidebar,
        ToggleSearchSidebar,
        ToggleOutlineSidebar,
        TogglePluginsSidebar,
        OpenCommandPalette,
        DismissOverlay,
        OpenAbout,
        CheckForUpdates,
        OpenSettings,
        ReloadPlugins,
        OpenMessageHistory,
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        CloseMenu,
        RenameEntry,
        TrashEntry,
        DeleteEntry,
        CutEntry,
        CopyEntry,
        PasteEntry,
        FindInDocument,
        FindNext,
        FindPrevious,
        CloseFindBar,
        ReplaceInDocument,
        FindInWorkspace,
        CloseSearchPanel,
        ToggleCaseSensitive,
        ToggleWholeWord,
        ToggleRegex,
        ToggleFpsDisplay,
        ZoomIn,
        ZoomOut,
        ResetZoom,
    ]
);

/// Toggles the given menu: closes it when it is already open, otherwise opens it.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct ToggleMenu(pub ActiveMenu);

/// Opens the given menu, leaving it untouched when it is already the active one.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct OpenMenu(pub ActiveMenu);

/// Switches the active editor to a specific render mode.
///
/// The concrete mode lives in the parameter, so callers decide it and the handler stays a plain
/// forward. `no_json` because `RenderMode` has no serde impl: the action can only be bound as a
/// value (`KeyBinding::new(keystroke, SetRenderMode(mode), ctx)`), never built from a keymap file.
/// If two modes ever need their own default key, the registry's id column has to be split from
/// the action column — `stringify!(SetRenderMode)` alone cannot distinguish them in
/// `AppConfig::custom_keybindings`.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct SetRenderMode(pub RenderMode);

/// Opens a workspace search hit and moves the cursor to it.
///
/// Dispatched by the search results list rather than emitted as an event, so the handler runs
/// with the window and can focus the editor. Carries runtime data and is never bound to a key.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct OpenWorkspaceMatch {
    pub path: PathBuf,
    pub position: Position,
}

/// Opens a saved workspace state in a new window.
///
/// Carries runtime workspace state and is never bound to a key.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct OpenWorkspaceInNewWindow(pub WorkspaceState);

/// Removes a single workspace directory from the recent-workspaces list.
///
/// Carries runtime path data and is never bound to a key.
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct RemoveRecentWorkspace(pub PathBuf);

/// Switches the active color theme globally (used by the native Theme menu).
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct SelectTheme(pub String);

/// Executes a registered exporter by ID (`builtin:html`, `builtin:pdf`, or `plugin:<p>:<e>`).
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct RunExporter(pub String);

/// Executes a registered plugin document importer by ID (`plugin:<p>:<i>`).
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct RunImporter(pub String);

/// Executes a registered plugin command by ID (`plugin:<p>:<c>`).
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct RunPluginCommand(pub String);

/// Opens the sidebar Plugins view and selects a specific panel (`plugin:<p>:<panel>`).
#[derive(Clone, PartialEq, Eq, Debug, Action)]
#[action(namespace = inviscid, no_json)]
pub struct OpenPluginPanel(pub String);
