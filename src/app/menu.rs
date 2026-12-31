use std::path::Path;
use std::rc::Rc;

use crate::app::actions::{
    CloseTab, CloseWorkspace, ExportHtml, ExportPdf, FindInDocument, FindInWorkspace, FindNext,
    FindPrevious, NewTab, NewWindow, OpenFile, OpenFolder, OpenMenu, OpenWorkspaceInNewWindow,
    Quit, RemoveRecentWorkspace, ReplaceInDocument, SaveFile, SaveFileAs, display_keystroke_for,
};
use crate::config::{AppConfig, WorkspaceState};
use crate::editor::RenderMode;
use crate::editor::actions::{
    CopyAction, CutAction, PasteAction, RedoAction, SelectAll, UndoAction,
};
use crate::i18n::{ActiveLocale, TextKey};
use crate::theme::ThemeManager;
use crate::ui::{
    ControlHeight, FontSize, Icon, IconButton, IconName, IconSize, MenuItem, Radius, Spacing,
};
use gpui::prelude::FluentBuilder;
use gpui::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveMenu {
    Inviscid,
    File,
    Edit,
    View,
    Theme,
    Workspace,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextMenu {
    Inviscid,
    File,
    Edit,
    View,
    Theme,
}

impl TextMenu {
    const fn debug_name(self) -> &'static str {
        match self {
            TextMenu::Inviscid => "Inviscid",
            TextMenu::File => "File",
            TextMenu::Edit => "Edit",
            TextMenu::View => "View",
            TextMenu::Theme => "Theme",
        }
    }
}

impl From<TextMenu> for ActiveMenu {
    fn from(m: TextMenu) -> Self {
        match m {
            TextMenu::Inviscid => ActiveMenu::Inviscid,
            TextMenu::File => ActiveMenu::File,
            TextMenu::Edit => ActiveMenu::Edit,
            TextMenu::View => ActiveMenu::View,
            TextMenu::Theme => ActiveMenu::Theme,
        }
    }
}

impl ActiveMenu {
    /// Returns true if this menu belongs to the horizontal text menu bar
    pub fn is_text_menu(self) -> bool {
        matches!(
            self,
            ActiveMenu::Inviscid
                | ActiveMenu::File
                | ActiveMenu::Edit
                | ActiveMenu::View
                | ActiveMenu::Theme
        )
    }

    /// Hook executed when the menu is closed or transitioned away from
    pub fn on_close(self, cx: &mut App) {
        if self == ActiveMenu::Theme {
            crate::app::commands::cancel_theme_preview_global(cx);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewMenuState {
    pub cur_render_mode: RenderMode,
    pub is_sidebar_visible: bool,
    pub is_fps_visible: bool,
}

#[derive(IntoElement)]
pub struct MenuTrigger {
    category: TextMenu,
    label: SharedString,
    active_menu: Option<ActiveMenu>,
    view_state: Option<ViewMenuState>,
    edit_target: Option<FocusHandle>,
}

impl MenuTrigger {
    pub fn new(
        category: TextMenu,
        label: impl Into<SharedString>,
        active_menu: Option<ActiveMenu>,
    ) -> Self {
        Self {
            category,
            label: label.into(),
            active_menu,
            view_state: None,
            edit_target: None,
        }
    }

    pub fn view_state(mut self, state: ViewMenuState) -> Self {
        self.view_state = Some(state);
        self
    }

    /// The editor the Edit menu should dispatch its actions to, if a document is open.
    pub fn edit_target(mut self, focus: Option<FocusHandle>) -> Self {
        self.edit_target = focus;
        self
    }
}

impl RenderOnce for MenuTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().theme();
        let target_menu: ActiveMenu = self.category.into();
        let is_active = self.active_menu == Some(target_menu);
        let category = self.category;
        let active_menu = self.active_menu;
        let view_state = self.view_state;
        let edit_target = self.edit_target;
        let can_export = if matches!(category, TextMenu::File | TextMenu::Edit) && is_active {
            window
                .root::<crate::app::InviscidWindow>()
                .flatten()
                .is_some_and(|app| {
                    crate::app::commands::can_export_active_document(app.read(cx), cx)
                })
        } else {
            false
        };

        div()
            .relative()
            .debug_selector(move || format!("menu_trigger_{}", category.debug_name()))
            .id(ElementId::NamedInteger(
                "menu_trigger".into(),
                category as u64,
            ))
            .h(ControlHeight::MD)
            .px(Spacing::SM)
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .rounded(Radius::LG)
            .bg(if is_active {
                theme.btn_hover
            } else {
                transparent_black()
            })
            .hover(|s| s.bg(theme.btn_hover))
            .active(|s| s.bg(theme.btn_active))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if is_active {
                    window.dispatch_action(crate::app::actions::CloseMenu.boxed_clone(), cx);
                } else {
                    window.dispatch_action(OpenMenu(target_menu).boxed_clone(), cx);
                }
            })
            .on_mouse_move(move |_, window, cx| {
                if active_menu.is_some_and(|m| m.is_text_menu() && m != target_menu) {
                    window.dispatch_action(OpenMenu(target_menu).boxed_clone(), cx);
                }
            })
            .child(
                div()
                    .text_size(FontSize::SM)
                    .text_color(if is_active {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    })
                    .child(self.label),
            )
            .when(is_active, |this| {
                let dropdown_element = match category {
                    TextMenu::Inviscid => render_inviscid_dropdown(cx).into_any_element(),
                    TextMenu::File => render_file_dropdown(can_export, cx).into_any_element(),
                    TextMenu::Edit => {
                        render_edit_dropdown(edit_target, can_export, cx).into_any_element()
                    }
                    TextMenu::View => render_view_dropdown(view_state, cx).into_any_element(),
                    TextMenu::Theme => render_theme_dropdown(cx).into_any_element(),
                };
                this.child(deferred(dropdown_element))
            })
    }
}

