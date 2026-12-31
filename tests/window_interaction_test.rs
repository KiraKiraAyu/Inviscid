use gpui::{BorrowAppContext, EntityInputHandler, Focusable, TestAppContext};
use inviscid::app::InviscidWindow;
use inviscid::app::actions::*;
use inviscid::buffer::{Position, Selection, TextBuffer};
use inviscid::config::AppConfig;
use inviscid::editor::Editor;
use inviscid::editor::actions::*;
use inviscid::theme::ThemeManager;

fn init_test_globals(cx: &mut TestAppContext) {
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
        inviscid::app::actions::bind_default_bindings(cx);
    });
}

#[test]
fn titlebar_clicks_allow_native_drag_without_changing_focus() {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, point, px};

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    for with_editor in [false, true] {
        if with_editor {
            cx.update(|window, cx| {
                let workspace = app.read(cx).workspace().clone();
                workspace.update(cx, |workspace, cx| workspace.new_tab(cx));
                let editor = workspace.read(cx).active_editor().unwrap().clone();
                let focus_handle = editor.focus_handle(cx);
                window.focus(&focus_handle, cx);
            });
            cx.run_until_parked();
        }

        let focus = cx.update(|window, cx| window.focused(cx));
        assert!(focus.is_some());
        // Windows sends both caption clicks and double-clicks through MouseDown.
        for button in [MouseButton::Left, MouseButton::Right] {
            for click_count in [1, 2] {
                cx.simulate_event(MouseDownEvent {
                    position: point(px(400.0), px(16.0)),
                    button,
                    modifiers: Modifiers::default(),
                    click_count,
                    first_mouse: false,
                });
                cx.update(|window, cx| {
                    assert!(
                        !window.default_prevented(),
                        "Caption clicks must allow native dragging and maximizing"
                    );
                    assert_eq!(window.focused(cx), focus);
                });
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn menus_switch_on_hover_without_editor_focus() {
    use gpui::{Modifiers, MouseMoveEvent};
    use inviscid::app::ActiveMenu;

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.set_active_menu(Some(ActiveMenu::Inviscid), cx)
        });
        window.blur(cx);
    });
    cx.run_until_parked();

    for (selector, expected) in [
        ("menu_trigger_File", ActiveMenu::File),
        ("menu_trigger_Edit", ActiveMenu::Edit),
        ("menu_trigger_View", ActiveMenu::View),
        ("menu_trigger_Theme", ActiveMenu::Theme),
    ] {
        let position = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_event(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).active_menu()),
            Some(expected)
        );
    }
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn menu_commands_execute_without_editor_focus() {
    use gpui::Modifiers;
    use inviscid::app::ActiveMenu;

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.set_active_menu(Some(ActiveMenu::File), cx)
        });
        window.blur(cx);
    });
    cx.run_until_parked();
    let position = cx.debug_bounds("menu_item_New Tab").unwrap().center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| app.read(cx).workspace().read(cx).tab_count()),
        1
    );
    assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));
}

#[test]
fn titlebar_menus_open_and_dismiss_before_editor_focus() {
    use gpui::Modifiers;
    #[cfg(not(target_os = "macos"))]
    use gpui::{point, px};
    use inviscid::app::ActiveMenu;

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();
    #[cfg(not(target_os = "macos"))]
    {
        let position = cx.debug_bounds("app_menu_hamburger_btn").unwrap().center();
        cx.simulate_click(position, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).active_menu()),
            Some(ActiveMenu::Inviscid)
        );
        cx.simulate_click(point(px(400.0), px(200.0)), Modifiers::default());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));
    }
    let position = cx.debug_bounds("workspace_selector_btn").unwrap().center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| app.read(cx).active_menu()),
        Some(ActiveMenu::Workspace)
    );
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn menu_redraws_preserve_editor_focus_and_edit_commands() {
    use gpui::{Modifiers, MouseMoveEvent};

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    let editor = cx.update(|window, cx| {
        let workspace = app.read(cx).workspace().clone();
        workspace.update(cx, |workspace, cx| workspace.new_tab(cx));
        let editor = workspace.read(cx).active_editor().unwrap().clone();
        let focus_handle = editor.focus_handle(cx);
        window.focus(&focus_handle, cx);
        editor.update(cx, |editor, cx| {
            editor.replace_text_in_range(None, "sample", window, cx);
        });
        app.update(cx, |_, cx| cx.notify());
        editor
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| editor.focus_handle(cx).is_focused(window)));
    let text = cx.update(|_, cx| editor.read(cx).buffer().to_string_normalized());
    assert!(text.starts_with("sample"));

    let position = cx.debug_bounds("app_menu_hamburger_btn").unwrap().center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
    let position = cx.debug_bounds("menu_trigger_Edit").unwrap().center();
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    cx.run_until_parked();
    let position = cx.debug_bounds("menu_item_Select All").unwrap().center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(editor.focus_handle(cx).is_focused(window));
        assert_eq!(editor.read(cx).buffer().selected_text(), Some(text));
    });
}

#[test]
fn test_gpui_global_theme_resolution_and_propagation() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let initial_theme = cx.update(|cx| cx.global::<ThemeManager>().theme().name.clone());
    assert_eq!(initial_theme, "Dracula");

    let try_theme = cx.update(|cx| {
        cx.try_global::<ThemeManager>()
            .map(|m| m.theme().name.clone())
    });
    assert_eq!(try_theme, Some("Dracula".to_string()));

    let (app, cx) = cx.add_window_view(|_window, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    let tab_count = cx.update(|_window, cx| app.read(cx).workspace().read(cx).tab_count());
    assert_eq!(tab_count, 0);

    cx.update(|_window, cx| {
        cx.update_global::<ThemeManager, _>(|tm, _cx| {
            assert!(tm.preview("Nord"));
        });
    });
    cx.run_until_parked();

    let active_theme = cx.update(|_window, cx| cx.global::<ThemeManager>().theme().name.clone());
    assert_eq!(active_theme, "Nord");

    cx.update(|_window, cx| {
        cx.update_global::<ThemeManager, _>(|tm, _cx| {
            tm.cancel_preview("Dracula");
        });
    });
    cx.run_until_parked();

    let restored_theme = cx.update(|_window, cx| cx.global::<ThemeManager>().theme().name.clone());
    assert_eq!(restored_theme, "Dracula");
}

