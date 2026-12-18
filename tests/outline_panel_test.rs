use std::fs;

use gpui::{ScrollDelta, ScrollEvent, TestAppContext, px};
use inviscid::app::Workspace;
use inviscid::app::workspace::{DEFAULT_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH, MIN_SIDEBAR_WIDTH};
use inviscid::buffer::{Position, SourceLine};
use inviscid::config::AppConfig;
use inviscid::theme::ThemeManager;

#[test]
fn outline_tracks_active_document_and_jumps_to_heading() {
    let mut cx = TestAppContext::single();
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let path =
        std::env::temp_dir().join(format!("inviscid_outline_test_{}.md", std::process::id()));
    fs::write(
        &path,
        format!(
            "# First\n\n## Second\nBody text\n{}",
            "More text\n".repeat(60)
        ),
    )
    .unwrap();

    let (workspace, cx) = cx.add_window_view(|_window, cx| Workspace::new(Some(path.clone()), cx));
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.active_sidebar(),
            Some(inviscid::app::SidebarView::Files)
        );
        assert!(!workspace.outline_visible());
    });

    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_outline_panel(window, cx)
        });
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(
            workspace.active_sidebar(),
            Some(inviscid::app::SidebarView::Files)
        );
        assert!(workspace.outline_visible());
        assert!(workspace.status_bar().read(cx).outline_visible());
    });

    workspace.read_with(cx, |workspace, cx| {
        let outline = workspace.outline_panel().read(cx);
        assert_eq!(
            outline
                .entries()
                .iter()
                .map(|entry| (entry.title.as_str(), entry.source_line.index()))
                .collect::<Vec<_>>(),
            [("First", 0), ("Second", 2)]
        );
    });

    let editor = workspace.read_with(cx, |workspace, _| {
        workspace.active_editor().unwrap().clone()
    });
    let second_heading_y = editor.read_with(cx, |editor, _| {
        editor.layout_snapshot().metrics.top(2).unwrap()
    });
    let wheel_event = ScrollEvent {
        delta: ScrollDelta::Pixels(gpui::Point::new(px(0.0), -second_heading_y)),
        ..Default::default()
    };
    editor.update(cx, |editor, cx| {
        editor.handle_scroll_wheel(&wheel_event, cx)
    });
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.scroll_state().current_scroll_top, second_heading_y);
    });
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(
            workspace.outline_panel().read(cx).active_line(),
            Some(SourceLine::new(2))
        );
    });

    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_outline_panel(window, cx)
        });
    });
    workspace.read_with(cx, |workspace, cx| {
        assert!(!workspace.outline_visible());
        assert!(!workspace.status_bar().read(cx).outline_visible());
        assert_eq!(
            workspace.active_sidebar(),
            Some(inviscid::app::SidebarView::Files)
        );
    });

    // Scroll back to top first, then jump to heading 2 via outline.
    let back_to_top = ScrollEvent {
        delta: ScrollDelta::Pixels(gpui::Point::new(px(0.0), second_heading_y)),
        ..Default::default()
    };
    editor.update(cx, |editor, cx| {
        editor.handle_scroll_wheel(&back_to_top, cx)
    });
    cx.run_until_parked();

    workspace.update(cx, |workspace, cx| {
        workspace.jump_to_outline(SourceLine::new(2), cx);
    });
    let anim_duration = editor.read_with(cx, |ed, _| ed.scroll_state().anim_duration);
    editor.update(cx, |ed, cx| {
        assert!(
            !ed.scroll_state_mut()
                .step_interpolation_with_elapsed(anim_duration)
        );
        cx.emit(inviscid::editor::EditorEvent::ScrollChanged);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        let editor = workspace.active_editor().unwrap().read(cx);
        assert_eq!(editor.cursor_pos(), Position::new(SourceLine::new(0), 0));
        let expected_top = (second_heading_y - px(24.0)).max(px(0.0));
        assert!(
            (f32::from(editor.scroll_state().current_scroll_top) - f32::from(expected_top)).abs()
                < 1.0,
            "expected scroll_top near {:?}, got {:?}",
            expected_top,
            editor.scroll_state().current_scroll_top
        );
        assert_eq!(
            workspace.outline_panel().read(cx).active_line(),
            Some(SourceLine::new(2))
        );
    });

    let _ = fs::remove_file(path);
}

#[test]
fn outline_panel_width_resizes_from_its_left_edge_and_resets() {
    let mut cx = TestAppContext::single();
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let (workspace, cx) = cx.add_window_view(|_window, cx| Workspace::new(None, cx));
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.outline_width(), px(DEFAULT_SIDEBAR_WIDTH));
        assert_eq!(workspace.sidebar_width(), px(DEFAULT_SIDEBAR_WIDTH));
    });

    workspace.update(cx, |workspace, cx| {
        workspace.start_outline_resize(px(600.0), cx);
        assert!(workspace.is_resizing_outline());
        assert!(!workspace.is_resizing_sidebar());
    });
    workspace.update(cx, |workspace, cx| {
        workspace.handle_outline_resize_drag(px(560.0), cx);
        assert_eq!(workspace.outline_width(), px(DEFAULT_SIDEBAR_WIDTH + 40.0));

        workspace.handle_outline_resize_drag(px(1000.0), cx);
        assert_eq!(workspace.outline_width(), px(MIN_SIDEBAR_WIDTH));
        workspace.finish_panel_resize(cx);

        workspace.set_outline_width(px(1200.0), cx);
        assert_eq!(workspace.outline_width(), px(MAX_SIDEBAR_WIDTH));
        workspace.reset_outline_width(cx);
        assert_eq!(workspace.outline_width(), px(DEFAULT_SIDEBAR_WIDTH));

        assert_eq!(workspace.sidebar_width(), px(DEFAULT_SIDEBAR_WIDTH));
    });
}

