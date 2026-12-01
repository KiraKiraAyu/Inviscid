use super::{Editor, SourceLine};
use crate::buffer::TextBuffer;
use gpui::{AppContext, Bounds, point, px, size};
use std::sync::Arc;

#[gpui::test]
fn large_structural_edits_converge_to_eager_geometry(cx: &mut gpui::TestAppContext) {
    let text = format!(
        "# heading\n\n> quote\n> next\n\n```unknown_phase_g\ncode\n```\n\n$$\nx\n$$\n\n| a |\n| --- |\n| b |\n\n{}",
        "paragraph\n".repeat(20_000)
    );
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _| {
        ed.measure_all_pending_for_test();
        for (line, insertion) in [
            (2, "\n"),
            (5, "```\n"),
            (10, "$$\n"),
            (14, "> "),
            (16, "| c |\n"),
        ] {
            ed.buffer
                .set_cursor(crate::buffer::Position::new(SourceLine::new(line), 0));
            ed.layout_stats.set(super::super::LayoutStats::default());
            ed.buffer.insert_text(insertion);
            ed.prepare_viewport_layout();
            assert_eq!(ed.layout_stats.get().full_rebuilds, 0);
            assert!(ed.layout_stats.get().lines_measured <= 128);
        }
        ed.measure_all_pending_for_test();
        let layout = ed.layout_snapshot();
        let eager = ed.eager_metrics_for_test();
        for row in 0..eager.len() {
            assert_eq!(layout.metrics.height(row), eager.height(row), "row {row}");
            assert_eq!(layout.metrics.top(row), eager.top(row), "row {row}");
        }
    });
}

#[gpui::test]
fn shrinking_documents_keep_windowed_parsing(cx: &mut gpui::TestAppContext) {
    let text = "paragraph\n".repeat(20_000);
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _| {
        let old = ed.layout_snapshot();
        ed.buffer.set_selection(crate::buffer::Selection {
            anchor: crate::buffer::Position::new(SourceLine::new(0), 0),
            head: crate::buffer::Position::new(SourceLine::new(19_999), 9),
        });
        ed.buffer.insert_text("small");
        ed.prepare_viewport_layout();
        let layout = ed.layout_snapshot();
        assert!(layout.parsed_lines.is_windowed());
        assert_eq!(layout.metrics, ed.eager_metrics_for_test());
        assert_eq!(old.parsed_lines.row(0).unwrap().raw_text, "paragraph");
    });
}

#[gpui::test]
fn grammar_completions_only_reparse_matching_code_blocks(cx: &mut gpui::TestAppContext) {
    let _syntax_lock = crate::syntax::registry::TEST_GLOBAL_SYNTAX_LOCK.read();
    for count in [100, 20_000] {
        let text = format!(
            "```json\n{{\"x\":1}}\n```\n```unknown_phase_g\nplain\n```\n{}",
            "paragraph\n".repeat(count)
        );
        let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
        editor.update(cx, |ed, _| {
            ed.ensure_layout_cache();
            ed.layout_stats.set(super::super::LayoutStats::default());
            crate::syntax::registry::register_global_wasm_grammar(
                "json",
                include_bytes!("../../../tests/fixtures/tree-sitter-json.wasm"),
                None,
            )
            .unwrap();
            ed.prepare_viewport_layout();
            let stats = ed.layout_stats.get();
            assert_eq!(stats.full_rebuilds, 0);
            assert!(stats.lines_measured <= 3, "{stats:?}");
            assert!(stats.lines_scanned <= 3, "{stats:?}");
            assert!(
                ed.layout_snapshot()
                    .parsed_lines
                    .row(1)
                    .unwrap()
                    .spans
                    .iter()
                    .any(|span| span.syntax_token.is_some())
            );
        });
    }
}

#[gpui::test]
fn large_blank_runs_and_quote_edges_match_eager_after_edits(cx: &mut gpui::TestAppContext) {
    let text = format!(
        "intro\n{}> first\n> second\n\n| a |\n| --- |\n| b |\n{}",
        "\n".repeat(60),
        "paragraph\n".repeat(20_000)
    );
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _| {
        ed.measure_all_pending_for_test();
        for (line, insertion) in [(20, "\n"), (62, "> \n"), (65, "| c |\n")] {
            ed.buffer
                .set_cursor(crate::buffer::Position::new(SourceLine::new(line), 0));
            ed.layout_stats.set(super::super::LayoutStats::default());
            ed.buffer.insert_text(insertion);
            ed.prepare_viewport_layout();
            assert_eq!(ed.layout_stats.get().full_rebuilds, 0);
            assert!(ed.layout_stats.get().lines_measured <= 128);
            ed.measure_all_pending_for_test();
            let layout = ed.layout_snapshot();
            let eager = ed.eager_metrics_for_test();
            for row in 0..eager.len() {
                assert_eq!(
                    layout.metrics.height(row),
                    eager.height(row),
                    "edit {line}, row {row}"
                );
            }
        }
    });
}

