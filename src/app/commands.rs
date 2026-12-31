use gpui::*;
use std::path::{Path, PathBuf};

use crate::app::actions::OpenWorkspaceMatch;
use crate::app::{ActiveMenu, InviscidWindow, SidebarView};
use crate::buffer::{LineSource, SourceSnapshot};
use crate::config::{AppConfig, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, WindowLayoutState};
use crate::editor::{Editor, RenderMode};
use crate::export::{ExportOptions, export_html_to_path, export_pdf_to_path};
use crate::i18n::{ActiveLocale, TextKey};
use crate::theme::{Theme, ThemeManager};

pub fn main_window_options(
    display_id: Option<DisplayId>,
    window_bounds: WindowBounds,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(window_bounds),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some("Inviscid".into()),
            appears_transparent: true,
            traffic_light_position: Some(crate::ui::WindowTitleBar::traffic_light_position()),
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        is_movable: true,
        focus: false,
        show: false,
        ..Default::default()
    }
}

pub fn sync_workspace_state_to_config(
    workspace: &Entity<crate::app::workspace::Workspace>,
    window_bounds: Option<WindowLayoutState>,
    cx: &mut App,
) -> bool {
    if !cx.has_global::<AppConfig>() || !workspace.read(cx).persists_session() {
        return false;
    }
    let mut config = cx.global::<AppConfig>().clone();
    workspace
        .read(cx)
        .sync_workspace_state_with_window(&mut config, window_bounds, cx);
    cx.set_global(config);
    true
}

pub fn sync_workspace_in_memory(app: &InviscidWindow, cx: &mut App) -> bool {
    sync_workspace_state_to_config(app.workspace(), app.cached_window_bounds().cloned(), cx)
}

pub fn sync_workspace_to_global(app: &InviscidWindow, cx: &mut Context<InviscidWindow>) {
    if sync_workspace_in_memory(app, cx) {
        cx.global::<AppConfig>()
            .persist_session_async(cx.background_executor());
    }
}

pub fn sync_workspace_to_global_sync(app: &InviscidWindow, cx: &mut Context<InviscidWindow>) {
    if sync_workspace_in_memory(app, cx) {
        cx.global::<AppConfig>().save_session();
    }
}