#[test]
fn outline_highlight_follows_viewport_line() {
    let mut cx = TestAppContext::single();
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let (workspace, cx) = cx.add_window_view(|_window, cx| Workspace::new(None, cx));
    let outline = workspace.read_with(cx, |workspace, _| workspace.outline_panel().clone());
    outline.update(cx, |outline, cx| {
        outline.set_document(
            &[
                "# First".to_string(),
                "body".to_string(),
                "## Second".to_string(),
                "body".to_string(),
                "## Third".to_string(),
            ],
            Some(SourceLine::new(0)),
            cx,
        );
        assert_eq!(outline.active_line(), Some(SourceLine::new(0)));

        outline.set_active_line(Some(SourceLine::new(4)), cx);
        assert_eq!(outline.active_line(), Some(SourceLine::new(4)));
    });
}

#[test]
fn outline_jump_blurs_editor_smooth_scrolls_to_top_and_keeps_highlight() {
    let mut cx = TestAppContext::single();
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let mut content = String::from("# Top\n\nIntro paragraph.\n\n");
    for i in 0..80 {
        content.push_str(&format!(
            "Paragraph line {i} with enough words to fill space.\n"
        ));
    }
    content.push_str("## Target Section\n\n");
    for i in 0..80 {
        content.push_str(&format!("Trailing line {i}.\n"));
    }
    content.push_str("## Bottom Section\n\nFinal line.\n");

    let path = std::env::temp_dir().join(format!(
        "inviscid_outline_blur_jump_test_{}.md",
        std::process::id()
    ));
    fs::write(&path, &content).unwrap();

    let (workspace, cx) = cx.add_window_view(|_window, cx| Workspace::new(Some(path.clone()), cx));
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_outline_panel(window, cx);
        });
    });
    cx.run_until_parked();

    let editor = workspace.read_with(cx, |ws, _| ws.active_editor().unwrap().clone());
    let editor_focus = editor.read_with(cx, |ed, cx| gpui::Focusable::focus_handle(ed, cx));
    let outline = workspace.read_with(cx, |ws, _| ws.outline_panel().clone());
    let outline_focus = outline.read_with(cx, |panel, cx| gpui::Focusable::focus_handle(panel, cx));

    // Focus the editor and verify cursor is active.
    cx.update(|window, cx| {
        window.focus(&editor_focus, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(editor_focus.is_focused(window));
        assert!(editor.read(cx).cursor_opacity() > 0.0);
    });

    // Simulate clicking an outline entry: outline gains focus (editor blurs + cursor hides)
    // and workspace smoothly scrolls viewport to the target heading without moving cursor.
    let target_line = outline.read_with(cx, |panel, _| panel.entries()[1].source_line);
    cx.update(|window, cx| {
        window.focus(&outline_focus, cx);
        workspace.update(cx, |workspace, cx| {
            workspace.jump_to_outline(target_line, cx);
        });
    });

    // Immediately after triggering jump: editor has lost focus, cursor is hidden & unmoved,
    // smooth scroll animation has started, and outline highlight is pinned on target_line.
    cx.update(|window, cx| {
        assert!(!editor_focus.is_focused(window));
        assert!(outline_focus.is_focused(window));
        let ed = editor.read(cx);
        assert_eq!(ed.cursor_opacity(), 0.0);
        assert!(!ed.has_blink_task());
        assert_eq!(ed.cursor_pos(), Position::new(SourceLine::new(0), 0));
        assert!(ed.scroll_state().is_animating());
        assert_eq!(outline.read(cx).active_line(), Some(target_line));
    });

    // Mid-flight during smooth scroll: highlight must remain pinned on target_line
    // even as `ScrollChanged` fires and `prepaint` measures intermediate lines.
    let anim_duration = editor.read_with(cx, |ed, _| ed.scroll_state().anim_duration);
    editor.update(cx, |ed, cx| {
        assert!(
            ed.scroll_state_mut()
                .step_interpolation_with_elapsed(anim_duration / 2)
        );
        cx.emit(inviscid::editor::EditorEvent::ScrollChanged);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |ws, cx| {
        assert_eq!(ws.outline_panel().read(cx).active_line(), Some(target_line));
    });

    // After smooth scroll finishes: target heading is aligned near viewport top (24px inset).
    editor.update(cx, |ed, cx| {
        assert!(
            !ed.scroll_state_mut()
                .step_interpolation_with_elapsed(anim_duration)
        );
        cx.emit(inviscid::editor::EditorEvent::ScrollChanged);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    editor.read_with(cx, |ed, _| {
        assert!(!ed.scroll_state().is_animating());
        let (line_top, _) = ed.get_line_y_range(target_line);
        let expected_top = line_top - px(24.0);
        assert!(
            (f32::from(ed.scroll_state().current_scroll_top) - f32::from(expected_top)).abs() < 1.0,
            "expected heading top {:?} aligned to scroll_top, got {:?}",
            expected_top,
            ed.scroll_state().current_scroll_top
        );
    });
    workspace.read_with(cx, |ws, cx| {
        assert_eq!(ws.outline_panel().read(cx).active_line(), Some(target_line));
    });

    // Manual wheel scroll back up releases pinned highlight and tracks viewport again.
    let wheel_up = ScrollEvent {
        delta: ScrollDelta::Pixels(gpui::Point::new(px(0.0), px(10_000.0))),
        ..Default::default()
    };
    editor.update(cx, |ed, cx| ed.handle_scroll_wheel(&wheel_up, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |ws, cx| {
        assert_eq!(
            ws.outline_panel().read(cx).active_line(),
            Some(SourceLine::new(0))
        );
    });

    let _ = fs::remove_file(path);
}

#[test]
fn outline_panel_auto_scrolls_to_keep_active_heading_visible() {
    let mut cx = TestAppContext::single();
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let mut content = String::new();
    for i in 0..80 {
        content.push_str(&format!("# Heading {i}\n"));
        for j in 0..10 {
            content.push_str(&format!("Body line {j} under heading {i}\n"));
        }
        content.push('\n');
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("outline_autoscroll.md");
    fs::write(&path, &content).unwrap();

    let (workspace, cx) = cx.add_window_view(|_window, cx| Workspace::new(Some(path), cx));
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| ws.toggle_outline_panel(window, cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    // Ensure the outline list has laid out with the loaded headings so viewport bounds are known.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let editor = workspace.read_with(cx, |ws, _| ws.active_editor().unwrap().clone());
    let outline = workspace.read_with(cx, |ws, _| ws.outline_panel().clone());
    let target_heading = outline.read_with(cx, |panel, _| panel.entries()[60].source_line);
    outline.read_with(cx, |panel, _| {
        assert_eq!(panel.scroll_offset_y(), px(0.0));
        assert!(panel.scroll_viewport_height() > px(0.0));
    });

    // Scrolling the editor near the 60th heading should update active_line and start
    // smooth-scrolling the outline sidebar down so heading #60 becomes visible.
    let target_y = editor.read_with(cx, |ed, _| {
        ed.layout_snapshot()
            .metrics
            .top(target_heading.index())
            .unwrap()
    });
    let wheel_down = ScrollEvent {
        delta: ScrollDelta::Pixels(gpui::Point::new(px(0.0), -(target_y - px(180.0)))),
        ..Default::default()
    };
    editor.update(cx, |ed, cx| ed.handle_scroll_wheel(&wheel_down, cx));
    cx.run_until_parked();

    let anim_duration = outline.read_with(cx, |panel, _| {
        assert_eq!(panel.active_line(), Some(target_heading));
        assert!(panel.is_scroll_animating());
        panel.scroll_anim_duration()
    });

    outline.update(cx, |panel, cx| {
        assert!(panel.step_scroll_animation(anim_duration / 2));
        cx.notify();
    });
    let mid_offset = outline.read_with(cx, |panel, _| panel.scroll_offset_y());
    assert!(mid_offset > px(0.0));

    outline.update(cx, |panel, cx| {
        assert!(!panel.step_scroll_animation(anim_duration));
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    workspace.read_with(cx, |ws, cx| {
        let panel = ws.outline_panel().read(cx);
        assert_eq!(panel.active_line(), Some(target_heading));
        assert!(!panel.is_scroll_animating());
        let scroll_y = panel.scroll_offset_y();
        let viewport_h = panel.scroll_viewport_height();
        let (row_top, row_bottom) = panel.row_y_range(60);
        assert!(
            scroll_y > px(0.0) && row_top >= scroll_y && row_bottom <= scroll_y + viewport_h,
            "expected heading #60 [{row_top:?}, {row_bottom:?}] within visible outline viewport [{scroll_y:?}, {:?}]",
            scroll_y + viewport_h
        );
    });

    // Jumping back to heading 0 updates active_line and smooth-scrolls the outline sidebar back up.
    workspace.update(cx, |ws, cx| {
        ws.jump_to_outline(SourceLine::new(0), cx);
    });
    let return_duration = outline.read_with(cx, |panel, _| {
        assert_eq!(panel.active_line(), Some(SourceLine::new(0)));
        assert!(panel.is_scroll_animating());
        panel.scroll_anim_duration()
    });
    outline.update(cx, |panel, cx| {
        assert!(!panel.step_scroll_animation(return_duration));
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |ws, cx| {
        let panel = ws.outline_panel().read(cx);
        assert_eq!(panel.active_line(), Some(SourceLine::new(0)));
        assert_eq!(panel.scroll_offset_y(), px(0.0));
    });
}