#[gpui::test]
fn windowed_ime_preedit_reaches_cached_render_rows(cx: &mut gpui::TestAppContext) {
    use crate::editor::shaping::{LineShapingContext, build_line_runs};
    use crate::theme::DEFAULT_THEME;
    use gpui::TextStyle;

    let text = "paragraph\n".repeat(20_000);
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _| {
        ed.ensure_layout_cache();
        let initial_rebuilds = ed.layout_stats.get().full_rebuilds;

        ed.marked_range = Some(1..4);
        ed.ensure_layout_cache();
        assert_eq!(ed.layout_stats.get().full_rebuilds, initial_rebuilds);

        let layout = ed.layout_snapshot();
        let row0 = layout.parsed_lines.row(0).unwrap();
        let row1 = layout.parsed_lines.row(1).unwrap();
        let row0_ptr: *const _ = &*row0;

        assert_eq!(ed.ime_preedit_on_line(SourceLine::new(0)), Some((1, 4)));
        assert_eq!(ed.ime_preedit_on_line(SourceLine::new(1)), None);

        let scx0 = LineShapingContext::new(&DEFAULT_THEME, None, false, true, 1)
            .with_ime_preedit(ed.ime_preedit_on_line(SourceLine::new(0)));
        let (text0, runs0) = build_line_runs(&row0.spans, scx0, None, &TextStyle::default());
        assert_eq!(text0, "paragraph");
        assert!(runs0.iter().any(|run| run.underline.is_some()));

        let scx1 = LineShapingContext::new(&DEFAULT_THEME, None, false, false, 0)
            .with_ime_preedit(ed.ime_preedit_on_line(SourceLine::new(1)));
        let (_, runs1) = build_line_runs(&row1.spans, scx1, None, &TextStyle::default());
        assert!(runs1.iter().all(|run| run.underline.is_none()));

        drop(row0);
        drop(row1);
        drop(layout);

        // Clearing marked_range updates layout without invalidating ParsedLineStore or rebuilding.
        ed.marked_range = None;
        ed.ensure_layout_cache();
        assert_eq!(ed.layout_stats.get().full_rebuilds, initial_rebuilds);
        let cleared_layout = ed.layout_snapshot();
        let cleared_row0 = cleared_layout.parsed_lines.row(0).unwrap();
        assert!(std::ptr::eq(row0_ptr, &*cleared_row0));
        assert_eq!(ed.ime_preedit_on_line(SourceLine::new(0)), None);
    });
}

#[gpui::test]
fn image_completions_remeasure_only_matching_rows(cx: &mut gpui::TestAppContext) {
    for count in [100, 20_000] {
        let url = format!("https://example.invalid/phase-g-editor-{count}.png");
        let text = format!("![image]({url})\n{}", "paragraph\n".repeat(count));
        let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
        editor.update(cx, |ed, _| {
            ed.ensure_layout_cache();
            let old = ed.layout_snapshot();
            let old_height = old.metrics.height(0);
            ed.layout_stats.set(super::super::LayoutStats::default());
            crate::http::mark_url_loaded_with_size(&url, Some((123, 321)));
            ed.prepare_viewport_layout();
            let stats = ed.layout_stats.get();
            assert_eq!(stats.full_rebuilds, 0);
            assert_eq!(stats.lines_measured, 1, "{stats:?}");
            assert_eq!(old.metrics.height(0), old_height);
            assert_ne!(ed.layout_snapshot().metrics.height(0), old_height);
            ed.layout_stats.set(super::super::LayoutStats::default());
            crate::http::record_image_size("https://example.invalid/unrelated.png", 42, 24);
            ed.prepare_viewport_layout();
            assert_eq!(ed.layout_stats.get().lines_measured, 0);
        });
    }
}

