use crate::app::actions::defs::*;
use crate::app::{InviscidWindow, commands};
use gpui::prelude::*;
use gpui::{Context, Div};

/// Registers global action handlers so window-independent app commands remain reachable when a
/// secondary window is focused or when no `InviscidWindow` is open (e.g. macOS background state).
///
/// Window-level listeners registered via [`attach_app_actions`] run first during bubble dispatch
/// and stop propagation by default, so an active `InviscidWindow` still runs its own menu-closing
/// wrapper without double-firing the global handler.
pub fn register_global_actions(cx: &mut gpui::App) {
    cx.on_action(|_: &Quit, cx| commands::quit(cx));
    cx.on_action(|_: &NewWindow, cx| commands::new_window(cx));
    cx.on_action(|_: &OpenAbout, cx| commands::open_about_window(cx));
    cx.on_action(|_: &CheckForUpdates, cx| commands::check_for_updates(cx));
    cx.on_action(|_: &OpenSettings, cx| commands::open_settings_window(cx));
    cx.on_action(|_: &ReloadPlugins, cx| commands::reload_plugins(cx));
    cx.on_action(|_: &OpenMessageHistory, cx| commands::open_message_history_window(cx));
    cx.on_action(|action: &SelectTheme, cx| commands::switch_theme_global(&action.0, cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
}

/// Attaches standard window chrome actions (minimize, zoom, fullscreen) to a window root element.
///
/// Kept on individual windows rather than global handlers so AppKit's `validateMenuItem:` disables
/// them automatically when no window is open.
pub fn attach_window_chrome_actions<E: InteractiveElement>(el: E) -> E {
    el.on_action(|_: &MinimizeWindow, window, _| window.minimize_window())
        .on_action(|_: &ZoomWindow, window, _| window.zoom_window())
        .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
}

/// Binds every app-level action on the root element.
///
/// They all stay on the root because the keymap binds them with the app-wide key context: an
/// action registered deeper (on the `Workspace` or `TitleBar` element) would silently stop
/// working whenever focus sits outside that subtree. Edit actions are the exception. They
/// belong to the focused editor and are bound there (`editor::keymap`) and on `InlineInput`.
///
/// `ExportHtml` and `ExportPdf` are only attached while `can_export` is true so AppKit's
/// `validateMenuItem:` (which queries `is_action_available`) reflects export eligibility in the
/// native menu bar.
pub fn attach_app_actions(div: Div, can_export: bool, cx: &mut Context<InviscidWindow>) -> Div {
    div.map(|div| attach_window_actions(div, cx))
        .map(|div| attach_workspace_actions(div, can_export, cx))
        .map(|div| attach_menu_actions(div, cx))
        .map(|div| attach_view_actions(div, cx))
}

fn attach_window_actions(div: Div, cx: &mut Context<InviscidWindow>) -> Div {
    attach_window_chrome_actions(div)
        .on_action(cx.listener(|this, _: &NewWindow, _, cx| {
            this.defer_after_menu_close(cx, |_this, cx| commands::new_window(cx));
        }))
        .on_action(
            cx.listener(|this, action: &OpenWorkspaceInNewWindow, _, cx| {
                let state = action.0.clone();
                this.defer_after_menu_close(cx, move |_this, cx| {
                    commands::open_workspace_in_new_window(state, cx);
                });
            }),
        )
        .on_action(cx.listener(|this, _: &OpenAbout, _, cx| {
            this.defer_after_menu_close(cx, |_this, cx| commands::open_about_window(cx));
        }))
        .on_action(cx.listener(|this, _: &CheckForUpdates, _, cx| {
            this.defer_after_menu_close(cx, |_this, cx| commands::check_for_updates(cx));
        }))
        .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
            this.defer_after_menu_close(cx, |_this, cx| commands::open_settings_window(cx));
        }))
        .on_action(cx.listener(|this, _: &ReloadPlugins, _, cx| {
            this.defer_after_menu_close(cx, |_this, cx| commands::reload_plugins(cx));
        }))
        .on_action(cx.listener(|this, _: &OpenMessageHistory, _, cx| {
            this.defer_after_menu_close(cx, |_this, cx| commands::open_message_history_window(cx));
        }))
        .on_action(cx.listener(|_, _: &Quit, _, cx| commands::quit(cx)))
}

