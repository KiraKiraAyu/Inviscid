use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{App, AppContext as _, Task, WindowHandle};

use crate::app::commands;
use crate::app::workspace::TabKind;
use crate::app::{InviscidWindow, Workspace};
use crate::config::{AppConfig, WindowLayoutState};

/// Parses a single platform open-URL string (such as a macOS LaunchServices
/// `file://` URL) or filesystem path into a [`PathBuf`].
///
/// Rejects non-`file` URI schemes (`http://`, `https://`, `mailto:`, etc.)
/// and macOS legacy process-serial-number arguments (`-psn_*`).
pub fn parse_open_url_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("-psn_") {
        return None;
    }

    if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "file://") {
        let without_fragment = rest.split(['?', '#']).next().unwrap_or("");
        let encoded_path = if without_fragment.starts_with('/') {
            without_fragment.to_string()
        } else if cfg!(windows) && is_windows_drive_path(without_fragment) {
            without_fragment.to_string()
        } else {
            let (authority, path_part) = without_fragment.split_once('/')?;
            if authority.eq_ignore_ascii_case("localhost") {
                format!("/{path_part}")
            } else if !authority.is_empty() {
                format!("//{authority}/{path_part}")
            } else {
                return None;
            }
        };

        let mut decoded = crate::http::percent_decode_utf8(&encoded_path)?;
        if cfg!(windows) && is_slash_prefixed_windows_drive(&decoded) {
            decoded.remove(0);
        }
        return (!decoded.is_empty()).then(|| PathBuf::from(decoded));
    }

    if has_non_file_uri_scheme(trimmed) {
        return None;
    }

    Some(PathBuf::from(trimmed))
}

/// Parses a batch of platform URLs into local filesystem paths.
pub fn parse_open_urls<I, S>(urls: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    urls.into_iter()
        .filter_map(|url| parse_open_url_path(url.as_ref()))
        .collect()
}

