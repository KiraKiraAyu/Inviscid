use std::rc::Rc;

use gpui::*;

use crate::app::actions::display_keystroke_for;
use crate::i18n::{ActiveLocale, TextKey};
use crate::theme::{DEFAULT_THEME, ThemeManager};
use crate::ui::ContextMenuBuilder;

/// Window-space position of an open text context menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextContextMenuState {
    pub position: Point<Pixels>,
}

/// Actions dispatched by [`render_text_context_menu`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextContextMenuAction {
    Cut,
    Copy,
    Paste,
    SelectAll,
    Clear,
    OpenContainingFolderAsWorkspace,
}

/// Capability and state flags controlling which items appear and which are enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextContextMenuConfig {
    /// Whether this surface is an editable text control (shows Cut / Copy / Paste / Select All)
    /// or a read-only text surface (shows Copy / Select All, plus optional Clear).
    pub editable: bool,
    /// Whether editing is currently allowed (false for read-only editor tabs).
    pub can_edit: bool,
    /// Whether there is currently a non-empty text selection.
    pub has_selection: bool,
    /// Whether the system clipboard currently holds non-empty text.
    pub has_clipboard: bool,
    /// Whether there is any text content that can be selected.
    pub can_select_all: bool,
    /// Whether to append a Clear item (used by read-only log viewers like Message History).
    pub show_clear: bool,
    /// Whether the Clear item is enabled.
    pub can_clear: bool,
    /// Whether to append "Open Containing Folder as Workspace" (for file-backed editors outside
    /// the current workspace root, or when no workspace is open).
    pub show_open_containing_folder: bool,
}

impl TextContextMenuConfig {
    /// Standard configuration for editable surfaces (`Editor`, `TextInput`).
    pub fn editable(
        can_edit: bool,
        has_selection: bool,
        has_clipboard: bool,
        can_select_all: bool,
    ) -> Self {
        Self {
            editable: true,
            can_edit,
            has_selection,
            has_clipboard,
            can_select_all,
            show_clear: false,
            can_clear: false,
            show_open_containing_folder: false,
        }
    }

    /// Standard configuration for read-only log/text viewers (`MessageHistoryWindow`).
    pub fn read_only(
        has_selection: bool,
        can_select_all: bool,
        show_clear: bool,
        can_clear: bool,
    ) -> Self {
        Self {
            editable: false,
            can_edit: false,
            has_selection,
            has_clipboard: false,
            can_select_all,
            show_clear,
            can_clear,
            show_open_containing_folder: false,
        }
    }

    /// Enables or disables the "Open Containing Folder as Workspace" item.
    #[must_use]
    pub fn with_open_containing_folder(mut self, show: bool) -> Self {
        self.show_open_containing_folder = show;
        self
    }
}

/// Returns `true` when the system clipboard currently contains non-empty text.
pub fn clipboard_has_text(cx: &App) -> bool {
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .is_some_and(|text| !text.is_empty())
}

/// Renders a window-anchored context menu for text surfaces (`Editor`, `TextInput`, `MessageHistoryWindow`).
pub fn render_text_context_menu(
    id_prefix: &'static str,
    state: TextContextMenuState,
    config: TextContextMenuConfig,
    safe_bounds: Bounds<Pixels>,
    on_action: impl Fn(TextContextMenuAction, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &mut App,
) -> Deferred {
    let theme = cx
        .try_global::<ThemeManager>()
        .map(|m| m.theme())
        .unwrap_or(&DEFAULT_THEME)
        .clone();
    let border_subtle = theme.border_subtle;
    let on_action: Rc<dyn Fn(TextContextMenuAction, &mut Window, &mut App)> = Rc::new(on_action);

    let mut builder = ContextMenuBuilder::new();

    if config.editable {
        builder = builder
            .action_item_with_selector(
                "text_cm_cut",
                cx.t(TextKey::MenuCut).to_string(),
                format!("{id_prefix}_cut"),
                display_keystroke_for("CutAction", cx),
                TextContextMenuAction::Cut,
                !config.can_edit || !config.has_selection,
                &on_action,
            )
            .action_item_with_selector(
                "text_cm_copy",
                cx.t(TextKey::MenuCopy).to_string(),
                format!("{id_prefix}_copy"),
                display_keystroke_for("CopyAction", cx),
                TextContextMenuAction::Copy,
                !config.has_selection,
                &on_action,
            )
            .action_item_with_selector(
                "text_cm_paste",
                cx.t(TextKey::MenuPaste).to_string(),
                format!("{id_prefix}_paste"),
                display_keystroke_for("PasteAction", cx),
                TextContextMenuAction::Paste,
                !config.can_edit || !config.has_clipboard,
                &on_action,
            )
            .separator(border_subtle)
            .action_item_with_selector(
                "text_cm_select_all",
                cx.t(TextKey::MenuSelectAll).to_string(),
                format!("{id_prefix}_select_all"),
                display_keystroke_for("SelectAll", cx),
                TextContextMenuAction::SelectAll,
                !config.can_select_all,
                &on_action,
            );
    } else {
        builder = builder
            .action_item_with_selector(
                "text_cm_copy",
                cx.t(TextKey::MenuCopy).to_string(),
                format!("{id_prefix}_copy"),
                display_keystroke_for("CopyAction", cx),
                TextContextMenuAction::Copy,
                !config.has_selection,
                &on_action,
            )
            .action_item_with_selector(
                "text_cm_select_all",
                cx.t(TextKey::MenuSelectAll).to_string(),
                format!("{id_prefix}_select_all"),
                display_keystroke_for("SelectAll", cx),
                TextContextMenuAction::SelectAll,
                !config.can_select_all,
                &on_action,
            );

        if config.show_clear {
            builder = builder
                .separator(border_subtle)
                .action_item_with_selector(
                    "text_cm_clear",
                    cx.t(TextKey::MessageHistoryClear).to_string(),
                    format!("{id_prefix}_clear"),
                    String::new(),
                    TextContextMenuAction::Clear,
                    !config.can_clear,
                    &on_action,
                );
        }
    }

    if config.show_open_containing_folder {
        builder = builder
            .separator(border_subtle)
            .action_item_with_selector(
                "text_cm_open_containing_folder",
                cx.t(TextKey::OpenContainingFolderAsWorkspace).to_string(),
                format!("{id_prefix}_open_containing_folder"),
                String::new(),
                TextContextMenuAction::OpenContainingFolderAsWorkspace,
                false,
                &on_action,
            );
    }

    builder.into_anchored_element(
        id_prefix,
        id_prefix,
        state.position,
        safe_bounds,
        &theme,
        on_close,
    )
}