pub fn new_tab(app: &mut InviscidWindow, window: &mut Window, cx: &mut Context<InviscidWindow>) {
    app.workspace().update(cx, |ws, cx| {
        ws.new_tab(cx);
        ws.focus_active_editor(window, cx);
    });
    app.close_menu(cx);
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn close_active_tab(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.close_active_tab(cx);
        ws.focus_active_editor(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn close_workspace(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.close_workspace(cx);
        ws.focus_active_editor(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

/// Clears the recent-workspaces list.
///
/// Unlike the commands above this does not call `sync_workspace_to_global`, which would
/// immediately re-add the currently open workspace. `AppConfig::clear_recent_workspaces`
/// persists `state.toml` itself.
pub fn clear_recent_workspaces(cx: &mut App) {
    let mut config_to_save = None;
    cx.update_global::<AppConfig, _>(|config, _cx| {
        config.clear_recent_workspaces();
        config_to_save = Some(config.clone());
    });
    if let Some(cfg) = config_to_save {
        cfg.persist_session_async(cx.background_executor());
    }
}

/// Removes a single workspace directory from the recent-workspaces list without closing any window.
///
/// Unlike workspace-mutating commands, this does not call `sync_workspace_to_global`, so removing
/// the currently open workspace will not immediately re-add it.
pub fn remove_recent_workspace(root_dir: &Path, cx: &mut App) {
    let mut config_to_save = None;
    cx.update_global::<AppConfig, _>(|config, _cx| {
        if config.remove_recent_workspace(root_dir) {
            config_to_save = Some(config.clone());
        }
    });
    if let Some(cfg) = config_to_save {
        cfg.persist_session_async(cx.background_executor());
        cx.refresh_windows();
    }
}

pub fn next_tab(app: &mut InviscidWindow, window: &mut Window, cx: &mut Context<InviscidWindow>) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.next_tab(cx);
        ws.focus_active_editor(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn prev_tab(app: &mut InviscidWindow, window: &mut Window, cx: &mut Context<InviscidWindow>) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.prev_tab(cx);
        ws.focus_active_editor(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn open_file(app: &mut InviscidWindow, path: PathBuf, cx: &mut Context<InviscidWindow>) {
    app.workspace().update(cx, |ws, cx| ws.open_file(path, cx));
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn open_file_prompt(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    let md_filter = cx.t(TextKey::DialogFilterMarkdown).to_string();
    let all_filter = cx.t(TextKey::DialogFilterAll).to_string();
    app.defer_after_menu_close(cx, move |_, cx| {
        cx.spawn(async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter(&md_filter, &["md", "markdown", "txt"])
                .add_filter(&all_filter, &["*"])
                .pick_file()
                .await;

            if let Some(file) = file {
                let path = file.path().to_path_buf();
                this.update(cx, |app, cx| {
                    open_file(app, path, cx);
                })
                .ok();
            }
        })
        .detach();
    });
}

pub fn open_folder(app: &mut InviscidWindow, path: PathBuf, cx: &mut Context<InviscidWindow>) {
    app.workspace()
        .update(cx, |ws, cx| ws.open_folder(path, cx));
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn open_folder_prompt(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    app.defer_after_menu_close(cx, |_, cx| {
        cx.spawn(async move |this, cx| {
            let folder = rfd::AsyncFileDialog::new().pick_folder().await;

            if let Some(folder) = folder {
                let path = folder.path().to_path_buf();
                this.update(cx, |app, cx| {
                    open_folder(app, path, cx);
                })
                .ok();
            }
        })
        .detach();
    });
}

pub fn save_file(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    app.close_menu(cx);
    let active_editor = match app.workspace().read(cx).active_editor() {
        Some(editor) => editor.clone(),
        None => return,
    };
    let needs_save_as = active_editor.read(cx).file_path().is_none();

    if needs_save_as {
        save_file_as_prompt(app, cx);
    } else {
        let saved_name = active_editor.read(cx).title();
        cx.spawn(async move |this, cx| {
            let task_res = active_editor.update(cx, |editor, cx| editor.save_file_async(cx));
            match task_res {
                Ok(task) => {
                    if let Err(e) = task.await {
                        crate::notifications::error(
                            "editor",
                            format!("Failed to save file: {}", e),
                        );
                    } else {
                        let _ = this.update(cx, |app, cx| {
                            crate::notifications::info(
                                "editor",
                                cx.tf(TextKey::ToastFileSaved, &[("name", saved_name.as_str())]),
                            );
                            sync_workspace_to_global(app, cx);
                            cx.notify();
                        });
                    }
                }
                Err(e) => {
                    crate::notifications::error(
                        "editor",
                        format!("Editor entity unavailable: {}", e),
                    );
                }
            }
        })
        .detach();
    }
}

pub fn save_file_as_prompt(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    if app.workspace().read(cx).active_editor().is_none() {
        app.close_menu(cx);
        return;
    }

    let md_filter = cx.t(TextKey::DialogFilterMarkdown).to_string();
    app.defer_after_menu_close(cx, move |_, cx| {
        cx.spawn(async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter(&md_filter, &["md"])
                .set_file_name("document.md")
                .save_file()
                .await;

            if let Some(file) = file {
                let raw_path = file.path().to_path_buf();
                let state = this.read_with(cx, |app, cx| {
                    let editor = app.workspace().read(cx).active_editor().cloned();
                    let collocated_mode = cx
                        .try_global::<AppConfig>()
                        .is_some_and(|cfg| cfg.collocated_mode);
                    (editor, collocated_mode)
                });
                if let Ok((Some(editor), collocated_mode)) = state {
                    let path = if collocated_mode && !crate::fs::is_collocated_index_path(&raw_path)
                    {
                        let bundle_dir = match (raw_path.parent(), raw_path.file_stem()) {
                            (Some(parent), Some(stem)) if !stem.is_empty() => parent.join(stem),
                            _ => raw_path.with_extension(""),
                        };
                        if let Err(e) = std::fs::create_dir_all(&bundle_dir) {
                            crate::notifications::error(
                                "editor",
                                format!(
                                    "Failed to create bundle directory {}: {}",
                                    bundle_dir.display(),
                                    e
                                ),
                            );
                            return;
                        }
                        bundle_dir.join(crate::fs::COLLOCATED_INDEX_FILE)
                    } else {
                        raw_path
                    };
                    let task =
                        editor.update(cx, |editor, cx| editor.save_file_as_async(path.clone(), cx));
                    if let Err(e) = task.await {
                        crate::notifications::error(
                            "editor",
                            format!("Failed to save file as {:?}: {}", path, e),
                        );
                    } else {
                        let saved_name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("document.md")
                            .to_string();
                        let _ = this.update(cx, |app, cx| {
                            crate::notifications::info(
                                "editor",
                                cx.tf(TextKey::ToastFileSaved, &[("name", saved_name.as_str())]),
                            );
                            app.workspace().update(cx, |ws, cx| ws.refresh_panels(cx));
                            sync_workspace_to_global(app, cx);
                            cx.notify();
                        });
                    }
                }
            }
        })
        .detach();
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportTargetKind {
    Html,
    Pdf,
}

impl ExportTargetKind {
    fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
        }
    }

    fn file_filter(self, cx: &App) -> (String, &'static [&'static str]) {
        match self {
            Self::Html => (
                cx.t(TextKey::DialogFilterHtml).to_string(),
                &["html", "htm"],
            ),
            Self::Pdf => (cx.t(TextKey::DialogFilterPdf).to_string(), &["pdf"]),
        }
    }
}

/// Snapshot and metadata prepared on the UI thread for background document export.
#[derive(Clone)]
pub struct PreparedExport {
    pub kind: ExportTargetKind,
    pub snapshot: SourceSnapshot,
    pub doc_path: Option<PathBuf>,
    pub title: String,
    pub default_file_name: String,
    pub initial_dir: Option<PathBuf>,
    pub theme: Theme,
}

/// Returns true when `editor` holds a ready, editable document that can be exported.
fn can_export_editor(editor: &Editor) -> bool {
    editor.can_edit()
}

/// Returns true when `app`'s active tab is an exportable document editor.
pub fn can_export_active_document(app: &InviscidWindow, cx: &App) -> bool {
    app.workspace()
        .read(cx)
        .active_editor()
        .is_some_and(|editor| can_export_editor(editor.read(cx)))
}

/// Captures export metadata and a buffer snapshot for the active editor, if exportable.
pub fn prepare_active_export(
    app: &InviscidWindow,
    kind: ExportTargetKind,
    cx: &App,
) -> Option<PreparedExport> {
    let ws = app.workspace().read(cx);
    let editor = ws.active_editor()?;
    let ed = editor.read(cx);
    if !can_export_editor(ed) {
        return None;
    }

    let doc_path = ed.file_path_buf();
    let collocated_mode = cx
        .try_global::<AppConfig>()
        .is_some_and(|cfg| cfg.collocated_mode);
    let stem = doc_path
        .as_deref()
        .and_then(|p| {
            if collocated_mode
                && let Some(bundle_dir) = crate::fs::collocated_bundle_dir_within(p, ws.root_dir())
            {
                bundle_dir.file_name()
            } else {
                p.file_stem()
            }
        })
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Untitled".to_string());
    let title = stem.clone();
    let default_file_name = format!("{stem}.{}", kind.extension());
    let initial_dir = doc_path
        .as_deref()
        .and_then(|p| crate::fs::resolve_document_parent_dir(p, collocated_mode, ws.root_dir()))
        .map(Path::to_path_buf)
        .or_else(|| ws.root_dir().map(Path::to_path_buf));

    Some(PreparedExport {
        kind,
        snapshot: ed.buffer().source_snapshot(),
        doc_path,
        title,
        default_file_name,
        initial_dir,
        theme: cx.global::<ThemeManager>().theme().clone(),
    })
}

pub fn export_html_prompt(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    export_active_document_prompt(app, ExportTargetKind::Html, cx);
}

pub fn export_pdf_prompt(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    export_active_document_prompt(app, ExportTargetKind::Pdf, cx);
}

/// Dispatches a built-in or plugin exporter by ID (`builtin:html`, `builtin:pdf`, or `plugin:<p>:<e>`).
pub fn export_by_id_prompt(
    app: &mut InviscidWindow,
    exporter_id: String,
    cx: &mut Context<InviscidWindow>,
) {
    if exporter_id == crate::export::BUILTIN_HTML_EXPORTER_ID {
        export_html_prompt(app, cx);
        return;
    }
    if exporter_id == crate::export::BUILTIN_PDF_EXPORTER_ID {
        export_pdf_prompt(app, cx);
        return;
    }
    if !can_export_active_document(app, cx) {
        app.close_menu(cx);
        return;
    }

    app.defer_after_menu_close(cx, move |app, cx| {
        let Some(plugin_manager) = cx.try_global::<crate::plugins::PluginManager>().cloned() else {
            return;
        };
        let Some(entry) = plugin_manager.exporter_by_id(&exporter_id) else {
            crate::notifications::error("export", format!("Unknown exporter '{exporter_id}'"));
            return;
        };

        let ws = app.workspace().read(cx);
        let Some(editor) = ws.active_editor() else {
            return;
        };
        let ed = editor.read(cx);
        if !can_export_editor(ed) {
            return;
        }

        let doc_path = ed.file_path_buf();
        let workspace_root = ws.root_dir().map(Path::to_path_buf);
        let collocated_mode = cx
            .try_global::<AppConfig>()
            .is_some_and(|cfg| cfg.collocated_mode);
        let stem = doc_path
            .as_deref()
            .and_then(|p| {
                if collocated_mode
                    && let Some(bundle_dir) =
                        crate::fs::collocated_bundle_dir_within(p, ws.root_dir())
                {
                    bundle_dir.file_name()
                } else {
                    p.file_stem()
                }
            })
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "Untitled".to_string());
        let primary_ext = entry
            .extensions
            .first()
            .map(String::as_str)
            .unwrap_or("out");
        let default_file_name = format!("{stem}.{primary_ext}");
        let initial_dir = doc_path
            .as_deref()
            .and_then(|p| crate::fs::resolve_document_parent_dir(p, collocated_mode, ws.root_dir()))
            .map(Path::to_path_buf)
            .or_else(|| workspace_root.clone());
        let snapshot = ed.buffer().source_snapshot();
        let filter_label = entry
            .filter_name
            .clone()
            .unwrap_or_else(|| entry.label.clone());
        let extensions = entry.extensions.clone();
        let full_id = entry.full_id.clone();

        cx.spawn(async move |_this, cx| {
            let resolved_dir = match initial_dir {
                Some(dir) => {
                    cx.background_executor()
                        .spawn(async move { dir.is_dir().then_some(dir) })
                        .await
                }
                None => None,
            };

            let ext_refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
            let mut dialog = rfd::AsyncFileDialog::new();
            if let Some(dir) = resolved_dir.as_deref() {
                dialog = dialog.set_directory(dir);
            }
            dialog = dialog
                .add_filter(&filter_label, &ext_refs)
                .set_file_name(&default_file_name);

            let Some(file) = dialog.save_file().await else {
                return;
            };
            let target_path = file.path().to_path_buf();
            let exported_name = target_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| target_path.display().to_string());

            cx.update(|cx| {
                crate::notifications::info(
                    "export",
                    cx.tf(
                        TextKey::ToastExportStarted,
                        &[("name", exported_name.as_str())],
                    ),
                );
            });

            let request = crate::plugins::PluginExportRequest {
                snapshot,
                title: stem,
                doc_path,
                collocated_mode,
                workspace_root,
                target_path,
                cancel: None,
            };
            let result = cx
                .background_executor()
                .spawn(async move { plugin_manager.execute_exporter(&full_id, &request) })
                .await;

            match result {
                Ok(plugin_message) => {
                    cx.update(|cx| {
                        let msg = plugin_message.unwrap_or_else(|| {
                            cx.tf(
                                TextKey::ToastExportSucceeded,
                                &[("name", exported_name.as_str())],
                            )
                        });
                        crate::notifications::info("export", msg);
                    });
                }
                Err(err) => {
                    crate::notifications::error("export", format!("Export failed: {err:#}"));
                }
            }
        })
        .detach();
    });
}

/// Runs a plugin command against the active document or selection on a background thread.
/// Opens a declarative form modal when the command defines manifest `form` fields or returns
/// a two-phase `prompt`. Skips buffer mutation if the editor revision changed while running.
pub fn run_plugin_command(
    app: &mut InviscidWindow,
    command_id: String,
    cx: &mut Context<InviscidWindow>,
) {
    let Some(plugin_manager) = cx.try_global::<crate::plugins::PluginManager>().cloned() else {
        app.close_menu(cx);
        return;
    };
    let Some(entry) = plugin_manager.command_by_id(&command_id) else {
        app.close_menu(cx);
        crate::notifications::error("plugins", format!("Unknown plugin command '{command_id}'"));
        return;
    };

    app.close_menu(cx);
    if !can_export_active_document(app, cx) {
        return;
    }

    if !entry.form.is_empty() {
        let spec = crate::plugins::FormSpec {
            title: entry.label.clone(),
            description: None,
            submit_label: None,
            fields: entry.form.clone(),
        };
        app.open_plugin_form_modal(
            spec,
            move |values, app, cx| {
                execute_plugin_command_step(
                    app,
                    plugin_manager,
                    command_id,
                    Some(values),
                    None,
                    0,
                    cx,
                );
            },
            cx,
        );
    } else {
        execute_plugin_command_step(app, plugin_manager, command_id, None, None, 0, cx);
    }
}

const MAX_PLUGIN_PROMPT_DEPTH: u8 = 5;

fn execute_plugin_command_step(
    app: &mut InviscidWindow,
    plugin_manager: crate::plugins::PluginManager,
    full_id: String,
    form_values: Option<serde_json::Value>,
    prompt_state: Option<serde_json::Value>,
    depth: u8,
    cx: &mut Context<InviscidWindow>,
) {
    let ws = app.workspace().read(cx);
    let Some(editor) = ws.active_editor().cloned() else {
        return;
    };
    let ed = editor.read(cx);
    if !can_export_editor(ed) {
        return;
    }

    let captured_revision = ed.buffer().revision();
    let selection = ed.buffer().selection();
    let selection_range = selection.range();
    let selected_text = if selection.is_empty() {
        None
    } else {
        ed.buffer().selected_text()
    };
    let doc_path = ed.file_path_buf();
    let workspace_root = ws.root_dir().map(Path::to_path_buf);
    let collocated_mode = cx
        .try_global::<AppConfig>()
        .is_some_and(|cfg| cfg.collocated_mode);
    let title = ed.title();
    let document_text = crate::plugins::snapshot_to_string(&ed.buffer().source_snapshot());

    let request = crate::plugins::PluginCommandRequest {
        document_text,
        selected_text,
        title,
        doc_path,
        collocated_mode,
        workspace_root,
        form_values,
        prompt_state,
        cancel: None,
    };
    let mgr_for_call = plugin_manager.clone();
    let cmd_id_for_call = full_id.clone();

    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { mgr_for_call.execute_command(&cmd_id_for_call, &request) })
            .await;

        match result {
            Ok(outcome) => {
                if let Some(prompt_spec) = outcome.prompt {
                    if depth >= MAX_PLUGIN_PROMPT_DEPTH {
                        cx.update(|_| {
                            crate::notifications::warn(
                                "plugins",
                                "Plugin prompt exceeded maximum continuation depth.",
                            );
                        });
                        return;
                    }
                    let next_state = outcome.prompt_state;
                    let _ = this.update(cx, |app, cx| {
                        app.open_plugin_form_modal(
                            prompt_spec,
                            move |values, app, cx| {
                                execute_plugin_command_step(
                                    app,
                                    plugin_manager,
                                    full_id,
                                    Some(values),
                                    next_state,
                                    depth + 1,
                                    cx,
                                );
                            },
                            cx,
                        );
                    });
                    return;
                }
                cx.update(|cx| {
                    if outcome.replace_document.is_some() || outcome.replace_selection.is_some() {
                        editor.update(cx, |ed, cx| {
                            if !ed.can_edit() || ed.buffer().revision() != captured_revision {
                                crate::notifications::warn(
                                    "plugins",
                                    "Skipped applying plugin command result because the document changed while running.",
                                );
                                return;
                            }
                            if let Some(new_doc) = outcome.replace_document.clone() {
                                ed.perform_edit(cx, |ed| {
                                    let last_line_idx = ed.buffer().line_count().saturating_sub(1);
                                    let last_line = crate::buffer::SourceLine::new(last_line_idx);
                                    let end = crate::buffer::Position::new(
                                        last_line,
                                        ed.buffer().line_len(last_line),
                                    );
                                    let doc_start = crate::buffer::Position::new(
                                        crate::buffer::SourceLine::new(0),
                                        0,
                                    );
                                    ed.buffer_mut().replace_range((doc_start, end), &new_doc);
                                });
                            } else if let Some(new_sel) = outcome.replace_selection.clone() {
                                ed.perform_edit(cx, |ed| {
                                    ed.buffer_mut().replace_range(selection_range, &new_sel);
                                });
                            }
                        });
                    }
                    if let Some(msg) = outcome.message {
                        crate::notifications::info("plugins", msg);
                    }
                });
            }
            Err(err) => {
                cx.update(|cx| {
                    let err_text = format!("{err:#}");
                    crate::notifications::error(
                        "plugins",
                        cx.tf(
                            TextKey::ToastPluginCommandFailed,
                            &[("error", err_text.as_str())],
                        ),
                    );
                });
            }
        }
    })
    .detach();
}

/// Prompts for a source file and imports it into a new untitled Markdown tab using a plugin importer.
pub fn import_by_id_prompt(
    app: &mut InviscidWindow,
    importer_id: String,
    cx: &mut Context<InviscidWindow>,
) {
    app.defer_after_menu_close(cx, move |_app, cx| {
        let Some(plugin_manager) = cx.try_global::<crate::plugins::PluginManager>().cloned() else {
            return;
        };
        let Some(entry) = plugin_manager.importer_by_id(&importer_id) else {
            crate::notifications::error("plugins", format!("Unknown importer '{importer_id}'"));
            return;
        };
        let filter_label = entry
            .filter_name
            .clone()
            .unwrap_or_else(|| entry.label.clone());
        let extensions = entry.extensions.clone();
        let full_id = entry.full_id.clone();

        cx.spawn(async move |this, cx| {
            let ext_refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter(&filter_label, &ext_refs)
                .pick_file()
                .await
            else {
                return;
            };
            let source_path = file.path().to_path_buf();
            let source_name = source_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| source_path.display().to_string());
            let req = crate::plugins::PluginImportRequest {
                source_path,
                cancel: None,
            };
            let result = cx
                .background_executor()
                .spawn(async move { plugin_manager.execute_importer(&full_id, &req) })
                .await;

            match result {
                Ok(imported) => {
                    let _ = this.update(cx, |app, cx| {
                        app.workspace().update(cx, |ws, cx| {
                            ws.open_imported_markdown(imported.title, imported.markdown, cx);
                        });
                        sync_workspace_to_global(app, cx);
                        let msg = imported.message.unwrap_or_else(|| {
                            cx.tf(
                                TextKey::ToastImportSucceeded,
                                &[("name", source_name.as_str())],
                            )
                        });
                        crate::notifications::info("plugins", msg);
                        cx.notify();
                    });
                }
                Err(err) => {
                    cx.update(|cx| {
                        let err_text = format!("{err:#}");
                        crate::notifications::error(
                            "plugins",
                            cx.tf(TextKey::ToastImportFailed, &[("error", err_text.as_str())]),
                        );
                    });
                }
            }
        })
        .detach();
    });
}

/// Re-scans configured plugin directories, refreshes menus, and reports the loaded plugin count.
pub fn reload_plugins(cx: &mut App) {
    let Some(plugin_manager) = cx.try_global::<crate::plugins::PluginManager>().cloned() else {
        return;
    };
    let config = cx.try_global::<AppConfig>().cloned().unwrap_or_default();
    let count = plugin_manager.reload(&config);
    crate::app::sync_native_menus(cx);
    cx.refresh_windows();
    let count_str = count.to_string();
    crate::notifications::info(
        "plugins",
        cx.tf(
            TextKey::ToastPluginsReloaded,
            &[("count", count_str.as_str())],
        ),
    );
}

fn export_active_document_prompt(
    app: &mut InviscidWindow,
    kind: ExportTargetKind,
    cx: &mut Context<InviscidWindow>,
) {
    if !can_export_active_document(app, cx) {
        app.close_menu(cx);
        return;
    }

    app.defer_after_menu_close(cx, move |app, cx| {
        let Some(prepared) = prepare_active_export(app, kind, cx) else {
            return;
        };
        let (filter_label, extensions) = prepared.kind.file_filter(cx);

        cx.spawn(async move |_this, cx| {
            let resolved_dir = match prepared.initial_dir {
                Some(dir) => {
                    cx.background_executor()
                        .spawn(async move { dir.is_dir().then_some(dir) })
                        .await
                }
                None => None,
            };

            let mut dialog = rfd::AsyncFileDialog::new();
            if let Some(dir) = resolved_dir.as_deref() {
                dialog = dialog.set_directory(dir);
            }
            dialog = dialog
                .add_filter(&filter_label, extensions)
                .set_file_name(&prepared.default_file_name);

            let Some(file) = dialog.save_file().await else {
                return;
            };
            let target_path = file.path().to_path_buf();
            let exported_name = target_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| target_path.display().to_string());
            let result = cx
                .background_executor()
                .spawn(async move {
                    let options = ExportOptions {
                        title: &prepared.title,
                        doc_path: prepared.doc_path.as_deref(),
                        theme: &prepared.theme,
                    };
                    match prepared.kind {
                        ExportTargetKind::Html => {
                            export_html_to_path(&prepared.snapshot, &options, &target_path)
                        }
                        ExportTargetKind::Pdf => {
                            export_pdf_to_path(&prepared.snapshot, &options, &target_path)
                        }
                    }
                })
                .await;

            match result {
                Ok(()) => {
                    let _ = cx.update(|cx| {
                        crate::notifications::info(
                            "export",
                            cx.tf(
                                TextKey::ToastExportSucceeded,
                                &[("name", exported_name.as_str())],
                            ),
                        );
                    });
                }
                Err(err) => {
                    crate::notifications::error("export", format!("Export failed: {err:#}"));
                }
            }
        })
        .detach();
    });
}