fn render_menu_item(
    id: &'static str,
    debug_selector: &'static str,
    label: impl Into<SharedString>,
    shortcut: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    MenuItem::new(id, label)
        .debug_selector(debug_selector)
        .shortcut(shortcut)
        .on_click(on_click)
}

fn render_menu_selectable_item(
    id: &'static str,
    debug_selector: &'static str,
    label: impl Into<SharedString>,
    shortcut: impl Into<SharedString>,
    is_selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    MenuItem::new(id, label)
        .debug_selector(debug_selector)
        .shortcut(shortcut)
        .selected(is_selected)
        .on_click(on_click)
}

fn render_theme_item(
    name: &str,
    is_selected: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    MenuItem::from_name(name.to_string())
        .selected(is_selected)
        .on_hover(on_hover)
        .on_click(on_click)
}

fn render_menu_separator(cx: &mut App) -> impl IntoElement {
    let theme = cx.global::<ThemeManager>().theme();
    div().w_full().h(px(1.0)).my(Spacing::XS).bg(theme.border)
}

pub fn render_menu_dropdown(
    width: f32,
    children: Vec<AnyElement>,
    cx: &mut App,
) -> impl IntoElement {
    let theme = cx.global::<ThemeManager>().theme();
    div()
        .id("menu_dropdown_card")
        .occlude()
        .absolute()
        .top(px(34.0))
        .left_0()
        .w(px(width))
        .p(Spacing::XS)
        .bg(theme.bg_elevated)
        .rounded(Radius::LG)
        .shadow_lg()
        .flex()
        .flex_col()
        .on_mouse_down_out(|_, window, cx| {
            window.dispatch_action(crate::app::actions::CloseMenu.boxed_clone(), cx);
        })
        .children(children)
}

fn render_inviscid_dropdown(cx: &mut App) -> impl IntoElement {
    let about_label = cx.t(TextKey::MenuAboutInviscid).to_string();
    let check_updates_label = cx.t(TextKey::CheckForUpdates).to_string();
    let settings_label = cx.t(TextKey::MenuSettings).to_string();
    let exit_label = cx.t(TextKey::MenuExit).to_string();
    render_menu_dropdown(
        210.0,
        vec![
            render_menu_item(
                "menu_about_inviscid",
                "menu_item_About Inviscid",
                about_label,
                "",
                |_, window, cx| {
                    window.dispatch_action(crate::app::actions::OpenAbout.boxed_clone(), cx);
                },
            )
            .into_any_element(),
            render_menu_item(
                "menu_check_for_updates",
                "menu_item_Check for Updates",
                check_updates_label,
                "",
                |_, window, cx| {
                    window.dispatch_action(crate::app::actions::CheckForUpdates.boxed_clone(), cx);
                },
            )
            .into_any_element(),
            render_menu_item(
                "menu_reload_plugins",
                "menu_item_Reload Plugins",
                cx.t(TextKey::MenuReloadPlugins).to_string(),
                "",
                |_, window, cx| {
                    window.dispatch_action(crate::app::actions::ReloadPlugins.boxed_clone(), cx);
                },
            )
            .into_any_element(),
            render_menu_separator(cx).into_any_element(),
            render_menu_item(
                "menu_settings",
                "menu_item_Settings",
                settings_label,
                display_keystroke_for("OpenSettings", cx),
                |_, window, cx| {
                    window.dispatch_action(crate::app::actions::OpenSettings.boxed_clone(), cx);
                },
            )
            .into_any_element(),
            render_menu_separator(cx).into_any_element(),
            render_menu_item(
                "menu_exit",
                "menu_item_Exit",
                exit_label,
                display_keystroke_for("Quit", cx),
                |_, window, cx| {
                    window.dispatch_action(crate::app::actions::Quit.boxed_clone(), cx);
                },
            )
            .into_any_element(),
        ],
        cx,
    )
}

/// Snapshot of active-window state reflected by the platform native menu bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeMenuWindowSnapshot {
    pub cur_render_mode: Option<RenderMode>,
    pub is_sidebar_visible: Option<bool>,
    pub can_export: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NativeMenuState {
    locale: crate::i18n::LocaleId,
    keymap_generation: u64,
    plugins_generation: u64,
    active_theme: String,
    theme_names: Vec<String>,
    is_fps_visible: bool,
    window: NativeMenuWindowSnapshot,
}

#[derive(Default)]
struct NativeMenuCache(Option<NativeMenuState>);

impl Global for NativeMenuCache {}

fn capture_native_menu_state(window: NativeMenuWindowSnapshot, cx: &App) -> NativeMenuState {
    let (active_theme, is_fps_visible) = cx
        .try_global::<AppConfig>()
        .map(|cfg| (cfg.theme.clone(), cfg.show_fps))
        .unwrap_or_default();
    let theme_names = cx
        .try_global::<ThemeManager>()
        .map(|tm| tm.list_themes().to_vec())
        .unwrap_or_default();
    NativeMenuState {
        locale: cx.locale(),
        keymap_generation: crate::app::actions::keymap_generation(),
        plugins_generation: cx
            .try_global::<crate::plugins::PluginManager>()
            .map(|pm| pm.generation())
            .unwrap_or(0),
        active_theme,
        theme_names,
        is_fps_visible,
        window,
    }
}