#[test]
fn test_gpui_window_action_dispatch_and_buffer_mutation() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let initial_buf = TextBuffer::from_str("Hello World", None);
    let (editor, cx) = cx.add_window_view(|_window, cx| Editor::new_with_buffer(initial_buf, cx));
    cx.run_until_parked();

    let focus_handle = cx.update(|_window, cx| editor.read(cx).focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus_handle, cx));
    cx.run_until_parked();

    let (chars, cursor) = cx.update(|_window, cx| {
        let ed = editor.read(cx);
        (ed.buffer().char_count(), ed.cursor_pos())
    });
    assert_eq!(chars, 11);
    assert_eq!(
        cursor,
        Position::new(inviscid::buffer::SourceLine::new(0), 0)
    );

    cx.dispatch_action(MoveRight);
    let cursor = cx.update(|_window, cx| editor.read(cx).cursor_pos());
    assert_eq!(
        cursor,
        Position::new(inviscid::buffer::SourceLine::new(0), 1)
    );

    cx.dispatch_action(MoveToEndOfLine);
    let cursor = cx.update(|_window, cx| editor.read(cx).cursor_pos());
    assert_eq!(
        cursor,
        Position::new(inviscid::buffer::SourceLine::new(0), 11)
    );

    cx.dispatch_action(MoveToBeginningOfLine);
    let cursor = cx.update(|_window, cx| editor.read(cx).cursor_pos());
    assert_eq!(
        cursor,
        Position::new(inviscid::buffer::SourceLine::new(0), 0)
    );

    cx.dispatch_action(SelectAll);
    let sel = cx.update(|_window, cx| editor.read(cx).buffer().selection());
    assert_eq!(
        sel.anchor,
        Position::new(inviscid::buffer::SourceLine::new(0), 0)
    );
    assert_eq!(
        sel.head,
        Position::new(inviscid::buffer::SourceLine::new(0), 11)
    );

    cx.dispatch_action(Backspace);
    let (empty, is_dirty) = cx.update(|_window, cx| {
        let ed = editor.read(cx);
        (ed.is_empty(), ed.is_dirty())
    });
    assert!(empty);
    assert!(is_dirty);

    cx.dispatch_action(UndoAction);
    let restored_text = cx.update(|_window, cx| {
        editor
            .read(cx)
            .buffer()
            .line(inviscid::buffer::SourceLine::new(0))
            .unwrap_or_default()
            .to_string()
    });
    assert_eq!(restored_text, "Hello World");
}

#[test]
fn test_gpui_focus_management_and_window_lifecycle() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let (app, cx) = cx.add_window_view(|_window, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.workspace().update(cx, |ws, cx| ws.new_tab(cx));
        });
    });
    cx.run_until_parked();

    let editor_focus = cx.update(|_window, cx| {
        app.read(cx)
            .workspace()
            .read(cx)
            .active_editor()
            .expect("active editor should exist")
            .read(cx)
            .focus_handle(cx)
    });

    cx.update(|window, cx| window.focus(&editor_focus, cx));
    cx.run_until_parked();
    cx.update(|window, _| assert!(editor_focus.is_focused(window)));

    cx.update(|_window, cx| {
        app.update(cx, |_app, cx| {
            inviscid::app::commands::open_about_window(cx);
        });
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        assert!(cx.has_global::<inviscid::app::commands::AboutWindowState>());
        assert!(
            cx.global::<inviscid::app::commands::AboutWindowState>()
                .handle
                .is_some()
        );
    });

    cx.update(|_window, cx| {
        app.update(cx, |_app, cx| {
            inviscid::app::commands::open_settings_window(cx);
        });
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        assert!(cx.has_global::<inviscid::app::commands::SettingsWindowState>());
        assert!(
            cx.global::<inviscid::app::commands::SettingsWindowState>()
                .handle
                .is_some()
        );
    });

    cx.update(|_window, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.new_tab(cx));
    });
    cx.run_until_parked();

    let (tab_count, active_idx, tab1_focus) = cx.update(|_window, cx| {
        let ws = app.read(cx).workspace().read(cx);
        (
            ws.tab_count(),
            ws.active_tab_idx(),
            ws.active_editor()
                .expect("active editor should exist")
                .read(cx)
                .focus_handle(cx),
        )
    });
    assert_eq!(tab_count, 2);
    assert_eq!(active_idx, 1);

    cx.update(|window, cx| {
        let ws = app.read(cx).workspace().clone();
        let focus_handle = ws.read(cx).active_focus_handle(cx);
        window.focus(&focus_handle, cx);
    });
    cx.run_until_parked();
    cx.update(|window, _| assert!(tab1_focus.is_focused(window)));

    cx.update(|_window, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.switch_tab(0, cx));
    });
    cx.update(|window, cx| {
        let ws = app.read(cx).workspace().clone();
        let focus_handle = ws.read(cx).active_focus_handle(cx);
        window.focus(&focus_handle, cx);
    });
    cx.run_until_parked();

    let active_idx = cx.update(|_window, cx| app.read(cx).workspace().read(cx).active_tab_idx());
    assert_eq!(active_idx, 0);
    cx.update(|window, _| assert!(editor_focus.is_focused(window)));
}