fn attach_workspace_actions(div: Div, can_export: bool, cx: &mut Context<InviscidWindow>) -> Div {
    div.on_action(cx.listener(|this, _: &NewTab, window, cx| {
        commands::new_tab(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
        commands::close_active_tab(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &NextTab, window, cx| {
        commands::next_tab(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &PrevTab, window, cx| {
        commands::prev_tab(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &CloseWorkspace, window, cx| {
        commands::close_workspace(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &OpenFile, _, cx| commands::open_file_prompt(this, cx)))
    .on_action(cx.listener(|this, _: &OpenFolder, _, cx| commands::open_folder_prompt(this, cx)))
    .on_action(cx.listener(|this, action: &RunImporter, _, cx| {
        commands::import_by_id_prompt(this, action.0.clone(), cx);
    }))
    .on_action(cx.listener(|this, _: &SaveFile, _, cx| commands::save_file(this, cx)))
    .on_action(cx.listener(|this, _: &SaveFileAs, _, cx| commands::save_file_as_prompt(this, cx)))
    .when(can_export, |div| {
        div.on_action(
            cx.listener(|this, _: &ExportHtml, _, cx| commands::export_html_prompt(this, cx)),
        )
        .on_action(cx.listener(|this, _: &ExportPdf, _, cx| commands::export_pdf_prompt(this, cx)))
        .on_action(cx.listener(|this, action: &RunExporter, _, cx| {
            commands::export_by_id_prompt(this, action.0.clone(), cx);
        }))
        .on_action(cx.listener(|this, action: &RunPluginCommand, _, cx| {
            commands::run_plugin_command(this, action.0.clone(), cx);
        }))
    })
    .on_action(cx.listener(|this, _: &ReloadFile, _, cx| commands::reload_file(this, cx)))
    .on_action(cx.listener(|this, _: &KeepLocalChanges, _, cx| {
        commands::keep_local_changes(this, cx);
    }))
    .on_action(cx.listener(|this, _: &ClearRecentWorkspaces, _, cx| {
        this.close_menu(cx);
        commands::clear_recent_workspaces(cx);
    }))
    .on_action(cx.listener(|_this, action: &RemoveRecentWorkspace, _, cx| {
        commands::remove_recent_workspace(&action.0, cx);
    }))
    .on_action(cx.listener(|this, _: &FindInWorkspace, window, cx| {
        commands::open_workspace_search(this, window, cx);
    }))
    .on_action(
        cx.listener(|this, action: &OpenWorkspaceMatch, window, cx| {
            commands::open_workspace_match(this, action, window, cx);
        }),
    )
    .on_action(cx.listener(|this, _: &CloseSearchPanel, window, cx| {
        commands::close_search_panel(this, window, cx);
    }))
}

fn attach_menu_actions(div: Div, cx: &mut Context<InviscidWindow>) -> Div {
    div.on_action(
        cx.listener(|this, action: &ToggleMenu, _, cx| commands::toggle_menu(this, action.0, cx)),
    )
    .on_action(
        cx.listener(|this, action: &OpenMenu, _, cx| commands::open_menu(this, action.0, cx)),
    )
    .on_action(cx.listener(|this, _: &CloseMenu, _, cx| commands::close_menu(this, cx)))
    .on_action(cx.listener(|this, _: &DismissOverlay, _, cx| {
        if this.is_plugin_form_modal_open() {
            this.close_plugin_form_modal(cx);
        } else if this.is_command_palette_open() {
            this.close_command_palette(cx);
        } else if this.is_update_changelog_open() {
            this.close_update_changelog(cx);
        } else {
            commands::close_menu(this, cx);
        }
    }))
}

fn attach_view_actions(div: Div, cx: &mut Context<InviscidWindow>) -> Div {
    div.on_action(
        cx.listener(|this, _: &ToggleRenderMode, _, cx| commands::toggle_render_mode(this, cx)),
    )
    .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
        commands::toggle_sidebar(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ToggleSearchSidebar, window, cx| {
        commands::toggle_search_view(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ToggleOutlineSidebar, window, cx| {
        commands::toggle_outline_view(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &TogglePluginsSidebar, window, cx| {
        commands::toggle_plugins_view(this, window, cx);
    }))
    .on_action(cx.listener(|this, action: &OpenPluginPanel, window, cx| {
        commands::open_plugin_panel(this, action.0.clone(), window, cx);
    }))
    .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
        commands::open_command_palette(this, window, cx);
    }))
    .on_action(cx.listener(|this, action: &SetRenderMode, _, cx| {
        commands::set_render_mode(this, action.0, cx);
    }))
    .on_action(cx.listener(|this, _: &ToggleFpsDisplay, _, cx| {
        commands::toggle_fps_display(this, cx);
    }))
    .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
        commands::adjust_editor_zoom(this, Some(true), cx);
    }))
    .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
        commands::adjust_editor_zoom(this, Some(false), cx);
    }))
    .on_action(cx.listener(|this, _: &ResetZoom, _, cx| {
        commands::adjust_editor_zoom(this, None, cx);
    }))
}