pub fn reload_file(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    let Some(editor) = app.workspace().read(cx).active_editor().cloned() else {
        return;
    };
    let name = editor.read(cx).title();
    match editor.update(cx, |editor, cx| editor.reload_file(cx)) {
        Ok(()) => {
            crate::notifications::info(
                "editor",
                cx.tf(TextKey::ToastFileReloaded, &[("name", name.as_str())]),
            );
        }
        Err(error) => {
            crate::notifications::error("editor", format!("Failed to reload file: {}", error));
        }
    }
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn keep_local_changes(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    let Some(editor) = app.workspace().read(cx).active_editor().cloned() else {
        return;
    };
    editor.update(cx, |editor, cx| editor.keep_local_changes(cx));
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub(crate) fn focus_and_activate_window(
    app: &Entity<InviscidWindow>,
    window: &mut Window,
    cx: &mut App,
) {
    let focus_handle = app.focus_handle(cx);
    window.focus(&focus_handle, cx);
    window.activate_window();
}

pub fn new_window(cx: &mut App) {
    let (display_id, window_bounds) = cx
        .try_global::<AppConfig>()
        .cloned()
        .map(|cfg| cfg.resolve_new_window_bounds(cx))
        .unwrap_or_else(|| WindowLayoutState::default_window_bounds(cx));

    cx.open_window(
        main_window_options(display_id, window_bounds),
        |window, cx| {
            let app = cx.new(InviscidWindow::new);
            focus_and_activate_window(&app, window, cx);
            app
        },
    )
    .detach();
}

pub fn open_workspace_in_new_window(state: crate::config::WorkspaceState, cx: &mut App) {
    let (display_id, window_bounds) = cx
        .try_global::<AppConfig>()
        .cloned()
        .map(|cfg| cfg.resolve_new_window_bounds(cx))
        .unwrap_or_else(|| WindowLayoutState::default_window_bounds(cx));

    cx.open_window(
        main_window_options(display_id, window_bounds),
        move |window, cx| {
            let app = cx.new(|cx| InviscidWindow::new_from_workspace(&state, cx));
            let workspace = app.read(cx).workspace().clone();
            let wb = WindowLayoutState::from_window(window, cx);
            if sync_workspace_state_to_config(&workspace, wb, cx) {
                cx.global::<AppConfig>()
                    .persist_session_async(cx.background_executor());
            }
            focus_and_activate_window(&app, window, cx);
            app
        },
    )
    .detach();
}

fn centered_child_window_bounds(width: Pixels, height: Pixels, cx: &mut App) -> Bounds<Pixels> {
    if let Some(active_window) = cx.active_window()
        && let Ok(active_bounds) = active_window.update(cx, |_, window, _| window.bounds())
    {
        let x = active_bounds.origin.x + (active_bounds.size.width - width) / 2.0;
        let y = active_bounds.origin.y + (active_bounds.size.height - height) / 2.0;
        Bounds::new(point(x.max(px(0.0)), y.max(px(0.0))), size(width, height))
    } else {
        Bounds::centered(None, size(width, height), cx)
    }
}

fn open_singleton_window<S, V>(
    cx: &mut App,
    slot: fn(&mut S) -> &mut Option<WindowHandle<V>>,
    opening: fn(&mut S) -> &mut bool,
    window_size: Size<Pixels>,
    options: impl FnOnce(Bounds<Pixels>) -> WindowOptions,
    build: impl FnOnce(&mut Context<V>) -> V + 'static,
) where
    S: gpui::Global + Default,
    V: gpui::Render + gpui::Focusable + 'static,
{
    let state = cx.default_global::<S>();
    if *opening(state) {
        return;
    }

    let existing_handle = *slot(state);
    if let Some(handle) = existing_handle {
        let activated = handle
            .update(cx, |view, window, cx| {
                window.activate_window();
                let focus_handle = view.focus_handle(cx);
                window.focus(&focus_handle, cx);
            })
            .is_ok();
        if activated {
            return;
        }
        *slot(cx.default_global::<S>()) = None;
    }

    let bounds = centered_child_window_bounds(window_size.width, window_size.height, cx);
    let open_window = cx.open_window(options(bounds), move |window, cx| {
        let view = cx.new(build);
        let focus_handle = view.read(cx).focus_handle(cx);
        window.focus(&focus_handle, cx);
        window.activate_window();
        view
    });
    *opening(cx.default_global::<S>()) = true;
    cx.spawn(async move |cx| {
        let result = open_window.await;
        let _ = cx.update(|cx| {
            let state = cx.default_global::<S>();
            *opening(state) = false;
            if let Ok(handle) = result {
                *slot(state) = Some(handle);
            }
        });
    })
    .detach();
}

#[derive(Default)]
pub struct SettingsWindowState {
    pub handle: Option<WindowHandle<crate::app::settings::SettingsWindow>>,
    pub opening: bool,
}

impl gpui::Global for SettingsWindowState {}

pub fn settings_window_options(title: String, bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: Some(crate::ui::WindowTitleBar::traffic_light_position()),
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(600.0), px(400.0))),
        is_movable: true,
        focus: false,
        show: false,
        ..Default::default()
    }
}