#[test]
fn test_gpui_ime_input_handler_lifecycle_contract() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let (editor, cx) = cx.add_window_view(|_window, cx| Editor::new(cx));
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "pinyin", Some(0..6), window, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.marked_text_range(window, cx), Some(0..6));
            assert_eq!(
                ed.buffer()
                    .line(inviscid::buffer::SourceLine::new(0))
                    .as_deref(),
                Some("pinyin")
            );
            let mut adj = None;
            assert_eq!(
                ed.text_for_range(0..6, &mut adj, window, cx),
                Some("pinyin".to_string())
            );
            assert_eq!(adj, Some(0..6));
        });
    });

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_text_in_range(Some(0..6), "拼音", window, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.marked_text_range(window, cx), None);
            assert_eq!(
                ed.buffer()
                    .line(inviscid::buffer::SourceLine::new(0))
                    .as_deref(),
                Some("拼音")
            );
            assert_eq!(
                ed.buffer()
                    .line(inviscid::buffer::SourceLine::new(0))
                    .as_deref()
                    .unwrap()
                    .chars()
                    .count(),
                2
            );
            assert_eq!(ed.buffer().char_count(), 3);
            assert_eq!(
                ed.cursor_pos(),
                Position::new(inviscid::buffer::SourceLine::new(0), 2)
            );
        });
    });

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "ceshi", Some(2..7), window, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.marked_text_range(window, cx), Some(2..7));
        });
    });

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.unmark_text(window, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.marked_text_range(window, cx), None);
            ed.replace_text_in_range(Some(2..7), "", window, cx);
            assert_eq!(
                ed.buffer()
                    .line(inviscid::buffer::SourceLine::new(0))
                    .as_deref(),
                Some("拼音")
            );
        });
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            ed.buffer_mut().set_selection(Selection {
                anchor: Position::new(inviscid::buffer::SourceLine::new(0), 0),
                head: Position::new(inviscid::buffer::SourceLine::new(0), 2),
            });
        });
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_text_in_range(None, "(", window, cx);
        });
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        let ed = editor.read(cx);
        assert_eq!(
            ed.buffer()
                .line(inviscid::buffer::SourceLine::new(0))
                .as_deref(),
            Some("(拼音)")
        );
        assert_eq!(
            ed.cursor_pos(),
            Position::new(inviscid::buffer::SourceLine::new(0), 4)
        );
    });
}

#[test]
fn test_window_action_dispatch_and_menu_bypass() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let (app, cx) = cx.add_window_view(|_window, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    cx.update(|_window, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.new_tab(cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let ws = app.read(cx).workspace().clone();
        let focus_handle = ws.read(cx).active_focus_handle(cx);
        window.focus(&focus_handle, cx);
    });
    cx.run_until_parked();

    assert!(cx.update(|_window, cx| app.read(cx).active_menu().is_none()));
    cx.dispatch_action(NewWindow);
    cx.run_until_parked();

    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.set_active_menu(Some(inviscid::app::ActiveMenu::File), cx);
        });
    });
    assert!(cx.update(|_window, cx| app.read(cx).active_menu().is_some()));

    cx.dispatch_action(NewWindow);
    cx.run_until_parked();

    assert!(cx.update(|_window, cx| app.read(cx).active_menu().is_none()));
}

#[test]
fn test_editor_cursor_blink_lifecycle_on_focus_and_blur() {
    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    let (editor, cx) = cx.add_window_view(|_window, cx| Editor::new(cx));
    cx.run_until_parked();

    // 1. Initial render without window focus cancels initial ghost task
    cx.update(|_window, cx| {
        let ed = editor.read(cx);
        assert_eq!(ed.cursor_opacity(), 0.0);
        assert!(!ed.has_blink_task());
    });

    // 2. When focused: starts blink task and sets opacity to 1.0
    let focus_handle = cx.update(|_window, cx| editor.read(cx).focus_handle(cx));
    cx.update(|window, cx| {
        window.focus(&focus_handle, cx);
        editor.update(cx, |ed, cx| ed.on_focus(cx));
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        let ed = editor.read(cx);
        assert_eq!(ed.cursor_opacity(), 1.0);
        assert!(ed.has_blink_task());
    });

    // 3. On blur: blink task is immediately aborted and opacity set to 0.0
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.on_blur(cx);
            assert_eq!(ed.cursor_opacity(), 0.0);
            assert!(!ed.has_blink_task());
        });
    });

    // 4. On re-focus: blink task is restored to solid 1.0 and restarts breathing
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.on_focus(cx);
            assert_eq!(ed.cursor_opacity(), 1.0);
            assert!(ed.has_blink_task());
        });
    });
}

