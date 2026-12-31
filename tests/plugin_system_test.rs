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

fn wat_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Builds a `protocol_v1` module returning `resp_a` by default, or `resp_b` when the
/// incoming request JSON contains the ASCII byte sequence `needle`.
fn make_branching_proto_wasm(needle: &str, resp_a: &str, resp_b: &str) -> Vec<u8> {
    let mut checks = String::new();
    for (offset, b) in needle.bytes().enumerate() {
        checks.push_str(&format!(
            "(i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const {offset}))) (i32.const {b})) "
        ));
    }
    let cond = checks.split_whitespace().collect::<Vec<_>>().join(" ");
    // Fold comparisons with `i32.and`.
    let n = needle.len();
    let mut expr = format!(
        "(i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const 0))) (i32.const {}))",
        needle.as_bytes()[0]
    );
    for (offset, b) in needle.bytes().enumerate().skip(1) {
        expr = format!(
            "(i32.and {expr} (i32.eq (i32.load8_u (i32.add (local.get $i) (i32.const {offset}))) (i32.const {b})))"
        );
    }
    let _ = cond;
    wat::parse_str(format!(
        r#"
        (module
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 2048))
            (data (i32.const 0) "{esc_a}")
            (data (i32.const 1024) "{esc_b}")
            (func (export "inviscid_alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "inviscid_dealloc") (param i32 i32))
            (func (export "inviscid_invoke") (param $req_ptr i32) (param $req_len i32) (result i64)
                (local $i i32)
                (local $end i32)
                (local.set $i (local.get $req_ptr))
                (local.set $end (i32.add (local.get $req_ptr) (local.get $req_len)))
                (block $done
                    (loop $scan
                        (br_if $done (i32.gt_u (i32.add (local.get $i) (i32.const {n})) (local.get $end)))
                        (if {expr}
                            (then
                                (return (i64.or (i64.shl (i64.const 1024) (i64.const 32))
                                                (i64.const {len_b})))))
                        (local.set $i (i32.add (local.get $i) (i32.const 1)))
                        (br $scan)
                    )
                )
                (i64.or (i64.shl (i64.const 0) (i64.const 32))
                        (i64.const {len_a}))
            )
        )
        "#,
        esc_a = wat_escape(resp_a),
        esc_b = wat_escape(resp_b),
        len_a = resp_a.len(),
        len_b = resp_b.len(),
    ))
    .unwrap()
}

#[gpui::test]
fn command_palette_filters_and_executes_plugin_command(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let plugins_root = temp.path().join("plugins");
    std::fs::create_dir_all(&plugins_root).unwrap();
    write_protocol_command_plugin(&plugins_root, "palette_demo", "magic", "PALETTE APPLIED");

    let cfg = AppConfig::default();
    let mgr =
        PluginManager::from_dirs_for_config(vec![plugins_root.clone()], PluginsConfig::default());

    cx.update(|cx| {
        cx.set_global(ThemeManager::from_config(&cfg));
        inviscid::app::actions::bind_default_bindings(cx);
        inviscid::app::actions::register_global_actions(cx);
        cx.set_global(mgr);
        cx.set_global(cfg);
    });

    let (app, cx) = cx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    let doc_path = temp.path().join("doc.md");
    std::fs::write(&doc_path, "INITIAL").unwrap();
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(doc_path, cx));
    });
    cx.run_until_parked();

    cx.dispatch_action(inviscid::app::actions::OpenCommandPalette);
    cx.run_until_parked();

    let palette = cx.read(|cx| {
        app.read(cx)
            .command_palette()
            .cloned()
            .expect("palette open")
    });
    cx.update(|_, cx| {
        palette.update(cx, |p, cx| {
            p.set_query("Transform Document", cx);
            assert!(
                p.filtered_entries()
                    .iter()
                    .any(|e| e.id == "plugin:palette_demo:magic")
            );
            p.execute_selected(cx);
        });
    });
    cx.run_until_parked();

    assert!(!cx.read(|cx| app.read(cx).is_command_palette_open()));
    let text = cx.read(|cx| {
        let ed = app
            .read(cx)
            .workspace()
            .read(cx)
            .active_editor()
            .unwrap()
            .clone();
        inviscid::plugins::snapshot_to_string(&ed.read(cx).buffer().source_snapshot())
    });
    assert_eq!(text, "PALETTE APPLIED");
}