pub(crate) fn needs_native_menu_sync(window: NativeMenuWindowSnapshot, cx: &App) -> bool {
    let state = capture_native_menu_state(window, cx);
    cx.try_global::<NativeMenuCache>()
        .and_then(|cache| cache.0.as_ref())
        != Some(&state)
}

fn build_native_menus(window: NativeMenuWindowSnapshot, cx: &App) -> Vec<gpui::Menu> {
    let (saved_theme, is_fps_visible) = cx
        .try_global::<AppConfig>()
        .map(|cfg| (cfg.theme.clone(), cfg.show_fps))
        .unwrap_or_default();
    let theme_names = cx
        .try_global::<ThemeManager>()
        .map(|tm| tm.list_themes().to_vec())
        .unwrap_or_default();

    let inviscid_menu = gpui::Menu::new("Inviscid").items(vec![
        gpui::MenuItem::action(
            cx.t(TextKey::MenuAboutInviscid).to_string(),
            crate::app::actions::OpenAbout,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::CheckForUpdates).to_string(),
            crate::app::actions::CheckForUpdates,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuReloadPlugins).to_string(),
            crate::app::actions::ReloadPlugins,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuSettings).to_string(),
            crate::app::actions::OpenSettings,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::os_submenu(
            cx.t(TextKey::MenuServices).to_string(),
            gpui::SystemMenuType::Services,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuHideInviscid).to_string(),
            crate::app::actions::Hide,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuHideOthers).to_string(),
            crate::app::actions::HideOthers,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuShowAll).to_string(),
            crate::app::actions::ShowAll,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(cx.t(TextKey::MenuExit).to_string(), Quit),
    ]);

    let plugin_exporters = cx
        .try_global::<crate::plugins::PluginManager>()
        .map(|pm| pm.exporters())
        .unwrap_or_default();
    let plugin_importers = cx
        .try_global::<crate::plugins::PluginManager>()
        .map(|pm| pm.importers())
        .unwrap_or_default();
    let plugin_commands = cx
        .try_global::<crate::plugins::PluginManager>()
        .map(|pm| pm.commands())
        .unwrap_or_default();

    let mut file_items = vec![
        gpui::MenuItem::action(cx.t(TextKey::MenuNewTab).to_string(), NewTab),
        gpui::MenuItem::action(cx.t(TextKey::MenuNewWindow).to_string(), NewWindow),
        gpui::MenuItem::action(cx.t(TextKey::MenuOpenFile).to_string(), OpenFile),
        gpui::MenuItem::action(cx.t(TextKey::MenuOpenFolder).to_string(), OpenFolder),
    ];
    for importer in plugin_importers {
        let label = cx.tf(
            TextKey::MenuImportPluginFormat,
            &[("format", importer.label.as_str())],
        );
        file_items.push(gpui::MenuItem::action(
            label,
            crate::app::actions::RunImporter(importer.full_id),
        ));
    }
    file_items.extend([
        gpui::MenuItem::action(cx.t(TextKey::MenuSave).to_string(), SaveFile),
        gpui::MenuItem::action(cx.t(TextKey::MenuSaveAs).to_string(), SaveFileAs),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(cx.t(TextKey::MenuExportHtml).to_string(), ExportHtml)
            .disabled(!window.can_export),
        gpui::MenuItem::action(cx.t(TextKey::MenuExportPdf).to_string(), ExportPdf)
            .disabled(!window.can_export),
    ]);
    for exporter in plugin_exporters {
        let label = cx.tf(
            TextKey::MenuExportPluginFormat,
            &[("format", exporter.label.as_str())],
        );
        file_items.push(
            gpui::MenuItem::action(label, crate::app::actions::RunExporter(exporter.full_id))
                .disabled(!window.can_export),
        );
    }
    file_items.push(gpui::MenuItem::separator());
    file_items.push(gpui::MenuItem::action(
        cx.t(TextKey::MenuCloseTab).to_string(),
        CloseTab,
    ));
    file_items.push(gpui::MenuItem::action(
        cx.t(TextKey::MenuCloseWorkspace).to_string(),
        CloseWorkspace,
    ));
    let file_menu = gpui::Menu::new(cx.t(TextKey::MenuFile).to_string()).items(file_items);

    let mut edit_items = vec![
        gpui::MenuItem::os_action(
            cx.t(TextKey::MenuUndo).to_string(),
            UndoAction,
            gpui::OsAction::Undo,
        ),
        gpui::MenuItem::os_action(
            cx.t(TextKey::MenuRedo).to_string(),
            RedoAction,
            gpui::OsAction::Redo,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::os_action(
            cx.t(TextKey::MenuCut).to_string(),
            CutAction,
            gpui::OsAction::Cut,
        ),
        gpui::MenuItem::os_action(
            cx.t(TextKey::MenuCopy).to_string(),
            CopyAction,
            gpui::OsAction::Copy,
        ),
        gpui::MenuItem::os_action(
            cx.t(TextKey::MenuPaste).to_string(),
            PasteAction,
            gpui::OsAction::Paste,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::os_action(
            cx.t(TextKey::MenuSelectAll).to_string(),
            SelectAll,
            gpui::OsAction::SelectAll,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(cx.t(TextKey::MenuFind).to_string(), FindInDocument),
        gpui::MenuItem::action(cx.t(TextKey::MenuReplace).to_string(), ReplaceInDocument),
        gpui::MenuItem::action(cx.t(TextKey::MenuFindInFiles).to_string(), FindInWorkspace),
        gpui::MenuItem::action(cx.t(TextKey::MenuFindNext).to_string(), FindNext),
        gpui::MenuItem::action(cx.t(TextKey::MenuFindPrevious).to_string(), FindPrevious),
    ];
    if !plugin_commands.is_empty() {
        edit_items.push(gpui::MenuItem::separator());
        for cmd in plugin_commands {
            edit_items.push(
                gpui::MenuItem::action(
                    cmd.label,
                    crate::app::actions::RunPluginCommand(cmd.full_id),
                )
                .disabled(!window.can_export),
            );
        }
    }
    let edit_menu = gpui::Menu::new(cx.t(TextKey::MenuEdit).to_string()).items(edit_items);

    let view_menu = gpui::Menu::new(cx.t(TextKey::MenuView).to_string()).items(vec![
        gpui::MenuItem::action(
            cx.t(TextKey::MenuCommandPalette).to_string(),
            crate::app::actions::OpenCommandPalette,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuSidebar).to_string(),
            crate::app::actions::ToggleSidebar,
        )
        .checked(window.is_sidebar_visible == Some(true)),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuLivePreview).to_string(),
            crate::app::actions::SetRenderMode(RenderMode::LivePreview),
        )
        .checked(window.cur_render_mode == Some(RenderMode::LivePreview)),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuSourceMode).to_string(),
            crate::app::actions::SetRenderMode(RenderMode::Source),
        )
        .checked(window.cur_render_mode == Some(RenderMode::Source)),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuNextTab).to_string(),
            crate::app::actions::NextTab,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuPreviousTab).to_string(),
            crate::app::actions::PrevTab,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::ActionZoomIn).to_string(),
            crate::app::actions::ZoomIn,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::ActionZoomOut).to_string(),
            crate::app::actions::ZoomOut,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::ActionResetZoom).to_string(),
            crate::app::actions::ResetZoom,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuFpsCounter).to_string(),
            crate::app::actions::ToggleFpsDisplay,
        )
        .checked(is_fps_visible),
        gpui::MenuItem::action(
            cx.t(TextKey::MessageHistoryTitle).to_string(),
            crate::app::actions::OpenMessageHistory,
        ),
    ]);

    let theme_items: Vec<gpui::MenuItem> = theme_names
        .into_iter()
        .map(|name| {
            let is_selected = name == saved_theme;
            gpui::MenuItem::action(name.clone(), crate::app::actions::SelectTheme(name))
                .checked(is_selected)
        })
        .collect();
    let theme_menu = gpui::Menu::new(cx.t(TextKey::MenuTheme).to_string()).items(theme_items);

    let window_menu = gpui::Menu::new(cx.t(TextKey::MenuWindow).to_string()).items(vec![
        gpui::MenuItem::action(
            cx.t(TextKey::MenuMinimize).to_string(),
            crate::app::actions::MinimizeWindow,
        ),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuZoom).to_string(),
            crate::app::actions::ZoomWindow,
        ),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action(
            cx.t(TextKey::MenuToggleFullScreen).to_string(),
            crate::app::actions::ToggleFullScreen,
        ),
    ]);

    vec![
        inviscid_menu,
        file_menu,
        edit_menu,
        view_menu,
        theme_menu,
        window_menu,
    ]
}