/// Extracts initial paths passed on the CLI (skipping `argv[0]` and ignoring
/// macOS `-psn_*` launch flags).
pub fn collect_cli_paths<I>(args: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = String>,
{
    args.into_iter()
        .skip(1)
        .filter_map(|arg| parse_open_url_path(&arg))
        .collect()
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn has_non_file_uri_scheme(s: &str) -> bool {
    if s.contains("://") {
        return true;
    }
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    // Single-letter prefixes like `C:\foo` are Windows drive letters, not URI schemes.
    scheme.len() > 1
        && !rest.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && scheme.as_bytes()[0].is_ascii_alphabetic()
}

fn is_slash_prefixed_windows_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':'
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

pub(crate) fn paths_equal(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn open_inviscid_windows(cx: &App) -> Vec<WindowHandle<InviscidWindow>> {
    cx.windows()
        .into_iter()
        .filter_map(|handle| handle.downcast::<InviscidWindow>())
        .collect()
}

fn resolve_window_bounds_for_open(
    has_initial_path: bool,
    cx: &mut App,
) -> (Option<gpui::DisplayId>, gpui::WindowBounds) {
    let has_existing_windows = !open_inviscid_windows(cx).is_empty();
    let config = cx.try_global::<AppConfig>().cloned();
    match config {
        Some(cfg) if has_existing_windows => cfg.resolve_new_window_bounds(cx),
        Some(cfg) => cfg.resolve_initial_window_bounds(has_initial_path, cx),
        None => WindowLayoutState::default_window_bounds(cx),
    }
}

#[derive(Default)]
struct ExternalOpenState {
    pending_paths: VecDeque<PathBuf>,
    processing_paths: bool,
    opening_initial: bool,
}

impl gpui::Global for ExternalOpenState {}

fn open_initial_window_task(cx: &mut App) -> Task<anyhow::Result<WindowHandle<InviscidWindow>>> {
    let (display_id, window_bounds) = resolve_window_bounds_for_open(false, cx);
    cx.open_window(
        commands::main_window_options(display_id, window_bounds),
        |window, cx| {
            let app = cx.new(|cx| InviscidWindow::open_initial(None, cx));
            commands::focus_and_activate_window(&app, window, cx);
            cx.activate(true);
            app
        },
    )
}

/// Opens the default initial window (restoring `last_workspace` when configured).
pub fn open_initial_window(cx: &mut App) {
    let state = cx.default_global::<ExternalOpenState>();
    if state.opening_initial {
        return;
    }
    state.opening_initial = true;
    let task = open_initial_window_task(cx);
    cx.spawn(async move |cx| {
        let _ = task.await;
        let _ = cx.update(|cx| {
            cx.default_global::<ExternalOpenState>().opening_initial = false;
        });
    })
    .detach();
}

fn open_path_in_new_window_task(
    path: PathBuf,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<InviscidWindow>>> {
    let (display_id, window_bounds) = resolve_window_bounds_for_open(true, cx);
    cx.open_window(
        commands::main_window_options(display_id, window_bounds),
        |window, cx| {
            let app = cx.new(|cx| InviscidWindow::new_with_file(path, cx));
            commands::focus_and_activate_window(&app, window, cx);
            cx.activate(true);
            app
        },
    )
}

/// Opens a file or folder directly in a new [`InviscidWindow`].
///
/// For single files, `Workspace::new(Some(path))` marks `persists_session = false`
/// so the temporary window does not overwrite `last_workspace`.
pub fn open_path_in_new_window(path: PathBuf, cx: &mut App) {
    open_path_in_new_window_task(path, cx).detach();
}

fn find_tab_for_path(ws: &Workspace, target_path: &Path, cx: &App) -> Option<usize> {
    ws.tabs().iter().position(|tab| {
        tab.kind == TabKind::Editor
            && tab
                .editor
                .read(cx)
                .file_path()
                .is_some_and(|p| paths_equal(p, target_path))
    })
}

/// Routes externally opened files/folders (Finder double-click, `open -a`, CLI args):
///
/// 1. Directories (non-collocated): activates an existing window rooted at that
///    directory, or opens a new workspace window for it.
/// 2. Files already open in a tab of an existing window: activates that window and
///    switches to the existing tab without duplicating it.
/// 3. Files inside an open workspace's `root_dir`: activates the most specific
///    matching workspace window and opens the file there.
/// 4. Files outside all open workspaces (Obsidian-style): opens an isolated tab in
///    the active (or most recent) window without changing its sidebar `root_dir`.
/// 5. No open window (cold start or all windows closed): opens a new temporary
///    window (`persists_session = false`) without restoring `last_workspace`.
pub fn open_external_paths(paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    let state = cx.default_global::<ExternalOpenState>();
    state.pending_paths.extend(paths);
    if state.processing_paths {
        return;
    }
    state.processing_paths = true;

    if let Some(mut task) = drain_external_open_queue_until_async(cx) {
        cx.spawn(async move |cx| {
            loop {
                let _ = task.await;
                let next = cx.update(drain_external_open_queue_until_async);
                match next {
                    Some(next_task) => task = next_task,
                    None => break,
                }
            }
        })
        .detach();
    }
}

fn drain_external_open_queue_until_async(
    cx: &mut App,
) -> Option<Task<anyhow::Result<WindowHandle<InviscidWindow>>>> {
    loop {
        let next_path = cx
            .default_global::<ExternalOpenState>()
            .pending_paths
            .pop_front();
        let Some(path) = next_path else {
            cx.default_global::<ExternalOpenState>().processing_paths = false;
            return None;
        };
        if let Some(task) = open_external_path(path, cx) {
            return Some(task);
        }
    }
}

fn open_external_path(
    path: PathBuf,
    cx: &mut App,
) -> Option<Task<anyhow::Result<WindowHandle<InviscidWindow>>>> {
    let collocated_mode = cx
        .try_global::<AppConfig>()
        .is_some_and(|cfg| cfg.collocated_mode);
    let collocated_index = if path.is_dir() && collocated_mode {
        crate::fs::find_collocated_index_file(&path)
    } else {
        None
    };

    if path.is_dir() && collocated_index.is_none() {
        for handle in open_inviscid_windows(cx) {
            let matches_root = handle
                .read(cx)
                .ok()
                .and_then(|app| app.workspace().read(cx).root_dir().map(Path::to_path_buf))
                .is_some_and(|root| paths_equal(&root, &path));
            if matches_root {
                let _ = handle.update(cx, |_app, window, _cx| {
                    window.activate_window();
                });
                cx.activate(true);
                return None;
            }
        }
        return Some(open_path_in_new_window_task(path, cx));
    }

    let target_file = collocated_index.as_deref().unwrap_or(path.as_path());
    let windows = open_inviscid_windows(cx);
    if windows.is_empty() {
        return Some(open_path_in_new_window_task(path, cx));
    }

    let active_handle = cx
        .active_window()
        .and_then(|handle| handle.downcast::<InviscidWindow>());

    // Priority 1: Already open in a tab of an existing window.
    for &handle in &windows {
        let existing_tab = handle
            .read(cx)
            .ok()
            .and_then(|app| find_tab_for_path(app.workspace().read(cx), target_file, cx));
        if let Some(tab_idx) = existing_tab {
            let _ = handle.update(cx, |app, window, cx| {
                app.workspace().update(cx, |ws, cx| {
                    ws.switch_tab(tab_idx, cx);
                    ws.focus_active_editor(window, cx);
                });
                commands::sync_workspace_to_global(app, cx);
                window.activate_window();
                cx.notify();
            });
            cx.activate(true);
            return None;
        }
    }

    // Priority 2: Inside an open workspace's `root_dir` (prefer deepest root, tie-break active).
    let mut best_workspace_match: Option<(WindowHandle<InviscidWindow>, usize, bool)> = None;
    for &handle in &windows {
        let root_depth = handle
            .read(cx)
            .ok()
            .and_then(|app| app.workspace().read(cx).root_dir().map(Path::to_path_buf))
            .filter(|root| crate::fs::path_is_within(target_file, root))
            .map(|root| root.components().count());
        if let Some(depth) = root_depth {
            let is_active = active_handle == Some(handle);
            let replace = match best_workspace_match {
                None => true,
                Some((_, best_depth, best_active)) => {
                    depth > best_depth || (depth == best_depth && is_active && !best_active)
                }
            };
            if replace {
                best_workspace_match = Some((handle, depth, is_active));
            }
        }
    }

    let target_window = best_workspace_match
        .map(|(handle, _, _)| handle)
        // Priority 3: Active (or most recent) window as an isolated tab without changing `root_dir`.
        .or_else(|| active_handle.filter(|h| windows.contains(h)))
        .or_else(|| windows.last().copied());

    if let Some(handle) = target_window {
        let _ = handle.update(cx, |app, window, cx| {
            app.workspace().update(cx, |ws, cx| {
                ws.open_file(path, cx);
                ws.focus_active_editor(window, cx);
            });
            commands::sync_workspace_to_global(app, cx);
            window.activate_window();
            cx.notify();
        });
        cx.activate(true);
        None
    } else {
        Some(open_path_in_new_window_task(path, cx))
    }
}

/// Activates an existing [`InviscidWindow`], or opens one if none are currently open.
pub fn activate_or_open_window(cx: &mut App) {
    let windows = open_inviscid_windows(cx);
    if windows.is_empty() {
        handle_reopen(cx);
        return;
    }
    let target = cx
        .active_window()
        .and_then(|handle| handle.downcast::<InviscidWindow>())
        .filter(|handle| windows.contains(handle))
        .or_else(|| windows.last().copied());
    if let Some(handle) = target {
        let _ = handle.update(cx, |_app, window, _cx| {
            window.activate_window();
        });
        cx.activate(true);
    }
}

/// Handles a launch payload forwarded from a secondary process instance.
pub fn handle_single_instance_payload(
    payload: crate::app::single_instance::LaunchPayload,
    cx: &mut App,
) {
    let paths = parse_open_urls(payload.paths);
    if paths.is_empty() {
        activate_or_open_window(cx);
    } else {
        open_external_paths(paths, cx);
    }
}

/// Spawns a foreground loop that routes forwarded single-instance payloads into the running app.
pub fn start_single_instance_loop(
    mut rx: UnboundedReceiver<crate::app::single_instance::LaunchPayload>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while let Some(payload) = rx.next().await {
            let _ = cx.update(|cx| handle_single_instance_payload(payload, cx));
        }
    })
    .detach();
}

/// Handles macOS Dock / reopen events by opening a window if none are currently open.
pub fn handle_reopen(cx: &mut App) {
    let state = cx.default_global::<ExternalOpenState>();
    if !state.opening_initial && !state.processing_paths && open_inviscid_windows(cx).is_empty() {
        open_initial_window(cx);
    }
}

fn spawn_open_urls_loop(mut rx: UnboundedReceiver<Vec<String>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(urls) = rx.next().await {
            let paths = parse_open_urls(urls);
            if !paths.is_empty() {
                let _ = cx.update(|cx| open_external_paths(paths, cx));
            }
        }
    })
    .detach();
}