#[gpui::test]
fn plugin_sidebar_panel_renders_ui_tree_and_dispatches_actions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let plugins_root = temp.path().join("plugins");
    let plugin_dir = plugins_root.join("panel_demo");
    std::fs::create_dir_all(&plugin_dir).unwrap();

    let initial_resp = r#"{"ok":true,"data":{"ui":{"type":"column","children":[{"type":"heading","text":"Overview","level":2},{"type":"key_value","key":"State","value":"Initial"},{"type":"button","id":"refresh","label":"Bump","primary":true,"action_id":"bump"}]}}}"#;
    let bumped_resp = r#"{"ok":true,"data":{"ui":{"type":"column","children":[{"type":"heading","text":"Overview","level":2},{"type":"key_value","key":"State","value":"Bumped"}]},"replace_document":"FROM PANEL"}}"#;
    std::fs::write(
        plugin_dir.join("panel.wasm"),
        make_branching_proto_wasm("bump", initial_resp, bumped_resp),
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("plugin.toml"),
        r#"
api_version = 1
id = "panel_demo"
name = "Panel Demo"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "panel.wasm"

[[contributions.ui_panels]]
id = "overview"
title = "Overview"
"#,
    )
    .unwrap();

    let cfg = AppConfig::default();
    let mgr = PluginManager::from_dirs_for_config(vec![plugins_root], PluginsConfig::default());

    cx.update(|cx| {
        cx.set_global(ThemeManager::from_config(&cfg));
        inviscid::app::actions::bind_default_bindings(cx);
        inviscid::app::actions::register_global_actions(cx);
        cx.set_global(mgr);
        cx.set_global(cfg);
    });

    let (app, cx) = cx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    let doc_path = temp.path().join("doc.md");
    std::fs::write(&doc_path, "BEFORE PANEL").unwrap();
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(doc_path, cx));
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("sidebar_plugins_btn").is_some());
    cx.dispatch_action(inviscid::app::actions::OpenPluginPanel(
        "plugin:panel_demo:overview".to_string(),
    ));
    cx.run_until_parked();

    let btn_bounds = cx
        .debug_bounds("plugin_ui_btn_refresh")
        .expect("expected declarative plugin button");
    cx.simulate_click(btn_bounds.center(), Modifiers::default());
    cx.run_until_parked();

    let text = cx.read(|cx| {
        let ed = app
            .read(cx)
            .workspace()
            .read(cx)
            .active_editor()
            .unwrap()
            .clone();
        inviscid::plugins::snapshot_to_string(&ed.read(cx).buffer().source_snapshot())
    });
    assert_eq!(text, "FROM PANEL");
}