/// Synchronizes the platform native menu bar for the given window state snapshot.
///
/// Memoized against the last installed state because `gpui_platform_macos 0.3.0`'s `set_menus`
/// appends to `menu_actions` without clearing prior entries. Returns `true` if the menu bar was
/// rebuilt.
pub fn sync_native_menus_with_window_state(window: NativeMenuWindowSnapshot, cx: &mut App) -> bool {
    let state = capture_native_menu_state(window, cx);
    let matches_cache = cx
        .try_global::<NativeMenuCache>()
        .and_then(|cache| cache.0.as_ref())
        == Some(&state);
    if matches_cache && cx.get_menus().is_some() {
        return false;
    }

    let menus = build_native_menus(window, cx);
    cx.set_menus(menus);
    cx.set_global(NativeMenuCache(Some(state)));
    true
}

/// Synchronizes the platform native menu bar (e.g. the macOS top menu bar) with the active
/// locale, keymap, theme, and the most recently recorded window state snapshot.
pub fn sync_native_menus(cx: &mut App) {
    let window = cx
        .try_global::<NativeMenuCache>()
        .and_then(|cache| cache.0.as_ref())
        .map(|state| state.window)
        .unwrap_or_default();
    sync_native_menus_with_window_state(window, cx);
}

fn render_file_dropdown(can_export: bool, cx: &mut App) -> impl IntoElement {
    let item = |id: &'static str,
                selector: &'static str,
                key: TextKey,
                action_id: &'static str,
                action: Box<dyn Action>,
                disabled: bool,
                cx: &mut App| {
        let label = cx.t(key).to_string();
        MenuItem::new(id, label)
            .debug_selector(selector)
            .shortcut(display_keystroke_for(action_id, cx))
            .disabled(disabled)
            .on_click(move |_, window, cx| {
                window.dispatch_action(action.boxed_clone(), cx);
            })
            .into_any_element()
    };

    let plugin_exporters = cx
        .try_global::<crate::plugins::PluginManager>()
        .map(|pm| pm.exporters())
        .unwrap_or_default();
    let plugin_importers = cx
        .try_global::<crate::plugins::PluginManager>()
        .map(|pm| pm.importers())
        .unwrap_or_default();

    let mut items = vec![
        item(
            "menu_new_tab",
            "menu_item_New Tab",
            TextKey::MenuNewTab,
            "NewTab",
            NewTab.boxed_clone(),
            false,
            cx,
        ),
        item(
            "menu_new_window",
            "menu_item_New Window",
            TextKey::MenuNewWindow,
            "NewWindow",
            NewWindow.boxed_clone(),
            false,
            cx,
        ),
        item(
            "menu_open_file",
            "menu_item_Open File...",
            TextKey::MenuOpenFile,
            "OpenFile",
            OpenFile.boxed_clone(),
            false,
            cx,
        ),
        item(
            "menu_open_folder",
            "menu_item_Open Folder...",
            TextKey::MenuOpenFolder,
            "OpenFolder",
            OpenFolder.boxed_clone(),
            false,
            cx,
        ),
    ];
    for importer in plugin_importers {
        let label = cx.tf(
            TextKey::MenuImportPluginFormat,
            &[("format", importer.label.as_str())],
        );
        let id = SharedString::from(format!("menu_plugin_import_{}", importer.full_id));
        let selector = SharedString::from(format!("menu_item_plugin_import_{}", importer.full_id));
        let full_id = importer.full_id;
        items.push(
            MenuItem::new(ElementId::Name(id), label)
                .debug_selector(selector)
                .on_click(move |_, window, cx| {
                    window.dispatch_action(
                        crate::app::actions::RunImporter(full_id.clone()).boxed_clone(),
                        cx,
                    );
                })
                .into_any_element(),
        );
    }
    items.extend([
        item(
            "menu_save",
            "menu_item_Save",
            TextKey::MenuSave,
            "SaveFile",
            SaveFile.boxed_clone(),
            false,
            cx,
        ),
        item(
            "menu_save_as",
            "menu_item_Save As...",
            TextKey::MenuSaveAs,
            "SaveFileAs",
            SaveFileAs.boxed_clone(),
            false,
            cx,
        ),
        render_menu_separator(cx).into_any_element(),
        item(
            "menu_export_html",
            "menu_item_Export as HTML...",
            TextKey::MenuExportHtml,
            "ExportHtml",
            ExportHtml.boxed_clone(),
            !can_export,
            cx,
        ),
        item(
            "menu_export_pdf",
            "menu_item_Export as PDF...",
            TextKey::MenuExportPdf,
            "ExportPdf",
            ExportPdf.boxed_clone(),
            !can_export,
            cx,
        ),
    ]);
    for exporter in plugin_exporters {
        let label = cx.tf(
            TextKey::MenuExportPluginFormat,
            &[("format", exporter.label.as_str())],
        );
        let id = SharedString::from(format!("menu_plugin_export_{}", exporter.full_id));
        let selector = SharedString::from(format!("menu_item_plugin_export_{}", exporter.full_id));
        let full_id = exporter.full_id;
        items.push(
            MenuItem::new(ElementId::Name(id), label)
                .debug_selector(selector)
                .disabled(!can_export)
                .on_click(move |_, window, cx| {
                    window.dispatch_action(
                        crate::app::actions::RunExporter(full_id.clone()).boxed_clone(),
                        cx,
                    );
                })
                .into_any_element(),
        );
    }
    items.extend([
        render_menu_separator(cx).into_any_element(),
        item(
            "menu_close_tab",
            "menu_item_Close Tab",
            TextKey::MenuCloseTab,
            "CloseTab",
            CloseTab.boxed_clone(),
            false,
            cx,
        ),
        item(
            "menu_close_workspace",
            "menu_item_Close Workspace",
            TextKey::MenuCloseWorkspace,
            "CloseWorkspace",
            CloseWorkspace.boxed_clone(),
            false,
            cx,
        ),
    ]);

    render_menu_dropdown(280.0, items, cx)
}