#[test]
fn test_inviscid_window_open_initial_and_lib_reexport() {
    use inviscid::InviscidWindow;
    use inviscid::config::WorkspaceState;
    use std::path::PathBuf;

    let mut cx = TestAppContext::single();
    init_test_globals(&mut cx);

    // 1. When initial_path is None and restore_workspace is false -> clean default workspace (0 tabs)
    let (app1, cx) = cx.add_window_view(|_window, cx| InviscidWindow::open_initial(None, cx));
    cx.run_until_parked();
    let tab_count1 = cx.update(|_window, cx| app1.read(cx).workspace().read(cx).tab_count());
    assert_eq!(tab_count1, 0);

    // 2. When initial_path is Some(file) -> opens with that file
    let sample_file = PathBuf::from("test_readme.md");
    let (app2, cx) = cx
        .add_window_view(|_window, cx| InviscidWindow::open_initial(Some(sample_file.clone()), cx));
    cx.run_until_parked();
    let tab_count2 = cx.update(|_window, cx| app2.read(cx).workspace().read(cx).tab_count());
    assert_eq!(tab_count2, 1);
    let active_path = cx.update(|_window, cx| {
        app2.read(cx)
            .workspace()
            .read(cx)
            .active_file_path(cx)
            .map(std::path::Path::to_path_buf)
    });
    assert_eq!(active_path, Some(sample_file));

    // 3. When initial_path is None, restore_workspace is true, and last_workspace is present
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let temp_path = temp_dir.path().to_path_buf();
    let doc1 = temp_path.join("doc1.md");
    let doc2 = temp_path.join("doc2.md");
    std::fs::write(&doc1, "# Doc 1\n").expect("write doc1");
    std::fs::write(&doc2, "# Doc 2\n").expect("write doc2");

    let mock_ws = WorkspaceState {
        root_dir: Some(temp_path.clone()),
        active_file: Some(doc1.clone()),
        open_files: vec![doc1.clone(), doc2.clone()],
        sidebar_visible: true,
        sidebar_width: None,
        outline_width: None,
        ..WorkspaceState::default()
    };

    cx.update(|_window, cx| {
        cx.update_global::<AppConfig, _>(|cfg, _cx| {
            cfg.restore_workspace = true;
            cfg.session.last_workspace = Some(mock_ws.clone());
        });
    });

    let (app3, cx) = cx.add_window_view(|_window, cx| InviscidWindow::open_initial(None, cx));
    cx.run_until_parked();
    let tab_count3 = cx.update(|_window, cx| app3.read(cx).workspace().read(cx).tab_count());
    assert_eq!(tab_count3, 2);
    let ws_root = cx.update(|_window, cx| {
        app3.read(cx)
            .workspace()
            .read(cx)
            .root_dir()
            .map(std::path::Path::to_path_buf)
    });
    assert_eq!(ws_root, Some(temp_path));
}

#[test]
fn test_zed_style_layout_persistence_across_restart_and_drag_resize() {
    use gpui::px;
    use inviscid::InviscidWindow;
    use inviscid::app::SidebarView;
    use inviscid::config::{SerializedBounds, UiLayoutState, WindowLayoutState, WindowMode};

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let cfg_path = temp_dir.path().join("config.toml");
    let state_path = temp_dir.path().join("state.toml");

    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        let mut config = AppConfig::load_from_paths(cfg_path.clone(), state_path.clone());
        config.restore_workspace = false;
        cx.set_global(ThemeManager::from_config(&config));
        cx.set_global(config);
        inviscid::app::actions::bind_default_bindings(cx);
    });

    let (app, cx) = cx.add_window_view(|_window, cx| InviscidWindow::open_initial(None, cx));
    cx.run_until_parked();

    // Drag sidebar width, switch to Search sidebar, open outline panel, and drag outline width.
    cx.update(|window, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| {
            ws.show_sidebar(SidebarView::Search, cx);
            ws.toggle_outline_panel(window, cx);
            ws.start_sidebar_resize(px(240.0), cx);
            ws.handle_panel_resize_drag(px(330.0), cx);
            ws.finish_panel_resize(cx);
            ws.start_outline_resize(px(800.0), cx);
            ws.handle_panel_resize_drag(px(720.0), cx);
            ws.finish_panel_resize(cx);
        });
    });
    cx.run_until_parked();

    // Persist window state synchronously (simulating window close / app quit).
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.persist_window_state_sync(window, cx);
        });
    });

    // Reload from disk and verify layout + window bounds persisted even on empty workspace.
    let reloaded = AppConfig::load_from_paths(cfg_path, state_path);
    let layout = reloaded
        .last_layout()
        .expect("last_layout must be persisted to state.toml");
    assert!(layout.sidebar_visible);
    assert_eq!(layout.sidebar_width, Some(330.0));
    assert_eq!(layout.sidebar_view, SidebarView::Search);
    assert!(layout.outline_visible);
    assert_eq!(layout.outline_width, Some(320.0));
    assert!(layout.window_bounds.is_some());

    // Simulate next launch with restore_workspace = false and custom saved layout.
    let mut cx2 = TestAppContext::single();
    cx2.update(|cx| {
        let mut config = reloaded;
        config.restore_workspace = false;
        config.session.last_layout = Some(UiLayoutState {
            window_bounds: Some(WindowLayoutState {
                mode: WindowMode::Windowed,
                bounds: SerializedBounds {
                    x: 80.0,
                    y: 60.0,
                    width: 1200.0,
                    height: 820.0,
                },
                display_uuid: None,
            }),
            sidebar_visible: false,
            sidebar_width: Some(330.0),
            sidebar_view: SidebarView::Search,
            outline_visible: true,
            outline_width: Some(320.0),
        });
        cx.set_global(ThemeManager::from_config(&config));
        cx.set_global(config);
        inviscid::app::actions::bind_default_bindings(cx);
    });

    let (app2, cx2) = cx2.add_window_view(|_window, cx| InviscidWindow::open_initial(None, cx));
    cx2.run_until_parked();

    cx2.update(|_window, cx| {
        let ws = app2.read(cx).workspace().read(cx);
        assert_eq!(ws.tab_count(), 0);
        assert!(!ws.sidebar_visible());
        assert_eq!(ws.sidebar_width(), px(330.0));
        assert!(ws.outline_visible());
        assert_eq!(ws.outline_width(), px(320.0));
        assert!(ws.status_bar().read(cx).outline_visible());
    });
}