#[gpui::test]
fn plugin_status_item_updates_live_and_two_phase_prompt_modal_submits(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let plugins_root = temp.path().join("plugins");

    // 1. Plugin that updates a status bar item via host_call("ui.set_status_item").
    let status_dir = plugins_root.join("status_demo");
    std::fs::create_dir_all(&status_dir).unwrap();
    let host_req = r#"{"op":"ui.set_status_item","id":"counter","text":"42 words"}"#;
    let cmd_resp = r#"{"ok":true,"data":{"message":"Status updated"}}"#;
    let status_wasm = wat::parse_str(format!(
        r#"
        (module
            (import "inviscid" "host_call" (func $host_call (param i32 i32) (result i64)))
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 1024))
            (data (i32.const 0) "{esc_host}")
            (data (i32.const 256) "{esc_resp}")
            (func (export "inviscid_alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "inviscid_dealloc") (param i32 i32))
            (func (export "inviscid_invoke") (param i32 i32) (result i64)
                (drop (call $host_call (i32.const 0) (i32.const {host_len})))
                (i64.or (i64.shl (i64.const 256) (i64.const 32)) (i64.const {resp_len}))
            )
        )
        "#,
        esc_host = wat_escape(host_req),
        host_len = host_req.len(),
        esc_resp = wat_escape(cmd_resp),
        resp_len = cmd_resp.len(),
    ))
    .unwrap();
    std::fs::write(status_dir.join("status.wasm"), status_wasm).unwrap();
    std::fs::write(
        status_dir.join("plugin.toml"),
        r#"
api_version = 1
id = "status_demo"
name = "Status Demo"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "status.wasm"

[[contributions.commands]]
id = "tick"
label = "Update Counter"
scope = "any"

[[contributions.status_items]]
id = "counter"
label = "Counter"
initial_text = "0 words"
alignment = "right"
command_id = "tick"
"#,
    )
    .unwrap();

    // 2. Two-phase prompt command plugin.
    let prompt_dir = plugins_root.join("prompt_demo");
    std::fs::create_dir_all(&prompt_dir).unwrap();
    let phase1 = r#"{"ok":true,"data":{"prompt":{"title":"Options","fields":[{"id":"label","label":"Label","kind":"text","required":true}]},"prompt_state":"step1"}}"#;
    let phase2 = r#"{"ok":true,"data":{"replace_document":"PROMPT DONE"}}"#;
    std::fs::write(
        prompt_dir.join("prompt.wasm"),
        make_branching_proto_wasm("step1", phase1, phase2),
    )
    .unwrap();
    std::fs::write(
        prompt_dir.join("plugin.toml"),
        r#"
api_version = 1
id = "prompt_demo"
name = "Prompt Demo"
version = "0.1.0"
runtime = "protocol_v1"
entrypoint = "prompt.wasm"

[[contributions.commands]]
id = "ask"
label = "Ask User"
scope = "document"
"#,
    )
    .unwrap();

    let cfg = AppConfig::default();
    let mgr = PluginManager::from_dirs_for_config(vec![plugins_root], PluginsConfig::default());

    cx.update(|cx| {
        cx.set_global(ThemeManager::from_config(&cfg));
        inviscid::app::actions::bind_default_bindings(cx);
        inviscid::app::actions::register_global_actions(cx);
        cx.set_global(mgr.clone());
        cx.set_global(cfg);
    });

    let (app, cx) = cx.add_window_view(|_, cx| InviscidWindow::new(cx));
    cx.run_until_parked();

    let doc_path = temp.path().join("doc.md");
    std::fs::write(&doc_path, "START").unwrap();
    cx.update(|_, cx| {
        let ws = app.read(cx).workspace().clone();
        ws.update(cx, |ws, cx| ws.open_file(doc_path, cx));
    });
    cx.run_until_parked();

    // Verify status item exists and updates live on command execution.
    assert!(
        cx.debug_bounds("plugin_status_item_plugin:status_demo:counter")
            .is_some()
    );
    assert_eq!(mgr.status_items()[0].text, "0 words");

    cx.dispatch_action(RunPluginCommand("plugin:status_demo:tick".to_string()));
    cx.run_until_parked();
    assert_eq!(mgr.status_items()[0].text, "42 words");

    // Verify two-phase prompt modal opens, validates/submits, and updates document.
    cx.dispatch_action(RunPluginCommand("plugin:prompt_demo:ask".to_string()));
    cx.run_until_parked();
    let modal = cx.read(|cx| {
        app.read(cx)
            .plugin_form_modal()
            .cloned()
            .expect("modal open")
    });
    cx.update(|_, cx| {
        modal.update(cx, |m, cx| {
            m.set_field_value("label", serde_json::json!("hello"), cx);
            m.submit(cx);
        });
    });
    cx.run_until_parked();

    assert!(!cx.read(|cx| app.read(cx).is_plugin_form_modal_open()));
    let text = cx.read(|cx| {
        let ed = app
            .read(cx)
            .workspace()
            .read(cx)
            .active_editor()
            .unwrap()
            .clone();
        inviscid::plugins::snapshot_to_string(&ed.read(cx).buffer().source_snapshot())
    });
    assert_eq!(text, "PROMPT DONE");
}