fn render_edit_dropdown(
    editor: Option<FocusHandle>,
    can_run_plugin_commands: bool,
    cx: &mut App,
) -> impl IntoElement {
    // Edit actions belong to the focused editor (see `editor::keymap`), so they are dispatched at
    // its handle instead of going through an app-level handler that guesses the active tab.
    let item = |id: &'static str,
                selector: &'static str,
                key: TextKey,
                action_id: &'static str,
                action: Box<dyn Action>,
                cx: &mut App| {
        let editor = editor.clone();
        let label = cx.t(key).to_string();
        render_menu_item(
            id,
            selector,
            label,
            display_keystroke_for(action_id, cx),
            move |_, window, cx| {
                if let Some(editor) = &editor {
                    editor.dispatch_action(action.as_ref(), window, cx);
                }
            },
        )
        .into_any_element()
    };

    let plugin_commands = cx
        .try_global::<crate::plugins::PluginManager>()
        .map(|pm| pm.commands())
        .unwrap_or_default();
    let has_editable_editor = editor.is_some() && can_run_plugin_commands;

    let mut items = vec![
        item(
            "menu_undo",
            "menu_item_Undo",
            TextKey::MenuUndo,
            "UndoAction",
            UndoAction.boxed_clone(),
            cx,
        ),
        item(
            "menu_redo",
            "menu_item_Redo",
            TextKey::MenuRedo,
            "RedoAction",
            RedoAction.boxed_clone(),
            cx,
        ),
        render_menu_separator(cx).into_any_element(),
        item(
            "menu_cut",
            "menu_item_Cut",
            TextKey::MenuCut,
            "CutAction",
            CutAction.boxed_clone(),
            cx,
        ),
        item(
            "menu_copy",
            "menu_item_Copy",
            TextKey::MenuCopy,
            "CopyAction",
            CopyAction.boxed_clone(),
            cx,
        ),
        item(
            "menu_paste",
            "menu_item_Paste",
            TextKey::MenuPaste,
            "PasteAction",
            PasteAction.boxed_clone(),
            cx,
        ),
        render_menu_separator(cx).into_any_element(),
        item(
            "menu_select_all",
            "menu_item_Select All",
            TextKey::MenuSelectAll,
            "SelectAll",
            SelectAll.boxed_clone(),
            cx,
        ),
        render_menu_separator(cx).into_any_element(),
        item(
            "menu_find",
            "menu_item_Find",
            TextKey::MenuFind,
            "FindInDocument",
            FindInDocument.boxed_clone(),
            cx,
        ),
        item(
            "menu_replace",
            "menu_item_Replace",
            TextKey::MenuReplace,
            "ReplaceInDocument",
            ReplaceInDocument.boxed_clone(),
            cx,
        ),
        item(
            "menu_find_in_files",
            "menu_item_Find in Files",
            TextKey::MenuFindInFiles,
            "FindInWorkspace",
            FindInWorkspace.boxed_clone(),
            cx,
        ),
        item(
            "menu_find_next",
            "menu_item_Find Next",
            TextKey::MenuFindNext,
            "FindNext",
            FindNext.boxed_clone(),
            cx,
        ),
        item(
            "menu_find_previous",
            "menu_item_Find Previous",
            TextKey::MenuFindPrevious,
            "FindPrevious",
            FindPrevious.boxed_clone(),
            cx,
        ),
    ];
    if !plugin_commands.is_empty() {
        items.push(render_menu_separator(cx).into_any_element());
        for cmd in plugin_commands {
            let id = SharedString::from(format!("menu_plugin_cmd_{}", cmd.full_id));
            let selector = SharedString::from(format!("menu_item_plugin_cmd_{}", cmd.full_id));
            let full_id = cmd.full_id;
            items.push(
                MenuItem::new(ElementId::Name(id), cmd.label)
                    .debug_selector(selector)
                    .disabled(!has_editable_editor)
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(
                            crate::app::actions::RunPluginCommand(full_id.clone()).boxed_clone(),
                            cx,
                        );
                    })
                    .into_any_element(),
            );
        }
    }

    render_menu_dropdown(240.0, items, cx)
}