/// Starts the initial window + ongoing external open-URL receiver pipeline.
///
/// Any URLs already buffered before `did_finish_launching` are drained
/// synchronously and combined with `initial_cli_paths`. When `startup_grace`
/// is `Some` (used on macOS) and no initial paths have arrived yet, startup
/// waits briefly for a launch-time `application:openURLs:` delivery before
/// falling back to restoring `last_workspace`.
pub fn start_external_open_pipeline(
    initial_cli_paths: Vec<PathBuf>,
    mut rx: UnboundedReceiver<Vec<String>>,
    startup_grace: Option<Duration>,
    cx: &mut App,
) {
    let mut initial_paths = initial_cli_paths;
    while let Ok(urls) = rx.try_recv() {
        initial_paths.extend(parse_open_urls(urls));
    }

    if !initial_paths.is_empty() {
        open_external_paths(initial_paths, cx);
        spawn_open_urls_loop(rx, cx);
        return;
    }

    if let Some(grace) = startup_grace {
        cx.spawn(async move |cx| {
            use futures::future::Either;

            let first_paths = {
                let timer = cx.background_executor().timer(grace);
                let next_urls = rx.next();
                futures::pin_mut!(timer, next_urls);
                match futures::future::select(next_urls, timer).await {
                    Either::Left((Some(urls), _)) => {
                        let mut paths = parse_open_urls(urls);
                        while let Ok(more) = rx.try_recv() {
                            paths.extend(parse_open_urls(more));
                        }
                        Some(paths)
                    }
                    Either::Left((None, _)) | Either::Right(((), _)) => None,
                }
            };

            let _ = cx.update(|cx| match first_paths {
                Some(paths) if !paths.is_empty() => open_external_paths(paths, cx),
                _ if open_inviscid_windows(cx).is_empty() => open_initial_window(cx),
                _ => {}
            });

            while let Some(urls) = rx.next().await {
                let paths = parse_open_urls(urls);
                if !paths.is_empty() {
                    let _ = cx.update(|cx| open_external_paths(paths, cx));
                }
            }
        })
        .detach();
    } else {
        open_initial_window(cx);
        spawn_open_urls_loop(rx, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspaceState;
    use crate::theme::ThemeManager;
    use gpui::{Focusable, TestAppContext};

    fn init_test_globals(cx: &mut TestAppContext, last_workspace: Option<WorkspaceState>) {
        cx.update(|cx| {
            let mut config = AppConfig::default();
            config.restore_workspace = last_workspace.is_some();
            config.session.last_workspace = last_workspace;
            cx.set_global(ThemeManager::from_config(&config));
            crate::app::actions::bind_default_bindings(cx);
            cx.set_global(config);
        });
    }

    #[test]
    fn parse_open_url_path_decodes_file_urls_and_filters_non_files() {
        assert_eq!(
            parse_open_url_path("file:///Users/alice/My%20Notes/%E6%B5%8B%E8%AF%95.md"),
            Some(PathBuf::from("/Users/alice/My Notes/测试.md"))
        );
        assert_eq!(
            parse_open_url_path("file://localhost/Users/alice/doc%231%3F.md?foo=bar#sec"),
            Some(PathBuf::from("/Users/alice/doc#1?.md"))
        );
        assert_eq!(
            parse_open_url_path("FILE:///tmp/readme.md"),
            Some(PathBuf::from("/tmp/readme.md"))
        );
        assert_eq!(parse_open_url_path("https://example.com/a.md"), None);
        assert_eq!(parse_open_url_path("mailto:test@example.com"), None);
        assert_eq!(parse_open_url_path("-psn_0_123456"), None);
        assert_eq!(parse_open_url_path("   "), None);
        assert_eq!(
            parse_open_url_path("/Users/alice/direct.md"),
            Some(PathBuf::from("/Users/alice/direct.md"))
        );
        assert_eq!(
            collect_cli_paths([
                "inviscid".into(),
                "-psn_0_999".into(),
                "file:///tmp/a.md".into(),
                "/tmp/b.md".into(),
            ]),
            vec![PathBuf::from("/tmp/a.md"), PathBuf::from("/tmp/b.md")]
        );
        assert_eq!(
            parse_open_url_path("file://fileserver/notes/readme.md"),
            Some(PathBuf::from("//fileserver/notes/readme.md"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn parse_open_url_path_handles_windows_file_urls() {
        assert_eq!(
            parse_open_url_path("file:///C:/Users/alice/doc.md"),
            Some(PathBuf::from("C:/Users/alice/doc.md"))
        );
        assert_eq!(
            parse_open_url_path("file://localhost/C:/Users/alice/doc.md"),
            Some(PathBuf::from("C:/Users/alice/doc.md"))
        );
        assert_eq!(
            parse_open_url_path("file://C:/Users/alice/doc.md"),
            Some(PathBuf::from("C:/Users/alice/doc.md"))
        );
        assert_eq!(
            parse_open_url_path(r"file://C:\Users\alice\doc.md"),
            Some(PathBuf::from(r"C:\Users\alice\doc.md"))
        );
    }

    fn path_to_file_url(path: &Path) -> String {
        let raw = path.to_string_lossy().replace('\\', "/");
        if raw.starts_with('/') {
            format!("file://{raw}")
        } else {
            format!("file:///{raw}")
        }
    }

    #[gpui::test]
    fn cold_start_prebuffered_open_url_skips_last_workspace_and_does_not_persist(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let saved_dir = dir.path().join("saved_ws");
        let external_dir = dir.path().join("external");
        std::fs::create_dir_all(&saved_dir).unwrap();
        std::fs::create_dir_all(&external_dir).unwrap();
        let saved_file = saved_dir.join("saved.md");
        let external_file = external_dir.join("clicked.md");
        std::fs::write(&saved_file, "# Saved").unwrap();
        std::fs::write(&external_file, "# Clicked").unwrap();

        init_test_globals(
            cx,
            Some(WorkspaceState {
                root_dir: Some(saved_dir.clone()),
                open_files: vec![saved_file],
                active_file: None,
                ..WorkspaceState::default()
            }),
        );

        let (tx, rx) = futures::channel::mpsc::unbounded();
        tx.unbounded_send(vec![external_file.to_string_lossy().into_owned()])
            .unwrap();

        cx.update(|cx| {
            start_external_open_pipeline(Vec::new(), rx, Some(Duration::from_millis(50)), cx);
        });
        cx.run_until_parked();

        cx.update(|cx| {
            let windows = open_inviscid_windows(cx);
            assert_eq!(windows.len(), 1);
            let app = windows[0].read(cx).unwrap();
            let ws = app.workspace().read(cx);
            assert!(
                !ws.persists_session(),
                "single-file launch must stay temporary"
            );
            assert_eq!(
                ws.root_dir(),
                None,
                "single-file launch must not open parent dir as workspace"
            );
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(external_file.as_path())
            );
            let panel_paths: Vec<PathBuf> = ws
                .project_panel()
                .read(cx)
                .entries()
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            assert_eq!(panel_paths, vec![external_file]);
            windows[0]
                .update(cx, |app, window, cx| {
                    assert!(app.focus_handle(cx).is_focused(window));
                    let editor = app.workspace().read(cx).active_editor().unwrap().clone();
                    assert!(!editor.focus_handle(cx).is_focused(window));
                })
                .unwrap();
        });
    }

    #[gpui::test]
    fn warm_start_routes_workspace_files_and_opens_external_files_as_isolated_tabs(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws_a = dir.path().join("ws_a");
        let ws_b = dir.path().join("ws_b");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let file_a1 = ws_a.join("a1.md");
        let file_a2 = ws_a.join("a2.md");
        let file_b1 = ws_b.join("b1.md");
        let file_out = outside.join("stray.md");
        for (p, body) in [
            (&file_a1, "# A1"),
            (&file_a2, "# A2"),
            (&file_b1, "# B1"),
            (&file_out, "# Stray"),
        ] {
            std::fs::write(p, body).unwrap();
        }

        init_test_globals(cx, None);

        let ws_a_win = ws_a.clone();
        let ws_b_win = ws_b.clone();
        let (task_a, task_b) = cx.update(|cx| {
            let task_a = cx.open_window(gpui::WindowOptions::default(), move |_, cx| {
                cx.new(|cx| InviscidWindow::new_with_file(ws_a_win, cx))
            });
            let task_b = cx.open_window(gpui::WindowOptions::default(), move |_, cx| {
                cx.new(|cx| InviscidWindow::new_with_file(ws_b_win, cx))
            });
            (task_a, task_b)
        });
        let handle_a = cx.foreground_executor().block_test(task_a).unwrap();
        let handle_b = cx.foreground_executor().block_test(task_b).unwrap();
        cx.update(|cx| {
            handle_a
                .update(cx, |app, _, cx| {
                    app.workspace()
                        .update(cx, |ws, cx| ws.open_file(file_a1.clone(), cx));
                })
                .unwrap();
            handle_b
                .update(cx, |app, window, cx| {
                    app.workspace()
                        .update(cx, |ws, cx| ws.open_file(file_b1.clone(), cx));
                    window.activate_window();
                })
                .unwrap();
        });
        cx.run_until_parked();

        // 1. Opening a file belonging to ws_a routes to win_a (even though win_b is active).
        cx.update(|cx| open_external_paths(vec![file_a2.clone()], cx));
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 2);
            let a_ws = handle_a.read(cx).unwrap().workspace().read(cx);
            assert_eq!(
                a_ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(file_a2.as_path())
            );
            assert_eq!(a_ws.tabs().len(), 2);
        });

        // 2. Opening a file already open in win_a switches back to its existing tab (no duplicate).
        cx.update(|cx| open_external_paths(vec![file_a1.clone()], cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let a_ws = handle_a.read(cx).unwrap().workspace().read(cx);
            assert_eq!(
                a_ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(file_a1.as_path())
            );
            assert_eq!(a_ws.tabs().len(), 2);
        });

        // 3. Opening an outside file opens an isolated tab in the active window (win_b)
        //    WITHOUT changing win_b's sidebar root_dir.
        cx.update(|cx| {
            handle_b
                .update(cx, |_, window, _| window.activate_window())
                .unwrap();
            open_external_paths(vec![file_out.clone()], cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 2);
            let b_ws = handle_b.read(cx).unwrap().workspace().read(cx);
            assert_eq!(
                b_ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(file_out.as_path())
            );
            assert_eq!(
                b_ws.root_dir(),
                Some(ws_b.as_path()),
                "opening an external file must not overwrite the active workspace root_dir"
            );
        });
    }

    #[gpui::test]
    fn delayed_open_url_within_startup_grace_skips_last_workspace(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let saved_dir = dir.path().join("saved");
        let clicked = dir.path().join("delayed.md");
        std::fs::create_dir_all(&saved_dir).unwrap();
        std::fs::write(&clicked, "# Delayed").unwrap();

        init_test_globals(
            cx,
            Some(WorkspaceState {
                root_dir: Some(saved_dir.clone()),
                ..WorkspaceState::default()
            }),
        );

        let (tx, rx) = futures::channel::mpsc::unbounded();
        cx.update(|cx| {
            start_external_open_pipeline(Vec::new(), rx, Some(Duration::from_millis(200)), cx);
        });
        tx.unbounded_send(vec![clicked.to_string_lossy().into_owned()])
            .unwrap();
        cx.run_until_parked();

        cx.update(|cx| {
            let windows = open_inviscid_windows(cx);
            assert_eq!(windows.len(), 1);
            let ws = windows[0].read(cx).unwrap().workspace().read(cx);
            assert!(!ws.persists_session());
            assert_eq!(ws.root_dir(), None);
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(clicked.as_path())
            );
            let panel_paths: Vec<PathBuf> = ws
                .project_panel()
                .read(cx)
                .entries()
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            assert_eq!(panel_paths, vec![clicked]);
        });
    }

    #[gpui::test]
    fn handle_reopen_opens_window_only_when_no_windows_exist(cx: &mut TestAppContext) {
        init_test_globals(cx, None);

        cx.update(|cx| {
            assert!(open_inviscid_windows(cx).is_empty());
            handle_reopen(cx);
            handle_reopen(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 1);
            handle_reopen(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 1);
        });
    }

    #[gpui::test]
    fn cold_start_multi_file_batch_opens_one_temporary_window_with_all_tabs(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("first.md");
        let f2 = dir.path().join("second.md");
        std::fs::write(&f1, "# First").unwrap();
        std::fs::write(&f2, "# Second").unwrap();

        init_test_globals(cx, None);
        cx.update(|cx| open_external_paths(vec![f1.clone(), f2.clone()], cx));
        cx.run_until_parked();

        cx.update(|cx| {
            let windows = open_inviscid_windows(cx);
            assert_eq!(windows.len(), 1);
            let ws = windows[0].read(cx).unwrap().workspace().read(cx);
            assert!(!ws.persists_session());
            assert_eq!(ws.root_dir(), None);
            assert_eq!(ws.tabs().len(), 2);
            let panel_paths: Vec<PathBuf> = ws
                .project_panel()
                .read(cx)
                .entries()
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            assert_eq!(panel_paths, vec![f1, f2.clone()]);
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(f2.as_path())
            );
        });
    }

    #[gpui::test]
    fn startup_grace_without_open_urls_restores_last_workspace(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let saved_dir = dir.path().join("saved_ws");
        std::fs::create_dir_all(&saved_dir).unwrap();
        let saved_file = saved_dir.join("note.md");
        std::fs::write(&saved_file, "# Note").unwrap();

        init_test_globals(
            cx,
            Some(WorkspaceState {
                root_dir: Some(saved_dir.clone()),
                open_files: vec![saved_file.clone()],
                active_file: Some(saved_file.clone()),
                ..WorkspaceState::default()
            }),
        );

        let (_tx, rx) = futures::channel::mpsc::unbounded();
        cx.update(|cx| {
            start_external_open_pipeline(Vec::new(), rx, Some(Duration::from_millis(50)), cx);
        });
        cx.background_executor
            .advance_clock(Duration::from_millis(60));
        cx.run_until_parked();

        cx.update(|cx| {
            let windows = open_inviscid_windows(cx);
            assert_eq!(windows.len(), 1);
            let ws = windows[0].read(cx).unwrap().workspace().read(cx);
            assert!(ws.persists_session());
            assert_eq!(ws.root_dir(), Some(saved_dir.as_path()));
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(saved_file.as_path())
            );
            windows[0]
                .update(cx, |app, window, cx| {
                    assert!(app.focus_handle(cx).is_focused(window));
                    let editor = app.workspace().read(cx).active_editor().unwrap().clone();
                    assert!(!editor.focus_handle(cx).is_focused(window));
                })
                .unwrap();
        });
    }

    #[gpui::test]
    fn cold_start_collocated_bundle_dir_opens_temporary_window_and_lists_bundle(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let parent_dir = dir.path().join("notes");
        let bundle_dir = parent_dir.join("my_note");
        std::fs::create_dir_all(&bundle_dir).unwrap();
        let index_md = bundle_dir.join("index.md");
        let sibling_md = parent_dir.join("sibling.md");
        std::fs::write(&index_md, "# Bundle").unwrap();
        std::fs::write(bundle_dir.join("pic.png"), "png").unwrap();
        std::fs::write(&sibling_md, "# Sibling").unwrap();

        init_test_globals(cx, None);
        cx.update(|cx| {
            let mut cfg = cx.global::<AppConfig>().clone();
            cfg.collocated_mode = true;
            cx.set_global(cfg);
        });

        let (tx, rx) = futures::channel::mpsc::unbounded();
        tx.unbounded_send(vec![path_to_file_url(&bundle_dir)])
            .unwrap();
        cx.update(|cx| {
            start_external_open_pipeline(Vec::new(), rx, Some(Duration::from_millis(50)), cx);
        });
        cx.run_until_parked();

        cx.update(|cx| {
            let windows = open_inviscid_windows(cx);
            assert_eq!(windows.len(), 1);
            let ws = windows[0].read(cx).unwrap().workspace().read(cx);
            assert!(!ws.persists_session());
            assert_eq!(ws.root_dir(), None);
            assert_eq!(ws.tabs().len(), 1);
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(index_md.as_path())
            );
            let entries: Vec<(
                PathBuf,
                String,
                crate::fs::workspace_index::FileTreeEntryKind,
            )> = ws
                .project_panel()
                .read(cx)
                .entries()
                .iter()
                .map(|entry| (entry.path.clone(), entry.name.clone(), entry.kind))
                .collect();
            assert_eq!(
                entries,
                vec![(
                    bundle_dir,
                    "my_note".to_string(),
                    crate::fs::workspace_index::FileTreeEntryKind::CollocatedDocument
                )]
            );
        });
    }

    #[gpui::test]
    fn single_instance_payload_opens_tab_in_existing_workspace_without_new_window(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws_dir = dir.path().join("workspace");
        let outside_dir = dir.path().join("outside");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let existing_file = ws_dir.join("existing.md");
        let inside_file = ws_dir.join("inside.md");
        let outside_file = outside_dir.join("outside.md");
        for (p, body) in [
            (&existing_file, "# Existing"),
            (&inside_file, "# Inside"),
            (&outside_file, "# Outside"),
        ] {
            std::fs::write(p, body).unwrap();
        }

        init_test_globals(cx, None);

        let ws_dir_for_win = ws_dir.clone();
        let win_task = cx.update(|cx| {
            cx.open_window(gpui::WindowOptions::default(), move |_, cx| {
                cx.new(|cx| InviscidWindow::new_with_file(ws_dir_for_win, cx))
            })
        });
        let win_handle = cx.foreground_executor().block_test(win_task).unwrap();
        cx.update(|cx| {
            win_handle
                .update(cx, |app, window, cx| {
                    app.workspace()
                        .update(cx, |ws, cx| ws.open_file(existing_file.clone(), cx));
                    window.activate_window();
                })
                .unwrap();
        });
        cx.run_until_parked();

        // 1. File inside the open workspace opens as a new tab in the same window.
        cx.update(|cx| {
            handle_single_instance_payload(
                crate::app::single_instance::LaunchPayload {
                    paths: vec![inside_file.to_string_lossy().into_owned()],
                },
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 1);
            let ws = win_handle.read(cx).unwrap().workspace().read(cx);
            assert_eq!(ws.tabs().len(), 2);
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(inside_file.as_path())
            );
            assert_eq!(ws.root_dir(), Some(ws_dir.as_path()));
        });

        // 2. File outside the open workspace opens as an isolated tab in the same window.
        cx.update(|cx| {
            handle_single_instance_payload(
                crate::app::single_instance::LaunchPayload {
                    paths: vec![outside_file.to_string_lossy().into_owned()],
                },
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 1);
            let ws = win_handle.read(cx).unwrap().workspace().read(cx);
            assert_eq!(ws.tabs().len(), 3);
            assert_eq!(
                ws.active_editor().and_then(|e| e.read(cx).file_path()),
                Some(outside_file.as_path())
            );
            assert_eq!(ws.root_dir(), Some(ws_dir.as_path()));
        });

        // 3. Empty payload keeps the existing window without creating a new one.
        cx.update(|cx| {
            handle_single_instance_payload(
                crate::app::single_instance::LaunchPayload { paths: vec![] },
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(open_inviscid_windows(cx).len(), 1);
            let ws = win_handle.read(cx).unwrap().workspace().read(cx);
            assert_eq!(ws.tabs().len(), 3);
        });
    }
}