#[test]
#[ignore = "requires local pandoc.wasm installed in AppConfig::plugins_dir()"]
fn real_pandoc_wasm_roundtrip_smoke() {
    let mgr = PluginManager::from_config(&AppConfig::default());
    assert!(
        mgr.exporter_by_id("plugin:pandoc:docx").is_some(),
        "expected plugin:pandoc:docx exporter (install pandoc.wasm + plugin.toml in {:?})",
        AppConfig::plugins_dir()
    );
    assert!(
        mgr.importer_by_id("plugin:pandoc:docx").is_some(),
        "expected plugin:pandoc:docx importer"
    );

    let temp = tempfile::tempdir().unwrap();
    let docx_path = temp.path().join("smoke.docx");
    let docx_path_warm = temp.path().join("smoke_warm.docx");
    let lines = vec![
        "# Hello Pandoc".to_string(),
        "".to_string(),
        "This is **bold** text exported through WASM.".to_string(),
        "".to_string(),
        "| Col A | Col B |".to_string(),
        "| ----- | ----- |".to_string(),
        "| 1     | 2     |".to_string(),
        "".to_string(),
        "```mermaid".to_string(),
        "flowchart LR".to_string(),
        "    A[Start] --> B[End]".to_string(),
        "```".to_string(),
    ];
    let snapshot = lines.source_snapshot();

    eprintln!("[pandoc-smoke] starting cold docx export...");
    let t0 = std::time::Instant::now();
    mgr.execute_exporter(
        "plugin:pandoc:docx",
        &inviscid::plugins::PluginExportRequest {
            snapshot: snapshot.clone(),
            title: "Smoke Test".to_string(),
            doc_path: None,
            collocated_mode: false,
            workspace_root: None,
            target_path: docx_path.clone(),
            cancel: None,
        },
    )
    .expect("cold pandoc docx export failed");
    let cold_elapsed = t0.elapsed();
    eprintln!("[pandoc-smoke] cold docx export finished in {cold_elapsed:?}");

    let bytes = std::fs::read(&docx_path).unwrap();
    assert!(
        bytes.starts_with(b"PK\x03\x04"),
        "docx must be a zip archive"
    );
    assert!(
        bytes.len() > 1000,
        "expected docx > 1000 bytes, got {}",
        bytes.len()
    );

    eprintln!(
        "[pandoc-smoke] starting docx import ({} bytes)...",
        bytes.len()
    );
    let t_imp = std::time::Instant::now();
    let imported = mgr
        .execute_importer(
            "plugin:pandoc:docx",
            &inviscid::plugins::PluginImportRequest {
                source_path: docx_path,
                cancel: None,
            },
        )
        .expect("pandoc docx import failed");
    eprintln!(
        "[pandoc-smoke] docx import finished in {:?} ({} bytes markdown)",
        t_imp.elapsed(),
        imported.markdown.len()
    );
    assert!(
        imported.markdown.contains("Hello Pandoc"),
        "imported markdown missing heading:\n{}",
        imported.markdown
    );

    eprintln!("[pandoc-smoke] starting warm docx export...");
    let t1 = std::time::Instant::now();
    mgr.execute_exporter(
        "plugin:pandoc:docx",
        &inviscid::plugins::PluginExportRequest {
            snapshot,
            title: "Smoke Test Warm".to_string(),
            doc_path: None,
            collocated_mode: false,
            workspace_root: None,
            target_path: docx_path_warm,
            cancel: None,
        },
    )
    .expect("warm pandoc docx export failed");
    let warm_elapsed = t1.elapsed();
    eprintln!("[pandoc-smoke] warm docx export finished in {warm_elapsed:?}");

    println!(
        "Pandoc smoke OK: docx={} bytes, cold={cold_elapsed:?}, warm={warm_elapsed:?}",
        bytes.len()
    );
}