fn render_view_dropdown(view_state: Option<ViewMenuState>, cx: &mut App) -> impl IntoElement {
    let cur_render_mode = view_state
        .map(|s| s.cur_render_mode)
        .unwrap_or(RenderMode::LivePreview);
    let is_sidebar_visible = view_state.map(|s| s.is_sidebar_visible).unwrap_or(true);
    let is_fps_visible = view_state.map(|s| s.is_fps_visible).unwrap_or(false);

    let sidebar_label = cx.t(TextKey::MenuSidebar).to_string();
    let live_preview_label = cx.t(TextKey::MenuLivePreview).to_string();
    let source_mode_label = cx.t(TextKey::MenuSourceMode).to_string();
    let next_tab_label = cx.t(TextKey::MenuNextTab).to_string();
    let prev_tab_label = cx.t(TextKey::MenuPreviousTab).to_string();
    let fps_counter_label = cx.t(TextKey::MenuFpsCounter).to_string();
    let zoom_in_label = cx.t(TextKey::ActionZoomIn).to_string();
    let zoom_out_label = cx.t(TextKey::ActionZoomOut).to_string();
    let reset_zoom_label = cx.t(TextKey::ActionResetZoom).to_string();
    let message_history_label = cx.t(TextKey::MessageHistoryTitle).to_string();

    let items = vec![
        render_menu_item(
            "menu_command_palette",
            "menu_item_Command Palette",
            cx.t(TextKey::MenuCommandPalette).to_string(),
            display_keystroke_for("OpenCommandPalette", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::OpenCommandPalette.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_separator(cx).into_any_element(),
        render_menu_selectable_item(
            "menu_sidebar",
            "menu_item_Sidebar",
            sidebar_label,
            display_keystroke_for("ToggleSidebar", cx),
            is_sidebar_visible,
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::ToggleSidebar.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_separator(cx).into_any_element(),
        render_menu_selectable_item(
            "menu_live_preview",
            "menu_item_Live Preview",
            live_preview_label,
            "",
            cur_render_mode == RenderMode::LivePreview,
            |_, window, cx| {
                window.dispatch_action(
                    crate::app::actions::SetRenderMode(RenderMode::LivePreview).boxed_clone(),
                    cx,
                );
            },
        )
        .into_any_element(),
        render_menu_selectable_item(
            "menu_source_mode",
            "menu_item_Source Mode",
            source_mode_label,
            "",
            cur_render_mode == RenderMode::Source,
            |_, window, cx| {
                window.dispatch_action(
                    crate::app::actions::SetRenderMode(RenderMode::Source).boxed_clone(),
                    cx,
                );
            },
        )
        .into_any_element(),
        render_menu_separator(cx).into_any_element(),
        render_menu_item(
            "menu_next_tab",
            "menu_item_Next Tab",
            next_tab_label,
            display_keystroke_for("NextTab", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::NextTab.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_item(
            "menu_previous_tab",
            "menu_item_Previous Tab",
            prev_tab_label,
            display_keystroke_for("PrevTab", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::PrevTab.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_separator(cx).into_any_element(),
        render_menu_item(
            "menu_zoom_in",
            "menu_item_Zoom In",
            zoom_in_label,
            display_keystroke_for("ZoomIn", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::ZoomIn.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_item(
            "menu_zoom_out",
            "menu_item_Zoom Out",
            zoom_out_label,
            display_keystroke_for("ZoomOut", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::ZoomOut.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_item(
            "menu_reset_zoom",
            "menu_item_Reset Zoom",
            reset_zoom_label,
            display_keystroke_for("ResetZoom", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::ResetZoom.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_separator(cx).into_any_element(),
        render_menu_selectable_item(
            "menu_fps_counter",
            "menu_item_FPS Counter",
            fps_counter_label,
            display_keystroke_for("ToggleFpsDisplay", cx),
            is_fps_visible,
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::ToggleFpsDisplay.boxed_clone(), cx);
            },
        )
        .into_any_element(),
        render_menu_item(
            "menu_message_history",
            "menu_item_Message History",
            message_history_label,
            "",
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::OpenMessageHistory.boxed_clone(), cx);
            },
        )
        .into_any_element(),
    ];

    render_menu_dropdown(240.0, items, cx)
}

fn render_theme_dropdown(cx: &mut App) -> impl IntoElement {
    let theme_names = cx.global::<ThemeManager>().list_themes().to_vec();
    let saved_theme_name = cx.global::<AppConfig>().theme.clone();

    let items = theme_names
        .iter()
        .map(|name| {
            let is_selected = name == &saved_theme_name;
            let name_for_hover = name.clone();
            let name_for_click = name.clone();
            render_theme_item(
                name,
                is_selected,
                move |is_hovered, _, cx| {
                    if *is_hovered {
                        crate::app::commands::preview_theme_global(&name_for_hover, cx);
                    }
                },
                move |_, window, cx| {
                    crate::app::commands::switch_theme_global(&name_for_click, cx);
                    window.dispatch_action(crate::app::actions::CloseMenu.boxed_clone(), cx);
                },
            )
            .into_any_element()
        })
        .collect();

    render_menu_dropdown(180.0, items, cx)
}

pub fn render_workspace_dropdown(
    current_root_dir: Option<&Path>,
    on_select: impl Fn(&WorkspaceState, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);
    let theme = cx.global::<ThemeManager>().theme();
    let config = cx.global::<AppConfig>();
    let collocated_mode = config.collocated_mode;
    let recent_workspaces = config.session.recent_workspaces.clone();

    let recent_header = cx.t(TextKey::MenuRecentWorkspaces).to_string();
    let no_recent_label = cx.t(TextKey::MenuNoRecentWorkspaces).to_string();
    let clear_recent_label = cx.t(TextKey::MenuClearRecentWorkspaces).to_string();
    let open_folder_label = cx.t(TextKey::MenuOpenFolder).to_string();
    let open_file_label = cx.t(TextKey::MenuOpenFile).to_string();

    let mut items = Vec::new();

    items.push(
        div()
            .px(Spacing::SM)
            .py(Spacing::XS)
            .text_size(FontSize::CAPTION)
            .font_weight(FontWeight::BOLD)
            .text_color(theme.text_muted)
            .child(recent_header)
            .into_any_element(),
    );

    let valid_recent: Vec<_> = recent_workspaces
        .into_iter()
        .filter(|ws_state| ws_state.has_existing_workspace_root())
        .collect();

    if valid_recent.is_empty() {
        items.push(
            div()
                .debug_selector(|| "recent_ws_empty".into())
                .px(Spacing::MDS)
                .py(Spacing::SMD)
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(no_recent_label)
                .into_any_element(),
        );
    } else {
        for (i, ws_state) in valid_recent.iter().enumerate() {
            let ws_name = if let Some(root) = &ws_state.root_dir
                && let Some(name) = root.file_name().and_then(|n| n.to_str())
                && !name.is_empty()
            {
                name.to_string()
            } else {
                crate::app::workspace::try_extract_workspace_name_from_paths(
                    [
                        ws_state.active_file.as_deref(),
                        ws_state.open_files.first().map(|p| p.as_path()),
                    ],
                    collocated_mode,
                )
                .unwrap_or_else(|| {
                    let idx_str = (i + 1).to_string();
                    cx.tf(TextKey::MenuWorkspaceFallback, &[("index", &idx_str)])
                })
            };

            let subtitle = ws_state
                .root_dir
                .as_ref()
                .or(ws_state.active_file.as_ref())
                .or(ws_state.open_files.first())
                .and_then(|p| p.to_str());

            let Some(root_dir) = ws_state.root_dir.clone() else {
                continue;
            };
            let is_active =
                current_root_dir.is_some() && ws_state.root_dir.as_deref() == current_root_dir;
            let ws_for_select = ws_state.clone();
            let ws_for_item = ws_state.clone();
            let on_select = on_select.clone();

            items.push(
                render_workspace_item(
                    i,
                    &root_dir,
                    ws_for_item,
                    &ws_name,
                    subtitle,
                    is_active,
                    move |_, window, cx| {
                        on_select(&ws_for_select, window, cx);
                    },
                    cx,
                )
                .into_any_element(),
            );
        }

        items.push(render_menu_separator(cx).into_any_element());
        items.push(
            render_menu_item(
                "menu_clear_recent_workspaces",
                "menu_item_Clear Recent Workspaces",
                clear_recent_label,
                "",
                |_, window, cx| {
                    window.dispatch_action(
                        crate::app::actions::ClearRecentWorkspaces.boxed_clone(),
                        cx,
                    );
                },
            )
            .into_any_element(),
        );
    }

    items.push(render_menu_separator(cx).into_any_element());

    items.push(
        render_menu_item(
            "menu_ws_open_folder",
            "menu_item_Open Folder...",
            open_folder_label,
            display_keystroke_for("OpenFolder", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::OpenFolder.boxed_clone(), cx);
            },
        )
        .into_any_element(),
    );

    items.push(
        render_menu_item(
            "menu_ws_open_file",
            "menu_item_Open File...",
            open_file_label,
            display_keystroke_for("OpenFile", cx),
            |_, window, cx| {
                window.dispatch_action(crate::app::actions::OpenFile.boxed_clone(), cx);
            },
        )
        .into_any_element(),
    );

    render_menu_dropdown(320.0, items, cx)
}

#[allow(clippy::too_many_arguments)]
fn render_workspace_item(
    index: usize,
    root_dir: &Path,
    ws_state: WorkspaceState,
    title: &str,
    subtitle: Option<&str>,
    is_active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> impl IntoElement {
    let theme = cx.global::<ThemeManager>().theme();
    let title_str = title.to_string();
    let subtitle_str = subtitle.map(|s| s.to_string());
    let root_key = root_dir.to_string_lossy();
    let row_id = SharedString::from(format!("recent_ws_{root_key}"));
    let open_btn_id = SharedString::from(format!("recent_ws_open_new_window_{root_key}"));
    let remove_btn_id = SharedString::from(format!("recent_ws_remove_{root_key}"));
    let group_name = SharedString::from(format!("recent_ws_row_{index}"));
    let root_dir_for_remove = root_dir.to_path_buf();

    let open_new_window_tooltip = cx.t(TextKey::MenuOpenInNewWindow).to_string();
    let remove_ws_tooltip = cx.t(TextKey::MenuRemoveFromRecentWorkspaces).to_string();

    div()
        .id(ElementId::Name(row_id))
        .debug_selector(move || format!("recent_ws_{index}"))
        .group(group_name.clone())
        .w_full()
        .px(Spacing::MDS)
        .py(px(5.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(Spacing::SM)
        .rounded(Radius::SM)
        .cursor_pointer()
        .hover(|s| s.bg(theme.btn_hover))
        .active(|s| s.bg(theme.btn_active))
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(Spacing::SM)
                .child(
                    Icon::new(IconName::Folder)
                        .size(IconSize::Small)
                        .color(if is_active {
                            theme.text_accent
                        } else {
                            theme.text_muted
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(FontSize::SM)
                                .text_color(if is_active {
                                    theme.text_accent
                                } else {
                                    theme.text_primary
                                })
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .child(title_str),
                        )
                        .children(subtitle_str.map(|sub| {
                            div()
                                .truncate()
                                .text_size(FontSize::CAPTION)
                                .text_color(theme.text_muted)
                                .child(sub)
                        })),
                ),
        )
        .child(
            div()
                .relative()
                .flex_none()
                .w(px(46.0))
                .h(px(22.0))
                .flex()
                .items_center()
                .justify_end()
                .when(is_active, |this| {
                    this.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_end()
                            .group_hover(group_name.clone(), |s| s.opacity(0.0))
                            .child(
                                Icon::new(IconName::Check)
                                    .size(IconSize::Small)
                                    .color(theme.text_accent),
                            ),
                    )
                })
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(Spacing::XXS)
                        .opacity(0.0)
                        .group_hover(group_name, |s| s.opacity(1.0))
                        .child(
                            IconButton::new(open_btn_id, IconName::ExternalLink)
                                .size(px(22.0))
                                .icon_size(IconSize::XSmall)
                                .hover_bg(theme.text_primary.opacity(0.12))
                                .active_bg(theme.text_primary.opacity(0.18))
                                .tooltip(open_new_window_tooltip)
                                .debug_selector(format!("recent_ws_open_new_window_{index}"))
                                .stop_propagation(true)
                                .on_click(move |_, window, cx| {
                                    window.dispatch_action(
                                        OpenWorkspaceInNewWindow(ws_state.clone()).boxed_clone(),
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            IconButton::new(remove_btn_id, IconName::Close)
                                .size(px(22.0))
                                .icon_size(IconSize::Indicator)
                                .hover_color(theme.text_danger)
                                .hover_bg(theme.text_danger.opacity(0.15))
                                .active_bg(theme.text_danger.opacity(0.24))
                                .tooltip(remove_ws_tooltip)
                                .debug_selector(format!("recent_ws_remove_{index}"))
                                .stop_propagation(true)
                                .on_click(move |_, window, cx| {
                                    window.dispatch_action(
                                        RemoveRecentWorkspace(root_dir_for_remove.clone())
                                            .boxed_clone(),
                                        cx,
                                    );
                                }),
                        ),
                ),
        )
}