pub fn open_settings_window(cx: &mut App) {
    let settings_title = cx.t(TextKey::SettingsTitle).to_string();
    open_singleton_window::<SettingsWindowState, crate::app::settings::SettingsWindow>(
        cx,
        |state| &mut state.handle,
        |state| &mut state.opening,
        size(px(800.0), px(560.0)),
        move |bounds| settings_window_options(settings_title, bounds),
        crate::app::settings::SettingsWindow::new,
    );
}

#[derive(Default)]
pub struct AboutWindowState {
    pub handle: Option<WindowHandle<crate::app::about::AboutWindow>>,
    pub opening: bool,
}

impl gpui::Global for AboutWindowState {}

pub fn open_about_window(cx: &mut App) {
    open_singleton_window::<AboutWindowState, crate::app::about::AboutWindow>(
        cx,
        |state| &mut state.handle,
        |state| &mut state.opening,
        size(px(360.0), px(360.0)),
        |bounds| WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            window_min_size: Some(size(px(340.0), px(320.0))),
            is_movable: true,
            focus: false,
            show: false,
            ..Default::default()
        },
        crate::app::about::AboutWindow::new,
    );
}

#[derive(Default)]
pub struct MessageHistoryWindowState {
    pub handle: Option<WindowHandle<crate::app::message_history::MessageHistoryWindow>>,
    pub opening: bool,
}

