use gpui::{Modifiers, TestAppContext};
use inviscid::app::actions::{ReloadPlugins, RunPluginCommand};
use inviscid::app::{ActiveMenu, InviscidWindow};
use inviscid::buffer::LineSource;
use inviscid::config::{AppConfig, PluginsConfig};
use inviscid::plugins::PluginManager;
use inviscid::theme::ThemeManager;

fn write_protocol_command_plugin(
    root: &std::path::Path,
    id: &str,
    cmd_id: &str,
    replacement: &str,
) {
    let plugin_dir = root.join(id);
    std::fs::create_dir_all(&plugin_dir).unwrap();
    let json = format!(
        r#"{{"ok":true,"data":{{"replace_document":"{replacement}","message":"Transformed"}}}}"#
    );
    let wasm = wat::parse_str(format!(
        r#"
        (module
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 1024))
            (data (i32.const 0) "{escaped}")
            (func (export "inviscid_alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "inviscid_dealloc") (param i32 i32))
            (func (export "inviscid_invoke") (param i32 i32) (result i64)
                (i64.or (i64.shl (i64.const 0) (i64.const 32))
                        (i64.const {len}))
            )
        )
        "#,
        escaped = json.replace('"', "\\\""),
        len = json.len(),
    ))
    .unwrap();
    std::fs::write(plugin_dir.join("plugin.wasm"), wasm).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        format!(
            r#"
api_version = 1
id = "{id}"
name = "Test Plugin {id}"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "plugin.wasm"

[[contributions.exporters]]
id = "docx"
label = "Word (.docx)"
extensions = ["docx"]

[[contributions.commands]]
id = "{cmd_id}"
label = "Transform Document"
scope = "document"
"#
        ),
    )
    .unwrap();
}

#[gpui::test]
fn plugin_menu_items_command_execution_undo_and_reload(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let plugins_root = temp.path().join("plugins");
    std::fs::create_dir_all(&plugins_root).unwrap();
    write_protocol_command_plugin(
        &plugins_root,
        "test_demo_proto",
        "transform",
        "AFTER PLUGIN",
    );

    let mut cfg = AppConfig::default();
    cfg.plugins.extra_dirs.push(plugins_root.clone());
    let mgr =
        PluginManager::from_dirs_for_config(vec![plugins_root.clone()], PluginsConfig::default());

    cx.update(|cx| {
        cx.set_global(ThemeManager::from_config(&cfg));
        inviscid::app::actions::bind_default_bindings(cx);
        inviscid::app::actions::register_global_actions(cx);
        cx.set_global(mgr.clone());
        cx.set_global(cfg);
    });

    let (app, cx) = cx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    let editor = cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.new_tab(cx));
        let editor = ws.read(cx).active_editor().unwrap().clone();
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("BEFORE");
            });
        });
        editor
    });
    cx.run_until_parked();

    // Plugin exporter appears flat in the File menu on non-macOS dropdowns.
    #[cfg(not(target_os = "macos"))]
    {
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.set_active_menu(Some(ActiveMenu::File), cx);
            });
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("menu_item_plugin_export_plugin:test_demo_proto:docx")
                .is_some(),
            "expected plugin exporter menu item in File menu"
        );
        assert!(cx.debug_bounds("menu_item_Export as HTML...").is_some());
        assert!(cx.debug_bounds("menu_item_Export as PDF...").is_some());

        // Plugin exporter is disabled while editor is read-only.
        cx.update(|_, cx| {
            editor.update(cx, |ed, cx| {
                ed.toggle_read_only();
                cx.notify();
            });
        });
        cx.run_until_parked();
        let pos = cx
            .debug_bounds("menu_item_plugin_export_plugin:test_demo_proto:docx")
            .unwrap()
            .center();
        cx.simulate_click(pos, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| app.read(cx).active_menu()),
            Some(ActiveMenu::File)
        );

        // Restore ready buffer for command test.
        let doc_path = temp.path().join("ready.md");
        std::fs::write(&doc_path, "BEFORE").unwrap();
        cx.update(|_, cx| {
            let ws = app.read(cx).workspace().clone();
            ws.update(cx, |ws, cx| ws.open_file(doc_path, cx));
            app.update(cx, |app, cx| app.close_menu(cx));
        });
        cx.run_until_parked();
    }

    let active_editor = cx.update(|_, cx| {
        app.read(cx)
            .workspace()
            .read(cx)
            .active_editor()
            .unwrap()
            .clone()
    });

    let before_text = cx.read(|cx| {
        inviscid::plugins::snapshot_to_string(&active_editor.read(cx).buffer().source_snapshot())
    });
    assert_eq!(before_text, "BEFORE");

    // Execute plugin command via action dispatch and verify undo restores original text.
    cx.dispatch_action(RunPluginCommand(
        "plugin:test_demo_proto:transform".to_string(),
    ));
    cx.run_until_parked();

    let after_text = cx.read(|cx| {
        inviscid::plugins::snapshot_to_string(&active_editor.read(cx).buffer().source_snapshot())
    });
    assert_eq!(after_text, "AFTER PLUGIN");

    cx.update(|_, cx| {
        active_editor.update(cx, |ed, cx| ed.undo(cx));
    });
    cx.run_until_parked();

    let undone_text = cx.read(|cx| {
        inviscid::plugins::snapshot_to_string(&active_editor.read(cx).buffer().source_snapshot())
    });
    assert_eq!(undone_text, "BEFORE");

    // Verify ReloadPlugins discovers a newly added plugin and increments generation.
    let gen_before = mgr.generation();
    write_protocol_command_plugin(&plugins_root, "test_second_proto", "run", "SECOND");
    cx.dispatch_action(ReloadPlugins);
    cx.run_until_parked();
    assert!(mgr.generation() > gen_before);
    assert!(
        mgr.exporter_by_id("plugin:test_second_proto:docx")
            .is_some()
    );
}