#[gpui::test]
fn structural_edits_match_full_layout_without_rebuilds(cx: &mut gpui::TestAppContext) {
    let text = "# heading\n\nparagraph\n\n> quote\n> next\n\n| a | b |\n| --- | --- |\n| c | d |\n\n```text\ncode\n```\n\n$$\nx + y\n$$\n";
    for mode in [
        crate::editor::RenderMode::Source,
        crate::editor::RenderMode::LivePreview,
    ] {
        let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(text, None), cx));
        editor.update(cx, |ed, _| {
            ed.render_mode = mode;
            ed.ensure_layout_cache();
            let mut seed = 0x93d7_412b_u64;
            for step in 0..96 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let line = (seed >> 32) as usize % ed.buffer.line_count();
                ed.buffer
                    .set_cursor(crate::buffer::Position::new(SourceLine::new(line), 0));
                let insert = ["\n", "```\n", "$$\n", "> ", "| a |\n", "text"][step % 6];
                ed.layout_stats.set(super::super::LayoutStats::default());
                ed.buffer.insert_text(insert);
                ed.prepare_viewport_layout();
                assert_eq!(
                    ed.layout_stats.get().full_rebuilds,
                    0,
                    "step {step}: {insert:?}"
                );
                ed.measure_all_pending_for_test();
                let layout = ed.layout_snapshot();
                let eager = ed.eager_metrics_for_test();
                for row in 0..eager.len() {
                    assert_eq!(
                        layout.metrics.height(row),
                        eager.height(row),
                        "step {step}, row {row}: {insert:?}"
                    );
                    assert_eq!(
                        layout.metrics.top(row),
                        eager.top(row),
                        "step {step}, row {row}: {insert:?}"
                    );
                }
                let expected = crate::markdown::MarkdownScanner::scan_document(&ed.buffer.lines());
                for (row, expected) in expected.iter().enumerate() {
                    assert_eq!(
                        &*layout.parsed_lines.row(row).unwrap(),
                        expected,
                        "step {step}, row {row}"
                    );
                }
            }
        });
    }
}

#[gpui::test]
fn opening_large_documents_keeps_parsing_and_storage_local(cx: &mut gpui::TestAppContext) {
    let text = "paragraph\n".repeat(200_000);
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _| {
        ed.ensure_layout_cache();
        assert!(
            ed.layout_stats.get().lines_scanned <= 512,
            "{:?}",
            ed.layout_stats.get()
        );
        assert!(ed.layout_snapshot().parsed_lines.resident_rows() <= 2048);
        ed.buffer
            .set_cursor(crate::buffer::Position::new(SourceLine::new(100_000), 0));
        ed.layout_stats.set(super::super::LayoutStats::default());
        ed.buffer.insert_text("\n");
        ed.prepare_viewport_layout();
        assert_eq!(ed.layout_stats.get().full_rebuilds, 0);
        assert!(ed.layout_stats.get().lines_scanned <= 1024);
        assert!(ed.layout_stats.get().lines_measured <= 128);
    });
}

#[gpui::test]
fn editing_a_large_paragraph_keeps_height_measurement_local(cx: &mut gpui::TestAppContext) {
    let text = "paragraph with words\n".repeat(20_000);
    for mode in [
        crate::editor::RenderMode::Source,
        crate::editor::RenderMode::LivePreview,
    ] {
        for insertion in ["changed ", "first\nsecond"] {
            let editor =
                cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
            editor.update(cx, |ed, _| {
                ed.render_mode = mode;
                ed.ensure_layout_cache();
                ed.scroll.set_direct(px(400_000.0), px(1_000_000.0));
                ed.prepare_viewport_layout();
                let before = ed.first_visible_source_line().unwrap();
                let before_y = ed
                    .line_screen_bounds(before, ed.viewport_bounds_val())
                    .origin
                    .y;
                ed.buffer
                    .set_cursor(crate::buffer::Position::new(SourceLine::new(10_000), 0));
                ed.layout_stats.set(super::super::LayoutStats::default());
                ed.buffer.insert_text(insertion);
                ed.prepare_viewport_layout();
                assert_eq!(ed.layout_stats.get().full_rebuilds, 0);
                assert!(
                    ed.layout_stats.get().lines_measured <= 128,
                    "{:?}",
                    ed.layout_stats.get()
                );
                assert!(ed.layout_snapshot().metrics.unmeasured_count() > 19_000);
                let after = SourceLine::new(before.index() + usize::from(insertion.contains('\n')));
                assert_eq!(ed.first_visible_source_line(), Some(after));
                assert!(
                    (ed.line_screen_bounds(after, ed.viewport_bounds_val())
                        .origin
                        .y
                        - before_y)
                        .abs()
                        < px(0.01)
                );
                ed.measure_all_pending_for_test();
                let layout = ed.layout_snapshot();
                let eager = ed.eager_metrics_for_test();
                assert_eq!(layout.metrics, eager);
            });
        }
    }
}