impl gpui::Global for MessageHistoryWindowState {}

pub fn open_message_history_window(cx: &mut App) {
    let title = cx.t(TextKey::MessageHistoryTitle).to_string();
    open_singleton_window::<
        MessageHistoryWindowState,
        crate::app::message_history::MessageHistoryWindow,
    >(
        cx,
        |state| &mut state.handle,
        |state| &mut state.opening,
        size(px(680.0), px(460.0)),
        move |bounds| WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: Some(crate::ui::WindowTitleBar::traffic_light_position()),
            }),
            window_decorations: Some(WindowDecorations::Client),
            window_min_size: Some(size(px(460.0), px(320.0))),
            is_movable: true,
            focus: false,
            show: false,
            ..Default::default()
        },
        crate::app::message_history::MessageHistoryWindow::new,
    );
}

pub fn open_menu(app: &mut InviscidWindow, menu: ActiveMenu, cx: &mut Context<InviscidWindow>) {
    app.set_active_menu(Some(menu), cx);
}

pub fn toggle_menu(app: &mut InviscidWindow, menu: ActiveMenu, cx: &mut Context<InviscidWindow>) {
    app.toggle_menu(menu, cx);
}

pub fn close_menu(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    app.close_menu(cx);
}

pub fn set_render_mode(
    app: &mut InviscidWindow,
    mode: RenderMode,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    if let Some(editor) = app.workspace().read(cx).active_editor().cloned() {
        editor.update(cx, |editor, cx| {
            editor.set_render_mode(mode, cx);
        });
        cx.notify();
    }
}