#[test]
fn file_menu_export_actions_respect_document_exportability_and_shortcuts() {
    #[cfg(not(target_os = "macos"))]
    use gpui::Modifiers;
    #[cfg(not(target_os = "macos"))]
    use inviscid::app::ActiveMenu;
    use inviscid::app::commands::{
        ExportTargetKind, can_export_active_document, prepare_active_export,
    };

    let export_html_meta = keybindings()
        .find(|meta| meta.id == "ExportHtml")
        .expect("ExportHtml keybinding missing");
    assert_eq!(export_html_meta.primary_keystroke(), "secondary-shift-e");

    let export_pdf_meta = keybindings()
        .find(|meta| meta.id == "ExportPdf")
        .expect("ExportPdf keybinding missing");
    #[cfg(target_os = "macos")]
    assert_eq!(export_pdf_meta.primary_keystroke(), "cmd-alt-p");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(export_pdf_meta.primary_keystroke(), "alt-shift-p");

    let palette_meta = keybindings()
        .find(|meta| meta.id == "OpenCommandPalette")
        .expect("OpenCommandPalette keybinding missing");
    assert_eq!(palette_meta.primary_keystroke(), "secondary-shift-p");

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let md_path = temp_dir.path().join("notes.md");
    let rs_path = temp_dir.path().join("main.rs");
    let invalid_md_path = temp_dir.path().join("broken.md");
    std::fs::write(&md_path, "# Notes\n\nBody\n").expect("write markdown");
    std::fs::write(&rs_path, "fn main() {}\n").expect("write rust file");
    std::fs::write(&invalid_md_path, [0xff, 0xfe]).expect("write invalid utf8");

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    let assert_disabled_in_menu = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            assert!(!can_export_active_document(app.read(cx), cx));
            assert!(prepare_active_export(app.read(cx), ExportTargetKind::Html, cx).is_none());
            assert!(prepare_active_export(app.read(cx), ExportTargetKind::Pdf, cx).is_none());
            assert!(!window.is_action_available(&ExportHtml, cx));
            assert!(!window.is_action_available(&ExportPdf, cx));
            #[cfg(not(target_os = "macos"))]
            app.update(cx, |app, cx| {
                app.set_active_menu(Some(ActiveMenu::File), cx);
            });
        });
        #[cfg(not(target_os = "macos"))]
        {
            cx.run_until_parked();

            for selector in ["menu_item_Export as HTML...", "menu_item_Export as PDF..."] {
                let pos = cx.debug_bounds(selector).expect(selector).center();
                cx.simulate_click(pos, Modifiers::default());
                cx.run_until_parked();
                assert_eq!(
                    cx.update(|_, cx| app.read(cx).active_menu()),
                    Some(ActiveMenu::File),
                    "{selector} must stay disabled (no click handler) when unexportable"
                );
            }

            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));
        }
    };

    // 1. No active editor
    assert_disabled_in_menu(cx);

    // 2. Unavailable export shortcuts and direct dispatch are ignored safely when unexportable
    #[cfg(not(target_os = "macos"))]
    {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.set_active_menu(Some(ActiveMenu::File), cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("secondary-shift-e");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).active_menu()),
            Some(ActiveMenu::File)
        );

        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-alt-p");
        #[cfg(not(target_os = "macos"))]
        cx.simulate_keystrokes("alt-shift-p");
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).active_menu()),
            Some(ActiveMenu::File)
        );

        cx.dispatch_action(ExportHtml);
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).active_menu()),
            Some(ActiveMenu::File)
        );

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));
    }

    // 3. WorkspaceSearch active tab
    cx.update(|window, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_workspace_search(window, cx));
    });
    cx.run_until_parked();
    assert_disabled_in_menu(cx);

    // 4. Non-markdown file
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(rs_path.clone(), cx));
    });
    cx.run_until_parked();
    assert_disabled_in_menu(cx);

    // 5. Loading editor (immediately after open_file, before background load completes)
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(md_path.clone(), cx));
        let win = app.read(cx);
        let ed = win.workspace().read(cx).active_editor().unwrap().read(cx);
        assert!(ed.is_loading());
        assert!(!can_export_active_document(win, cx));
        assert!(prepare_active_export(win, ExportTargetKind::Html, cx).is_none());
        assert!(prepare_active_export(win, ExportTargetKind::Pdf, cx).is_none());
    });
    cx.run_until_parked();

    // 6. Failed-to-load markdown file (load_error)
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(invalid_md_path.clone(), cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let ed = app
            .read(cx)
            .workspace()
            .read(cx)
            .active_editor()
            .unwrap()
            .read(cx);
        assert!(ed.status_meta().unwrap().load_error.is_some());
    });
    assert_disabled_in_menu(cx);

    // 7. Editable untitled buffer: exportable with aligned Untitled title & stem
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.new_tab(cx));
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let win = app.read(cx);
        assert!(can_export_active_document(win, cx));
        let html = prepare_active_export(win, ExportTargetKind::Html, cx).unwrap();
        assert_eq!(html.title, "Untitled");
        assert_eq!(html.default_file_name, "Untitled.html");
        assert_eq!(html.doc_path, None);

        let pdf = prepare_active_export(win, ExportTargetKind::Pdf, cx).unwrap();
        assert_eq!(pdf.title, "Untitled");
        assert_eq!(pdf.default_file_name, "Untitled.pdf");
    });

    // 8. Editable markdown file: exportable with aligned stem/title and parent initial_dir
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(md_path.clone(), cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let win = app.read(cx);
        assert!(can_export_active_document(win, cx));
        assert!(window.is_action_available(&ExportHtml, cx));
        assert!(window.is_action_available(&ExportPdf, cx));
        let html = prepare_active_export(win, ExportTargetKind::Html, cx).unwrap();
        assert_eq!(html.title, "notes");
        assert_eq!(html.default_file_name, "notes.html");
        assert_eq!(html.doc_path.as_deref(), Some(md_path.as_path()));
        assert_eq!(html.initial_dir.as_deref(), Some(temp_dir.path()));

        let pdf = prepare_active_export(win, ExportTargetKind::Pdf, cx).unwrap();
        assert_eq!(pdf.title, "notes");
        assert_eq!(pdf.default_file_name, "notes.pdf");

        #[cfg(not(target_os = "macos"))]
        app.update(cx, |app, cx| {
            app.set_active_menu(Some(ActiveMenu::File), cx);
        });
    });
    #[cfg(not(target_os = "macos"))]
    {
        cx.run_until_parked();

        assert!(cx.debug_bounds("menu_item_Export as HTML...").is_some());
        assert!(cx.debug_bounds("menu_item_Export as PDF...").is_some());
    }
}