#[gpui::test]
fn viewport_updates_reuse_validation_and_separator_storage(cx: &mut gpui::TestAppContext) {
    let text = "paragraph\n".repeat(20_000);
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _cx| {
        ed.ensure_layout_cache();
        let old = ed.layout_snapshot();
        ed.layout_validation_scans.set(0);
        ed.scroll.set_direct(px(1200.0), px(100_000.0));
        ed.prepare_viewport_layout();
        let current = ed.layout_snapshot();
        assert_eq!(ed.layout_validation_scans.get(), 0);
        assert_eq!(old.separators.as_ptr(), current.separators.as_ptr());
        assert!(Arc::ptr_eq(&old.quote_ranges, &current.quote_ranges));
    });
}

#[gpui::test]
fn view_changes_reuse_parsing_and_measure_only_viewport(cx: &mut gpui::TestAppContext) {
    let text = "# heading\n\n> quote\n> next\n\n| a | b |\n| --- | --- |\n| c | d |\n\nparagraph with words\n".repeat(2100);
    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, _| {
        ed.viewport_bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(700.0)));
        ed.ensure_layout_cache();
        let parsed = ed.layout_snapshot().parsed_lines.clone();
        for change in 0..6 {
            ed.layout_stats.set(super::super::LayoutStats::default());
            match change {
                0 => ed.viewport_bounds.size.width = px(600.0),
                1 => ed.font_size = 21.0,
                2 => ed.line_height = 1.9,
                3 => ed.soft_wrap = false,
                4 => ed.fold_internal(SourceLine::new(0), SourceLine::new(10_000)),
                5 => {
                    ed.unfold_internal(SourceLine::new(0));
                }
                _ => unreachable!(),
            }
            ed.prepare_viewport_layout();
            let stats = ed.layout_stats.get();
            assert!(stats.lines_scanned <= 768, "change {change}: {stats:?}");
            assert_eq!(stats.full_rebuilds, 0, "change {change}: {stats:?}");
            assert!(stats.lines_measured <= 128, "change {change}: {stats:?}");
            assert!(parsed.shares_storage_with(&ed.layout_snapshot().parsed_lines));
            ed.measure_all_pending_for_test();
            let layout = ed.layout_snapshot();
            let eager = ed.eager_metrics_for_test();
            assert_eq!(layout.metrics, eager, "change {change}");
            for line in 0..eager.len() {
                assert_eq!(layout.metrics.top(line), eager.top(line));
            }
        }
    });
}

#[gpui::test]
fn editing_prose_near_fences_only_rescans_local_slice_and_keeps_windows(
    cx: &mut gpui::TestAppContext,
) {
    let mut text = String::from("# Heading\n\nParagraph zero\n\n");
    for i in 0..8 {
        text.push_str(&format!(
            "```rust\nfn block_{i}() -> usize {{ {i} }}\n```\n\nLine between {i}\n\n"
        ));
    }
    text.push_str(&"trailing line\n".repeat(1200));

    let editor = cx.new(|cx| Editor::new_with_buffer(TextBuffer::from_str(&text, None), cx));
    editor.update(cx, |ed, cx| {
        ed.viewport_bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(700.0)));
        ed.ensure_layout_cache();
        // Prime window 0..256 and window 768..1024
        let _ = ed.layout_snapshot().parsed_lines.row(800);
        let far_win_before = ed
            .layout_snapshot()
            .parsed_lines
            .snapshot_windows()
            .into_iter()
            .find(|w| w.range.start == 768)
            .unwrap();

        ed.layout_stats.set(super::super::LayoutStats::default());
        ed.perform_edit(cx, |ed| {
            ed.buffer_mut()
                .set_cursor(crate::buffer::Position::new(SourceLine::new(2), 0));
            ed.buffer_mut().insert_text("Inserted line\n");
        });
        let layout = ed.layout_snapshot();
        let stats = ed.layout_stats.get();
        assert_eq!(stats.full_rebuilds, 0);
        assert!(
            stats.lines_scanned <= 8,
            "prose edit must not rescan 256-row window or fenced blocks: {stats:?}"
        );
        let far_win_after = layout
            .parsed_lines
            .snapshot_windows()
            .into_iter()
            .find(|w| w.range.start == 769)
            .unwrap();
        assert!(Arc::ptr_eq(&far_win_before.rows, &far_win_after.rows));
        assert_eq!(
            layout.parsed_lines.row(2).unwrap().raw_text,
            "Inserted line"
        );
    });
}