pub fn toggle_render_mode(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    let mode = app
        .workspace()
        .read(cx)
        .active_editor()
        .map(|e| e.read(cx).render_mode);
    if let Some(mode) = mode {
        let next_mode = if mode == RenderMode::LivePreview {
            RenderMode::Source
        } else {
            RenderMode::LivePreview
        };
        set_render_mode(app, next_mode, cx);
    }
}

pub fn toggle_sidebar(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.toggle_sidebar_view(SidebarView::Files, window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn toggle_search_view(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.toggle_sidebar_view(SidebarView::Search, window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn toggle_outline_view(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.toggle_outline_panel(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn toggle_plugins_view(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.toggle_sidebar_view(SidebarView::Plugins, window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn open_plugin_panel(
    app: &mut InviscidWindow,
    panel_id: String,
    _window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.open_plugin_panel(panel_id, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn open_command_palette(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.open_command_palette(window, cx);
}

pub fn toggle_fps_display(app: &mut InviscidWindow, cx: &mut Context<InviscidWindow>) {
    app.close_menu(cx);
    let mut cfg = cx.try_global::<AppConfig>().cloned().unwrap_or_default();
    cfg.show_fps = !cfg.show_fps;
    cfg.persist_preferences_async(cx.background_executor());
    cx.set_global(cfg);
    crate::app::sync_native_menus(cx);
    cx.refresh_windows();
    cx.notify();
}

pub fn adjust_editor_zoom(
    app: &mut InviscidWindow,
    direction: Option<bool>,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    if AppConfig::adjust_editor_font_size(cx, direction).is_some() {
        cx.refresh_windows();
        cx.notify();
    }
}

pub fn open_workspace_search(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.open_workspace_search(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn open_workspace_match(
    app: &mut InviscidWindow,
    action: &OpenWorkspaceMatch,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        ws.open_file_at(action.path.clone(), action.position, cx);
        ws.focus_active_editor(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn close_search_panel(
    app: &mut InviscidWindow,
    window: &mut Window,
    cx: &mut Context<InviscidWindow>,
) {
    app.close_menu(cx);
    app.workspace().update(cx, |ws, cx| {
        if ws.is_workspace_search_active() {
            ws.close_active_tab(cx);
        }
        ws.set_sidebar_visible(false, cx);
        ws.focus_active_editor(window, cx);
    });
    sync_workspace_to_global(app, cx);
    cx.notify();
}

pub fn switch_theme_global(name: &str, cx: &mut App) {
    if cx.has_global::<ThemeManager>() && cx.has_global::<AppConfig>() {
        cx.update_global::<ThemeManager, _>(|manager, _cx| {
            manager.switch_to(name);
        });
        cx.update_global::<AppConfig, _>(|config, _cx| {
            config.theme = name.to_string();
        });
        cx.global::<AppConfig>()
            .persist_preferences_async(cx.background_executor());
        crate::app::sync_native_menus(cx);
        cx.refresh_windows();
    }
}

pub fn preview_theme_global(name: &str, cx: &mut App) {
    if cx.has_global::<ThemeManager>() {
        let changed = cx.update_global::<ThemeManager, _>(|manager, _cx| manager.preview(name));
        if changed {
            cx.refresh_windows();
        }
    }
}

pub fn cancel_theme_preview_global(cx: &mut App) {
    if cx.has_global::<ThemeManager>() && cx.has_global::<AppConfig>() {
        let saved_theme = cx.global::<AppConfig>().theme.clone();
        let changed = cx
            .update_global::<ThemeManager, _>(|manager, _cx| manager.cancel_preview(&saved_theme));
        if changed {
            cx.refresh_windows();
        }
    }
}

pub fn quit(cx: &mut App) {
    crate::app::lifecycle::request_graceful_quit(cx, |cx| cx.quit());
}

pub fn check_for_updates(cx: &mut App) {
    let Some(mgr) = cx.try_global::<crate::updater::UpdateManager>().cloned() else {
        return;
    };
    let (source, skipped_version) = cx
        .try_global::<AppConfig>()
        .map(|cfg| {
            (
                cfg.update_source,
                cfg.session.skipped_update_version.clone(),
            )
        })
        .unwrap_or_default();
    if source == crate::updater::UpdateSource::Disabled {
        mgr.mark_manual_failure(cx.t(TextKey::UpdateSourceDisabledError).to_string());
        cx.refresh_windows();
        return;
    }
    mgr.start_check(source, skipped_version, true);
}

pub fn download_available_update(cx: &mut App) {
    if let Some(mgr) = cx.try_global::<crate::updater::UpdateManager>() {
        mgr.start_download();
    }
}

pub fn skip_available_update(cx: &mut App) {
    let skipped = cx
        .try_global::<crate::updater::UpdateManager>()
        .and_then(|mgr| mgr.skip_version());
    if let Some(version) = skipped
        && cx.has_global::<AppConfig>()
    {
        let mut cfg_to_save = None;
        cx.update_global::<AppConfig, _>(|cfg, _| {
            cfg.session.skipped_update_version = Some(version);
            cfg_to_save = Some(cfg.clone());
        });
        if let Some(cfg) = cfg_to_save {
            cfg.persist_session_async(cx.background_executor());
        }
        cx.refresh_windows();
    }
}

pub fn open_update_release_notes(url: &str) {
    crate::platform::open_url_in_browser(url);
}

pub fn install_staged_update(cx: &mut App) {
    crate::app::lifecycle::request_graceful_quit(cx, |cx| {
        let Some(mgr) = cx.try_global::<crate::updater::UpdateManager>().cloned() else {
            return;
        };
        let Some(staged) = mgr.take_staged_for_apply() else {
            return;
        };
        match crate::updater::apply_staged_update(&staged) {
            Ok(outcome) => {
                crate::app::single_instance::release(cx);
                match crate::updater::relaunch_updated_app(&outcome.relaunch_path) {
                    Ok(()) => cx.quit(),
                    Err(err) => {
                        mgr.mark_apply_failed(format!("Failed to relaunch updated app: {err}"));
                        cx.refresh_windows();
                    }
                }
            }
            Err(err) => {
                mgr.mark_apply_failed(err.to_string());
                cx.refresh_windows();
            }
        }
    });
}

pub fn start_update_event_pump(cx: &mut App) {
    use futures::StreamExt;
    let Some(mgr) = cx.try_global::<crate::updater::UpdateManager>().cloned() else {
        return;
    };
    let mut rx = mgr.subscribe();
    let mut last_reported_failure: Option<String> = None;
    let mut last_reported_up_to_date_epoch: Option<u64> = None;

    cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            let status = mgr.status();

            let _ = cx.update(|cx| {
                match &status {
                    crate::updater::UpdateStatus::Failed { message, .. } => {
                        if last_reported_failure.as_deref() != Some(message.as_str()) {
                            last_reported_failure = Some(message.clone());
                            crate::notifications::error(
                                "updater",
                                cx.tf(TextKey::ToastUpdateFailed, &[("error", message.as_str())]),
                            );
                        }
                    }
                    crate::updater::UpdateStatus::UpToDate {
                        checked_at_epoch,
                        manual: true,
                    } => {
                        last_reported_failure = None;
                        if last_reported_up_to_date_epoch != Some(*checked_at_epoch) {
                            last_reported_up_to_date_epoch = Some(*checked_at_epoch);
                            crate::notifications::info(
                                "updater",
                                cx.t(TextKey::ToastUpdateUpToDate).to_string(),
                            );
                        }
                    }
                    _ => {
                        last_reported_failure = None;
                    }
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

pub fn schedule_startup_update_check(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(4))
            .await;

        let _ = cx.update(|cx| {
            let Some(cfg) = cx.try_global::<AppConfig>() else {
                return;
            };
            if !cfg.auto_check_updates
                || cfg.update_source == crate::updater::UpdateSource::Disabled
            {
                return;
            }
            let Some(mgr) = cx.try_global::<crate::updater::UpdateManager>() else {
                return;
            };
            mgr.start_check(
                cfg.update_source,
                cfg.session.skipped_update_version.clone(),
                false,
            );
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn menu_disables_export_items_while_editor_is_loading(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let config = AppConfig::default();
            cx.set_global(ThemeManager::from_config(&config));
            crate::app::actions::bind_default_bindings(cx);
            cx.set_global(config);
        });
        let (app, cx) = cx.add_window_view(|_, cx| InviscidWindow::new(cx));
        cx.update(|_, cx| {
            let workspace = app.read(cx).workspace().clone();
            workspace.update(cx, |workspace, cx| workspace.new_tab(cx));
            let editor = workspace.read(cx).active_editor().unwrap().clone();
            editor.update(cx, |editor, cx| {
                editor.begin_loading("loading.md".into(), cx)
            });
            app.update(cx, |app, cx| {
                app.set_active_menu(Some(ActiveMenu::File), cx);
            });
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let win = app.read(cx);
            assert!(!can_export_active_document(win, cx));
            assert!(prepare_active_export(win, ExportTargetKind::Html, cx).is_none());
            assert!(prepare_active_export(win, ExportTargetKind::Pdf, cx).is_none());
        });

        for selector in ["menu_item_Export as HTML...", "menu_item_Export as PDF..."] {
            let pos = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(pos, Modifiers::default());
            cx.run_until_parked();
            assert_eq!(
                cx.update(|_, cx| app.read(cx).active_menu()),
                Some(ActiveMenu::File),
                "{selector} must remain disabled while loading"
            );
        }
    }

    #[test]
    fn settings_window_options_centers_macos_traffic_lights() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(560.0)));
        let options = settings_window_options("Settings".to_string(), bounds);
        assert_eq!(
            options.titlebar.unwrap().traffic_light_position,
            Some(crate::ui::WindowTitleBar::traffic_light_position())
        );
    }

    #[gpui::test]
    fn export_actions_unavailable_while_editor_is_loading(cx: &mut TestAppContext) {
        use crate::app::actions::{ExportHtml, ExportPdf};

        cx.update(|cx| {
            let config = AppConfig::default();
            cx.set_global(ThemeManager::from_config(&config));
            crate::app::actions::bind_default_bindings(cx);
            cx.set_global(config);
        });
        let (app, cx) = cx.add_window_view(|_, cx| InviscidWindow::new(cx));
        cx.update(|_, cx| {
            let workspace = app.read(cx).workspace().clone();
            workspace.update(cx, |workspace, cx| workspace.new_tab(cx));
            let editor = workspace.read(cx).active_editor().unwrap().clone();
            editor.update(cx, |editor, cx| {
                editor.begin_loading("loading.md".into(), cx)
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!window.is_action_available(&ExportHtml, cx));
            assert!(!window.is_action_available(&ExportPdf, cx));
        });
    }
}