#[test]
fn test_cli_single_file_open_does_not_overwrite_saved_workspace() {
    use inviscid::InviscidWindow;
    use inviscid::config::WorkspaceState;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let saved_root = temp_dir.path().join("saved_ws");
    let saved_doc = saved_root.join("index.md");
    let temp_single_dir = temp_dir.path().join("scratch");
    let single_file = temp_single_dir.join("note.md");
    std::fs::create_dir_all(&saved_root).unwrap();
    std::fs::create_dir_all(&temp_single_dir).unwrap();
    std::fs::write(&saved_doc, "# Saved\n").unwrap();
    std::fs::write(&single_file, "# Temp\n").unwrap();

    let cfg_path = temp_dir.path().join("config.toml");
    let state_path = temp_dir.path().join("state.toml");
    let saved_ws = WorkspaceState {
        root_dir: Some(saved_root.clone()),
        active_file: Some(saved_doc.clone()),
        open_files: vec![saved_doc.clone()],
        sidebar_visible: true,
        sidebar_width: None,
        outline_width: None,
        ..WorkspaceState::default()
    };

    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        let mut config = AppConfig::load_from_paths(cfg_path, state_path.clone());
        config.update_last_workspace(saved_ws.clone());
        config.save_session();
        cx.set_global(ThemeManager::from_config(&config));
        cx.set_global(config);
        inviscid::app::actions::bind_default_bindings(cx);
    });

    // Opening a single CLI file creates an ephemeral session that leaves `last_workspace` intact.
    let (app, cx) =
        cx.add_window_view(|_window, cx| InviscidWindow::open_initial(Some(single_file), cx));
    cx.run_until_parked();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            assert!(!app.workspace().read(cx).persists_session());
            app.persist_window_state_sync(window, cx);
        });
        let config = cx.global::<AppConfig>();
        assert_eq!(config.last_workspace(), Some(&saved_ws));
    });

    // Explicitly opening a folder promotes the window back to session persistence.
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            inviscid::app::commands::open_folder(app, temp_single_dir.clone(), cx);
            assert!(app.workspace().read(cx).persists_session());
            app.persist_window_state_sync(window, cx);
        });
        let config = cx.global::<AppConfig>();
        assert_eq!(
            config.last_workspace().and_then(|ws| ws.root_dir.as_ref()),
            Some(&temp_single_dir)
        );
    });
}

#[cfg(not(target_os = "macos"))]
#[test]
fn inviscid_menu_contains_exit_at_bottom_and_file_menu_omits_it() {
    use inviscid::app::ActiveMenu;

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));

    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.set_active_menu(Some(ActiveMenu::Inviscid), cx);
        });
    });
    cx.run_until_parked();

    let settings_bounds = cx
        .debug_bounds("menu_item_Settings")
        .expect("Settings item should appear in Inviscid menu");
    let exit_bounds = cx
        .debug_bounds("menu_item_Exit")
        .expect("Exit item should appear in Inviscid menu");
    assert!(
        exit_bounds.origin.y > settings_bounds.bottom(),
        "Exit item ({exit_bounds:?}) should sit below Settings ({settings_bounds:?}) with a separator"
    );

    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.set_active_menu(Some(ActiveMenu::File), cx);
        });
    });
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("menu_item_Exit").is_none(),
        "Exit item should no longer appear in File menu"
    );
}

#[test]
fn native_menus_include_quit_and_refresh_on_locale_change() {
    use gpui::OwnedMenuItem;
    use inviscid::i18n::{LanguagePreference, LocaleId, LocaleManager};

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);

    tcx.update(|cx| {
        cx.set_global(LocaleManager::new(
            LanguagePreference::Locale(LocaleId::En),
            None,
        ));
        inviscid::app::sync_native_menus(cx);

        let menus = cx.get_menus().expect("TestPlatform should record menus");
        let app_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Inviscid")
            .expect("native menus should include Inviscid app menu");
        assert!(app_menu.items.len() >= 2);
        assert!(matches!(
            &app_menu.items[app_menu.items.len() - 2],
            OwnedMenuItem::Separator
        ));
        match app_menu.items.last().unwrap() {
            OwnedMenuItem::Action { name, action, .. } => {
                assert_eq!(name, "Exit");
                assert!(action.as_any().is::<Quit>());
            }
            _ => panic!("last item in Inviscid menu should be Quit action"),
        }

        cx.set_global(LocaleManager::new(
            LanguagePreference::Locale(LocaleId::ZhHans),
            None,
        ));
        inviscid::app::sync_native_menus(cx);

        let menus = cx.get_menus().expect("TestPlatform should record menus");
        let app_menu = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Inviscid")
            .expect("native menus should include Inviscid app menu");
        match app_menu.items.last().unwrap() {
            OwnedMenuItem::Action { name, action, .. } => {
                assert_eq!(name, "退出");
                assert!(action.as_any().is::<Quit>());
            }
            _ => panic!("last item in Inviscid menu should be Quit action"),
        }
    });
}

#[test]
fn global_actions_work_without_open_windows() {
    let temp_dir = tempfile::tempdir().unwrap();
    let cfg_path = temp_dir.path().join("config.toml");
    let state_path = temp_dir.path().join("state.toml");

    let tcx = TestAppContext::single();
    tcx.update(|cx| {
        let config = AppConfig::load_from_paths(cfg_path, state_path.clone());
        cx.set_global(ThemeManager::from_config(&config));
        cx.set_global(config);
        inviscid::app::actions::bind_default_bindings(cx);
        inviscid::app::actions::register_global_actions(cx);

        assert_eq!(cx.windows().len(), 0);
        assert!(!state_path.exists());
        // TestPlatform::quit is a no-op that never invokes on_app_quit, so verify the global Quit
        // handler ran commands::quit -> request_graceful_quit -> persist_all_windows_state_sync.
        cx.dispatch_action(&Quit);
    });
    tcx.run_until_parked();
    assert!(
        state_path.exists(),
        "Quit global handler should persist session state even with zero open windows"
    );

    tcx.update(|cx| {
        cx.dispatch_action(&OpenAbout);
    });
    tcx.run_until_parked();
    tcx.update(|cx| {
        assert_eq!(
            cx.windows().len(),
            1,
            "OpenAbout global handler should open window when none exist"
        );
    });
}

#[test]
fn native_menu_mode_repositions_workspace_button_and_equalizes_fullscreen_insets() {
    use gpui::{Modifiers, px};
    use inviscid::app::ActiveMenu;
    use inviscid::ui::WindowTitleBar;

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));

    cx.update(|_, cx| {
        let titlebar = app.read(cx).titlebar().clone();
        titlebar.update(cx, |tb, cx| {
            tb.set_use_native_menu_bar(true, cx);
            tb.set_left_padding_override(Some(WindowTitleBar::left_padding_for(true, false)), cx);
        });
    });
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("app_menu_hamburger_btn").is_none(),
        "hamburger menu button must be hidden in native menu bar mode"
    );

    cx.update(|window, cx| {
        window.dispatch_action(Box::new(ToggleMenu(ActiveMenu::Inviscid)), cx);
    });
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| app.read(cx).active_menu().is_none()),
        "text menus must not open in-window when native menu bar mode is active"
    );

    let windowed_ws = cx
        .debug_bounds("workspace_selector_btn")
        .expect("workspace selector bounds in macOS windowed mode");
    assert_eq!(windowed_ws.origin.x, px(78.0));
    assert_eq!(windowed_ws.origin.y, px(6.0));

    cx.simulate_click(windowed_ws.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| app.read(cx).active_menu()),
        Some(ActiveMenu::Workspace)
    );
    cx.simulate_click(windowed_ws.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(cx.update(|_, cx| app.read(cx).active_menu().is_none()));

    cx.update(|_, cx| {
        let titlebar = app.read(cx).titlebar().clone();
        titlebar.update(cx, |tb, cx| {
            tb.set_left_padding_override(Some(WindowTitleBar::left_padding_for(true, true)), cx);
        });
    });
    cx.run_until_parked();

    let fullscreen_ws = cx
        .debug_bounds("workspace_selector_btn")
        .expect("workspace selector bounds in macOS fullscreen mode");
    assert_eq!(fullscreen_ws.origin.x, px(6.0));
    assert_eq!(fullscreen_ws.origin.y, px(6.0));
    assert_eq!(
        fullscreen_ws.origin.x, fullscreen_ws.origin.y,
        "fullscreen workspace button left edge inset must equal top edge inset"
    );
}

#[test]
fn native_menus_migrate_all_menus_sync_state_and_memoize() {
    use gpui::{OsAction, OwnedMenuItem, SystemMenuType};
    use inviscid::app::NativeMenuWindowSnapshot;
    use inviscid::editor::RenderMode;
    use inviscid::i18n::{LanguagePreference, LocaleId, LocaleManager};

    let mut tcx = TestAppContext::single();
    init_test_globals(&mut tcx);

    tcx.update(|cx| {
        inviscid::app::actions::register_global_actions(cx);
        cx.set_global(LocaleManager::new(
            LanguagePreference::Locale(LocaleId::En),
            None,
        ));

        let initial_snapshot = NativeMenuWindowSnapshot {
            cur_render_mode: Some(RenderMode::LivePreview),
            is_sidebar_visible: Some(true),
            can_export: false,
        };
        assert!(inviscid::app::sync_native_menus_with_window_state(
            initial_snapshot,
            cx
        ));
        assert!(
            !inviscid::app::sync_native_menus_with_window_state(initial_snapshot, cx),
            "repeated sync with identical state must be a no-op"
        );

        let menus = cx.get_menus().expect("TestPlatform should record menus");
        let top_names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(
            top_names,
            vec!["Inviscid", "File", "Edit", "View", "Theme", "Window"]
        );

        // Inviscid menu: Services + Hide/HideOthers/ShowAll + trailing Separator/Quit
        let app_menu = &menus[0];
        assert!(app_menu.items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::SystemMenu(os_menu) if os_menu.menu_type == SystemMenuType::Services
        )));
        for has_action in [
            |a: &dyn gpui::Action| a.as_any().is::<Hide>(),
            |a: &dyn gpui::Action| a.as_any().is::<HideOthers>(),
            |a: &dyn gpui::Action| a.as_any().is::<ShowAll>(),
        ] {
            assert!(app_menu.items.iter().any(|item| matches!(
                item,
                OwnedMenuItem::Action { action, .. } if has_action(action.as_ref())
            )));
        }
        assert!(matches!(
            &app_menu.items[app_menu.items.len() - 2],
            OwnedMenuItem::Separator
        ));
        assert!(matches!(
            app_menu.items.last().unwrap(),
            OwnedMenuItem::Action { action, .. } if action.as_any().is::<Quit>()
        ));

        // File menu: Export disabled when can_export is false
        let file_menu = &menus[1];
        for (name, is_expected) in [
            ("Export as HTML...", true),
            ("Export as PDF...", true),
        ] {
            assert!(file_menu.items.iter().any(|item| matches!(
                item,
                OwnedMenuItem::Action { name: n, disabled, .. } if n == name && *disabled == is_expected
            )));
        }

        // Edit menu: OS actions + Find/Replace/Find in Files/Next/Prev
        let edit_menu = &menus[2];
        for expected in [
            OsAction::Undo,
            OsAction::Redo,
            OsAction::Cut,
            OsAction::Copy,
            OsAction::Paste,
            OsAction::SelectAll,
        ] {
            assert!(edit_menu.items.iter().any(|item| matches!(
                item,
                OwnedMenuItem::Action { os_action: Some(os), .. } if *os == expected
            )));
        }
        for pred in [
            |a: &dyn gpui::Action| a.as_any().is::<FindInDocument>(),
            |a: &dyn gpui::Action| a.as_any().is::<ReplaceInDocument>(),
            |a: &dyn gpui::Action| a.as_any().is::<FindInWorkspace>(),
            |a: &dyn gpui::Action| a.as_any().is::<FindNext>(),
            |a: &dyn gpui::Action| a.as_any().is::<FindPrevious>(),
        ] {
            assert!(edit_menu.items.iter().any(|item| matches!(
                item,
                OwnedMenuItem::Action { action, .. } if pred(action.as_ref())
            )));
        }

        // View menu: checkmarks match snapshot
        let view_menu = &menus[3];
        assert!(view_menu.items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::Action { action, checked: true, .. }
                if action.as_any().is::<ToggleSidebar>()
        )));
        assert!(view_menu.items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::Action { action, checked: true, .. }
                if action.as_any().downcast_ref::<SetRenderMode>() == Some(&SetRenderMode(RenderMode::LivePreview))
        )));
        assert!(view_menu.items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::Action { action, checked: false, .. }
                if action.as_any().downcast_ref::<SetRenderMode>() == Some(&SetRenderMode(RenderMode::Source))
        )));
        assert!(view_menu.items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::Action { action, checked: false, .. }
                if action.as_any().is::<ToggleFpsDisplay>()
        )));

        // Theme menu: all themes listed, only active theme checked
        let theme_menu = &menus[4];
        let theme_count = cx.global::<ThemeManager>().list_themes().len();
        assert_eq!(theme_menu.items.len(), theme_count);
        let checked_themes: Vec<&str> = theme_menu
            .items
            .iter()
            .filter_map(|item| match item {
                OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(checked_themes, vec!["Dracula"]);

        // Window menu: Minimize, Zoom, ToggleFullScreen
        let window_menu = &menus[5];
        for pred in [
            |a: &dyn gpui::Action| a.as_any().is::<MinimizeWindow>(),
            |a: &dyn gpui::Action| a.as_any().is::<ZoomWindow>(),
            |a: &dyn gpui::Action| a.as_any().is::<ToggleFullScreen>(),
        ] {
            assert!(window_menu.items.iter().any(|item| matches!(
                item,
                OwnedMenuItem::Action { action, .. } if pred(action.as_ref())
            )));
        }

        // Dispatching SelectTheme switches global theme and rebuilds checked state
        cx.dispatch_action(&SelectTheme("Nord".to_string()));
        assert_eq!(cx.global::<ThemeManager>().theme().name, "Nord");
        let menus_after = cx.get_menus().unwrap();
        let checked_after: Vec<&str> = menus_after[4]
            .items
            .iter()
            .filter_map(|item| match item {
                OwnedMenuItem::Action {
                    name,
                    checked: true,
                    ..
                } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(checked_after, vec!["Nord"]);

        // Updating window snapshot triggers rebuild and reflects can_export / Source mode
        let updated_snapshot = NativeMenuWindowSnapshot {
            cur_render_mode: Some(RenderMode::Source),
            is_sidebar_visible: Some(false),
            can_export: true,
        };
        assert!(inviscid::app::sync_native_menus_with_window_state(
            updated_snapshot,
            cx
        ));
        let menus_updated = cx.get_menus().unwrap();
        assert!(menus_updated[1].items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::Action { name, disabled: false, .. } if name == "Export as HTML..."
        )));
        assert!(menus_updated[3].items.iter().any(|item| matches!(
            item,
            OwnedMenuItem::Action { action, checked: true, .. }
                if action.as_any().downcast_ref::<SetRenderMode>() == Some(&SetRenderMode(RenderMode::Source))
        )));

        // Keymap rebuild bumps generation and forces menu resync
        let cfg = cx.global::<AppConfig>().clone();
        inviscid::app::actions::apply_configured_keys(&cfg, cx);
        assert!(inviscid::app::sync_native_menus_with_window_state(
            updated_snapshot,
            cx
        ));
    });

    // Export action availability tracks active editor readiness (drives AppKit validateMenuItem:)
    let (app, cx) = tcx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(!window.is_action_available(&ExportHtml, cx));
        assert!(!window.is_action_available(&ExportPdf, cx));
        assert!(window.is_action_available(&MinimizeWindow, cx));
        assert!(window.is_action_available(&ZoomWindow, cx));
        assert!(window.is_action_available(&ToggleFullScreen, cx));
    });

    cx.update(|_, cx| {
        let workspace = app.read(cx).workspace().clone();
        workspace.update(cx, |ws, cx| ws.new_tab(cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(window.is_action_available(&ExportHtml, cx));
        assert!(window.is_action_available(&ExportPdf, cx));
    });
}
