use crate::buffer::SourceLine;
use crate::editor::{LineLayoutContext, get_line_layout_height};
use crate::markdown::{MarkdownScanner, is_syntactic_separator};

use gpui::px;

#[gpui::test]
fn ordinary_documents_parse_and_measure_only_the_viewport(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let text = "paragraph\n".repeat(1404);
    let editor = cx.new(|cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });
    editor.update(cx, |ed, _| {
        for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
            ed.render_mode = mode;
            ed.invalidate_layout_cache();
            ed.layout_stats.set(super::LayoutStats::default());
            ed.prepare_viewport_layout();
            let layout = ed.layout_snapshot();
            let stats = ed.layout_stats.get();
            assert!(stats.lines_scanned <= 512, "{stats:?}");
            assert!(stats.lines_measured <= 128, "{stats:?}");
            assert!(layout.parsed_lines.is_windowed());
            assert!(layout.metrics.unmeasured_count() > 1000);
        }
    });
}

#[gpui::test]
fn idle_frames_do_not_scan_offscreen_rows(cx: &mut gpui::TestAppContext) {
    let text = "paragraph\n".repeat(1404);
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let before = editor.read_with(cx, |ed, _| ed.layout_stats.get());
    for _ in 0..20 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
    }
    editor.read_with(cx, |ed, _| {
        let after = ed.layout_stats.get();
        assert_eq!(after.lines_scanned, before.lines_scanned);
        assert_eq!(after.lines_measured, before.lines_measured);
        assert!(ed.layout_snapshot().metrics.unmeasured_count() > 1000);
    });
}

#[gpui::test]
fn large_document_first_layout_measures_only_viewport(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let text = vec!["a short paragraph"; 200_000].join("\n");
    let editor = cx.new(|cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });
    editor.update(cx, |ed, _| {
        for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
            ed.render_mode = mode;
            ed.invalidate_layout_cache();
            ed.layout_stats.set(super::LayoutStats::default());
            let layout = ed.layout_snapshot();
            let stats = ed.layout_stats.get();
            assert!(stats.lines_scanned <= 512, "{stats:?}");
            assert!(stats.lines_measured <= 128, "{stats:?}");
            assert!(layout.metrics.unmeasured_count() >= 199_872);
        }
    });
}

#[gpui::test]
fn lazy_measurement_converges_and_preserves_visible_anchor(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let text =
        "# Heading\n\n> quote\n> next\n\n```rust\nlet x = 1;\n```\n\nlong paragraph with words\n"
            .repeat(2200);
    let editor = cx.new(|cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });
    editor.update(cx, |ed, _| {
        ed.ensure_layout_cache();
        let top = ed.layout_snapshot().metrics.top(10_000).unwrap() + px(3.0);
        ed.scroll.set_direct(top, px(1_000_000.0));
        let before = ed.layout_snapshot();
        let anchor = before.metrics.line_at_y(top).unwrap();
        let screen_y = before.metrics.top(anchor).unwrap() - top;
        drop(before);
        ed.prepare_viewport_layout();
        let layout = ed.layout_snapshot();
        assert!(
            (layout.metrics.top(anchor).unwrap() - ed.scroll.current_scroll_top - screen_y).abs()
                < px(0.01)
        );
        drop(layout);
        ed.measure_all_pending_for_test();
        let lazy = ed.layout_snapshot();
        let eager = ed.eager_metrics_for_test();
        assert_eq!(lazy.metrics, eager);
        for line in 0..eager.len() {
            assert_eq!(lazy.metrics.top(line), eager.top(line));
        }
        assert_eq!(lazy.metrics.unmeasured_count(), 0);
    });
}

#[gpui::test]
fn background_fingerprints_retry_after_edits_and_finish_idle(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let buffer = crate::buffer::TextBuffer::from_bytes(b"first\nsecond", None).unwrap();
    let editor = cx.new(|cx| super::Editor::new_with_buffer(buffer, cx));
    editor.update(cx, |editor, cx| {
        assert!(editor.fingerprint_task.is_some());
        editor.track_buffer_change(cx, |editor| {
            editor
                .buffer
                .record_single_line_edit(SourceLine::new(0), |line, _| *line = "other".into());
            editor.buffer.undo();
        });
        assert!(editor.is_dirty());
    });
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert!(editor.fingerprint_task.is_none());
        assert!(editor.buffer.fingerprint_job().is_none());
        assert!(!editor.is_dirty());
    });
}

#[gpui::test]
fn invalid_utf8_load_cannot_edit_or_overwrite_file(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.md");
    let original = [0xff, 0xfe, b'x'];
    std::fs::write(&path, original).unwrap();
    let editor = cx.new(|cx| super::Editor::new_with_path(path.clone(), cx));
    editor.update(cx, |editor, cx| {
        assert!(!editor.can_edit());
        editor.toggle_read_only();
        editor.toggle_read_only();
        assert!(!editor.can_edit());
        assert!(editor.save_file_async(cx).is_err());
        editor.save_file_as_async(path.clone(), cx).detach();
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[gpui::test]
fn large_document_layout_work_guards(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::editor::{Editor, LayoutStats};

    let (editor, cx) = cx.add_window_view(|_window, cx| Editor::new(cx));
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            let content = (0..20_000)
                .map(|line| if line % 2 == 0 { "paragraph" } else { "" })
                .collect::<Vec<_>>()
                .join("\n");
            for insertion in ["x", "\n", "```"] {
                ed.buffer = TextBuffer::from_str(&content, None);
                ed.buffer
                    .set_cursor(Position::new(SourceLine::new(10_000), 0));
                ed.invalidate_layout_cache();
                ed.layout_stats.set(LayoutStats::default());
                ed.ensure_layout_cache();
                let initial = ed.layout_stats.get();
                assert_eq!(initial.full_rebuilds, 1);
                assert!(initial.lines_scanned <= 512);
                assert!(initial.lines_measured <= 128);
                assert_eq!(initial.cache_deep_clones, 0);
                ed.layout_stats.set(LayoutStats::default());
                super::line_metrics::SUMMARY_WORK.set(0);
                ed.buffer.insert_text(insertion);
                ed.ensure_layout_cache();
                let stats = ed.layout_stats.get();
                if insertion == "x" {
                    assert_eq!(stats.full_rebuilds, 0);
                    assert!(stats.lines_scanned <= 512);
                    assert!(stats.lines_measured <= 128);
                    assert!(super::line_metrics::SUMMARY_WORK.get() < 2_000);
                } else {
                    assert_eq!(stats.full_rebuilds, 0);
                    assert!(stats.lines_scanned <= 512);
                    assert!(stats.lines_measured <= 128);
                }
                assert_eq!(stats.cache_deep_clones, 0);
            }

            ed.buffer = TextBuffer::from_str(&content, None);
            ed.buffer
                .set_cursor(Position::new(SourceLine::new(10_000), 0));
            ed.invalidate_layout_cache();
            ed.ensure_layout_cache();
            ed.layout_stats.set(LayoutStats::default());
            for line in 10_001..10_011 {
                ed.buffer
                    .set_cursor(Position::new(SourceLine::new(line), 0));
                ed.ensure_layout_cache();
            }
            let stats = ed.layout_stats.get();
            assert_eq!(stats.full_rebuilds, 0);
            assert!(stats.lines_scanned <= 512, "{stats:?}");
            assert!(stats.lines_measured <= 128, "{stats:?}");
            assert_eq!(stats.cache_deep_clones, 0);
        });
    });
}

#[gpui::test]
fn middle_code_block_newline_keeps_layout_and_height_index_work_local(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};
    use crate::editor::{Editor, LayoutStats};
    let content = format!(
        "{}```text\ncode\n```\n{}",
        "paragraph\n\n".repeat(5_000),
        "paragraph\n\n".repeat(5_000)
    );
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer
                .set_cursor(Position::new(SourceLine::new(10_001), 4));
            ed.ensure_layout_cache();
            ed.layout_stats.set(LayoutStats::default());
            super::line_metrics::SUMMARY_WORK.set(0);
            ed.buffer.insert_text("\n");
            let incremental = ed.layout_snapshot();
            let stats = ed.layout_stats.get();
            assert_eq!(stats.full_rebuilds, 0);
            assert!(stats.lines_scanned <= 4);
            assert!(stats.lines_measured <= 4);
            assert_eq!(stats.cache_deep_clones, 0);
            assert!(super::line_metrics::SUMMARY_WORK.get() < 2_000);
            drop(incremental);
            ed.measure_all_pending_for_test();
            let incremental = ed.layout_snapshot();
            ed.invalidate_layout_cache();
            ed.measure_all_pending_for_test();
            let eager = ed.layout_snapshot();
            assert_eq!(incremental.metrics, eager.metrics);
            assert_eq!(incremental.parsed_lines, eager.parsed_lines);
        });
    });
}

#[gpui::test]
fn cursor_layout_updates_reuse_storage_and_preserve_retained_snapshots(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};
    use crate::editor::{Editor, LayoutStats, RenderMode};
    use std::sync::Arc;

    let (editor, cx) = cx.add_window_view(|_window, cx| Editor::new(cx));
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            for mode in [RenderMode::Source, RenderMode::LivePreview] {
                ed.buffer = TextBuffer::from_str(
                    "# heading\n\ntext **bold** and `code`\n\n> quote\n> ## heading\n\nlast",
                    None,
                );
                ed.render_mode = mode;
                ed.invalidate_layout_cache();
                let snapshot = ed.layout_snapshot();
                let cache_ptr = Arc::as_ptr(&snapshot);
                drop(snapshot);
                ed.layout_stats.set(LayoutStats::default());
                ed.buffer.set_cursor(Position::new(SourceLine::new(0), 1));
                let moved = ed.layout_snapshot();
                assert_eq!(Arc::as_ptr(&moved), cache_ptr);
                assert_eq!(ed.layout_stats.get().cache_deep_clones, 0);
                drop(moved);

                let mut seed = 0x5eed_u64;
                for step in 0..100 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let line = (seed >> 32) as usize % ed.buffer.line_count();
                    let col =
                        ((seed >> 16) as usize % 4).min(ed.buffer.line_len(SourceLine::new(line)));
                    let retained = ed.layout_snapshot();
                    let old_metrics = retained.metrics.clone();
                    let old_active = (retained.active_line, retained.active_col);
                    ed.buffer
                        .set_cursor(Position::new(SourceLine::new(line), col));
                    if step % 7 == 0 {
                        ed.buffer.insert_text("x");
                    }
                    let incremental = ed.layout_snapshot();
                    assert_eq!(retained.metrics, old_metrics);
                    assert_eq!((retained.active_line, retained.active_col), old_active);
                    ed.invalidate_layout_cache();
                    let eager = ed.layout_snapshot();
                    assert_eq!(
                        incremental.metrics, eager.metrics,
                        "step {step}, mode {mode:?}"
                    );
                    assert_eq!(
                        incremental.metrics.total_height(),
                        eager.metrics.total_height()
                    );
                    assert_eq!(incremental.parsed_lines, eager.parsed_lines);
                }
            }
        });
    });
}

#[test]
fn math_editing_expands_all_source_lines_and_hides_both_delimiters() {
    let lines = vec!["$$".into(), "x +".into(), "y".into(), "$$".into()];
    let parsed = MarkdownScanner::scan_source(&lines);
    let editing = LineLayoutContext::live_preview(px(800.0)).with_math_block_editing(true);

    assert_eq!(
        get_line_layout_height(&lines, 0, &parsed[0], editing.clone()),
        px(0.0)
    );
    assert!(get_line_layout_height(&lines, 1, &parsed[1], editing.clone()) > px(0.0));
    assert!(get_line_layout_height(&lines, 2, &parsed[2], editing.clone()) > px(0.0));
    assert_eq!(
        get_line_layout_height(&lines, 3, &parsed[3], editing),
        px(0.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            1,
            &parsed[1],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );
}

#[test]
fn mermaid_preview_hides_fenced_source_until_the_block_is_active() {
    let lines = vec![
        "```mermaid".into(),
        "flowchart LR".into(),
        "A --> B".into(),
        "```".into(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let preview = LineLayoutContext::live_preview(px(800.0));

    assert!(get_line_layout_height(&lines, 0, &parsed[0], preview.clone()) > px(40.0));
    for idx in 1..=3 {
        assert_eq!(
            get_line_layout_height(&lines, idx, &parsed[idx], preview.clone()),
            px(0.0)
        );
    }

    let editing = preview.with_mermaid_block_editing(true);
    for idx in 0..lines.len() {
        assert!(get_line_layout_height(&lines, idx, &parsed[idx], editing.clone()) > px(0.0));
    }
}

#[test]
fn active_mermaid_source_line_layout_accounts_for_soft_wrapping() {
    let long_label = std::iter::repeat_n("long label", 40)
        .collect::<Vec<_>>()
        .join(" ");
    let lines = vec![
        "```mermaid".into(),
        "flowchart TD".into(),
        format!("A[{long_label}] --> B[end]"),
        "```".into(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(
        parsed[2].kind,
        crate::markdown::BlockKind::MermaidBlockContent
    );

    let wrapped = LineLayoutContext::live_preview(px(220.0))
        .with_mermaid_block_editing(true)
        .with_metrics(15.0, 1.6, true);
    let unwrapped = wrapped.clone().with_metrics(15.0, 1.6, false);

    assert!(
        get_line_layout_height(&lines, 2, &parsed[2], wrapped)
            > get_line_layout_height(&lines, 2, &parsed[2], unwrapped)
    );
}

#[test]
fn test_ime_preedit_occupies_inline_width_and_is_underlined() {
    use crate::editor::shaping::{LineShapingContext, build_line_runs};
    use crate::markdown::InlineSpan;
    use crate::theme::Theme;
    use gpui::TextStyle;

    let spans = [InlineSpan::plain("leftni right", (0, 12))];
    let theme = Theme::default();
    let scx = LineShapingContext::new(&theme, None, false, true, 4).with_ime_preedit(Some((4, 6)));
    let (line, runs) = build_line_runs(&spans, scx, None, &TextStyle::default());

    assert_eq!(line, "leftni right");
    assert_eq!(runs.len(), 3);
    assert!(runs[1].underline.is_some());
}

#[test]
fn test_line_layout_heights() {
    let lines = vec![
        "# Heading 1".to_string(),
        "".to_string(), // Syntactic separator (idx = 1)
        "## Heading 2".to_string(),
        "```rust".to_string(),
        "fn main() {}".to_string(),
        "```".to_string(),
        "---".to_string(),
        "- [ ] Task Item".to_string(),
        "Regular paragraph".to_string(),
        "".to_string(), // Trailing empty line created by Enter (idx = 9)
    ];

    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 10);

    // Verify syntactic separators
    assert!(is_syntactic_separator(&lines, SourceLine::new(1)));
    assert!(is_syntactic_separator(&lines, SourceLine::new(9)));

    // Live preview heights
    assert_eq!(
        get_line_layout_height(
            &lines,
            0,
            &parsed_doc[0],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(54.0)
    );
    // Syntactic separator between blocks is collapsed when inactive
    assert_eq!(
        get_line_layout_height(
            &lines,
            1,
            &parsed_doc[1],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );
    // When active, syntactic separator expands with caret height
    assert_eq!(
        get_line_layout_height(
            &lines,
            1,
            &parsed_doc[1],
            LineLayoutContext {
                is_active: true,
                ..LineLayoutContext::live_preview(px(800.0))
            },
        ),
        px(32.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            2,
            &parsed_doc[2],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(50.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            3,
            &parsed_doc[3],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(34.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            4,
            &parsed_doc[4],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(24.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            5,
            &parsed_doc[5],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(12.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            6,
            &parsed_doc[6],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(32.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            7,
            &parsed_doc[7],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(32.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            8,
            &parsed_doc[8],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(32.0)
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            9,
            &parsed_doc[9],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );

    // Test mid-document empty line creation (e.g. Paragraph + trailing separator + newly created empty line + Blockquote)
    let mid_doc_lines = vec![
        "Paragraph 1".to_string(),
        "".to_string(), // trailing separator after Paragraph 1 (idx = 1)
        "".to_string(), // newly created empty paragraph line (idx = 2)
        "> Quote".to_string(),
    ];
    // idx = 1 is a separator (trailing separator after non-empty Paragraph 1)
    assert!(is_syntactic_separator(&mid_doc_lines, SourceLine::new(1)));
    // idx = 2 is not a separator (preceded by empty line 1, intentional empty paragraph)
    assert!(!is_syntactic_separator(&mid_doc_lines, SourceLine::new(2)));

    // Source mode heights (fixed 24.0 per line)
    for (idx, parsed) in parsed_doc.iter().enumerate() {
        assert_eq!(
            get_line_layout_height(&lines, idx, parsed, LineLayoutContext::source(px(800.0)),),
            px(24.0)
        );
    }
}

#[test]
fn quote_layout_ranges_group_all_contiguous_quote_content() {
    let lines = vec![
        "outside".to_string(),
        "> # Heading".to_string(),
        "> - list item".to_string(),
        "> ```rust".to_string(),
        "> let value = 1;".to_string(),
        "> ```".to_string(),
        "> paragraph".to_string(),
        "after".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    assert_eq!(crate::editor::layout::quote_ranges(&parsed), vec![1..7]);
}

#[test]
fn test_empty_heading_converted_to_paragraph_no_spacing_jump() {
    let lines = vec![
        "Paragraph 1".to_string(), // idx = 0
        "".to_string(),            // idx = 1 (separator before heading)
        "".to_string(),            // idx = 2 (was "## ", now empty paragraph)
        "".to_string(),            // idx = 3 (separator before paragraph 2)
        "Paragraph 2".to_string(), // idx = 4
    ];
    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 5);

    // When cursor is on idx = 2 (active line = Some(2)), line 1 is recognized as separator (0px)
    assert_eq!(
        get_line_layout_height(
            &lines,
            1,
            &parsed_doc[1],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );
    // Line 2 is active line -> full height 32px
    assert_eq!(
        get_line_layout_height(
            &lines,
            2,
            &parsed_doc[2],
            LineLayoutContext {
                is_active: true,
                ..LineLayoutContext::live_preview(px(800.0))
            },
        ),
        px(32.0)
    );
    // Line 3 is before Paragraph 2 -> 0px
    assert_eq!(
        get_line_layout_height(
            &lines,
            3,
            &parsed_doc[3],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );

    let typed_lines = vec![
        "Paragraph 1".to_string(),
        "".to_string(),
        "a".to_string(),
        "".to_string(),
        "Paragraph 2".to_string(),
    ];
    let typed_parsed = MarkdownScanner::scan_source(&typed_lines);
    assert_eq!(
        get_line_layout_height(
            &typed_lines,
            1,
            &typed_parsed[1],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );
    assert_eq!(
        get_line_layout_height(
            &typed_lines,
            2,
            &typed_parsed[2],
            LineLayoutContext {
                is_active: true,
                ..LineLayoutContext::live_preview(px(800.0))
            },
        ),
        px(32.0)
    );
}

#[test]
fn test_link_only_paragraph_cursor_navigation_and_hit_testing() {
    use crate::editor::shaping::runs::visible_byte_to_raw_col_with_selection;

    let lines = vec!["[Inviscid](https://github.com)".to_string()];
    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 1);

    let spans = &parsed_doc[0].spans;
    let total_len = parsed_doc[0].raw_text.chars().count();
    assert_eq!(total_len, 30);

    // 1. Moving cursor to the right of the visible link in Live Preview (visible_byte == 8, total visible len of "Inviscid")
    // maps to the rightmost boundary of the link group: column 30 (`[Inviscid](https://github.com)|`)
    let end_col =
        visible_byte_to_raw_col_with_selection(8, spans, false, 0, false, total_len, false);
    assert_eq!(end_col, 30);

    // 2. Beyond visible length (e.g. visible_byte == 20): still maps to 30
    let beyond_col =
        visible_byte_to_raw_col_with_selection(20, spans, false, 0, false, total_len, false);
    assert_eq!(beyond_col, 30);

    // 3. At the start of the visible link (visible_byte == 0): maps to column 0 (`|[Inviscid](...)`)
    let start_col =
        visible_byte_to_raw_col_with_selection(0, spans, false, 0, false, total_len, false);
    assert_eq!(start_col, 0);

    // 4. In the middle of "Inviscid" (visible_byte == 3 at "Inv|iscid"): maps to column 4 (`[Inv|iscid](...)`)
    let mid_col =
        visible_byte_to_raw_col_with_selection(3, spans, false, 0, false, total_len, false);
    assert_eq!(mid_col, 4);
}

#[test]
fn test_resolve_image_source() {
    use crate::editor::render::image::resolve_image_source;
    use gpui::{ImageSource, Resource};
    use std::path::Path;

    // 1. Web URL
    let web_src = resolve_image_source(
        "https://www.testdomain.com/articles_assets/996188067/index.webp",
        None,
    );
    match web_src {
        ImageSource::Resource(Resource::Uri(uri)) => {
            assert_eq!(
                uri.as_ref(),
                "https://www.testdomain.com/articles_assets/996188067/index.webp"
            );
        }
        _ => panic!("Expected Resource::Uri"),
    }

    // 2. Local file path
    let local_src = resolve_image_source("C:/Users/photo.png", None);
    match local_src {
        ImageSource::Resource(Resource::Path(_)) => {}
        _ => panic!("Expected Resource::Path"),
    }

    // 3. file:// URI
    let file_uri_src = resolve_image_source("file:///C:/Users/photo.png", None);
    match file_uri_src {
        ImageSource::Resource(Resource::Path(_)) => {}
        _ => panic!("Expected Resource::Path"),
    }

    // 4. Relative image path with document base directory
    let doc_file = Path::new("D:/Notes/project/crypto.md");
    let rel_src = resolve_image_source("images/image_001.jpg", Some(doc_file));
    match rel_src {
        ImageSource::Resource(Resource::Path(p)) => {
            let p_str = p.to_string_lossy();
            assert!(p_str.contains("project") && p_str.contains("image_001.jpg"));
        }
        _ => panic!("Expected Resource::Path"),
    }
}

#[test]
fn test_drag_selection_head_marker_disclosure() {
    let lines = vec!["This is **bold** and *italic* text.".to_string()];
    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 1);

    let spans = &parsed_doc[0].spans;
    let is_active_line = true;
    let drag_head_col = 10;

    let bold_marker_1 = spans
        .iter()
        .find(|s| s.text == "**" && s.span_range.0 == 8)
        .unwrap();
    let bold_marker_2 = spans
        .iter()
        .find(|s| s.text == "**" && s.span_range.0 == 14)
        .unwrap();
    let italic_marker = spans
        .iter()
        .find(|s| s.text == "*" && s.span_range.0 == 21)
        .unwrap();

    // Bold markers are disclosed because drag head is inside group [8..16]
    assert!(bold_marker_1.is_visible(is_active_line, drag_head_col, false));
    assert!(bold_marker_2.is_visible(is_active_line, drag_head_col, false));

    // Italic marker is not disclosed because drag head is outside group [21..29]
    assert!(!italic_marker.is_visible(is_active_line, drag_head_col, false));
}

#[test]
fn test_image_active_cursor_placement() {
    use crate::editor::shaping::runs::visible_byte_to_raw_col_with_selection;

    let lines = vec!["![a](https://www.testdomain.com/index.webp)".to_string()];
    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 1);

    let spans = &parsed_doc[0].spans;
    let total_len = parsed_doc[0].raw_text.chars().count();

    assert_eq!(
        visible_byte_to_raw_col_with_selection(0, spans, true, 0, false, total_len, false),
        0
    );
    assert_eq!(
        visible_byte_to_raw_col_with_selection(2, spans, true, 2, false, total_len, false),
        2
    );
    assert_eq!(
        visible_byte_to_raw_col_with_selection(3, spans, true, 3, false, total_len, false),
        3
    );
    assert_eq!(
        visible_byte_to_raw_col_with_selection(15, spans, true, 15, false, total_len, false),
        15
    );

    let img_line =
        "![](https://www.testdomain.com/articles_assets/996188069/index.webp)".to_string();
    let img_doc = MarkdownScanner::scan_source(&[img_line]);
    let img_spans = &img_doc[0].spans;
    let img_total_len = img_doc[0].raw_text.chars().count();
    let i_col = img_doc[0].raw_text.find("/index.webp").unwrap() + 1;

    assert_eq!(
        visible_byte_to_raw_col_with_selection(
            i_col,
            img_spans,
            true,
            i_col,
            false,
            img_total_len,
            false
        ),
        i_col
    );
}

#[test]
fn test_image_shaping_style_consistency() {
    use crate::editor::RenderMode;
    use crate::editor::geometry::resolve_line_text_spec;
    use crate::theme::Theme;

    let theme = Theme::default();
    let lines = vec!["![](https://www.testdomain.com/index.webp)".to_string()];
    let parsed_doc = MarkdownScanner::scan_source(&lines);

    let spec = resolve_line_text_spec(
        &parsed_doc[0],
        RenderMode::LivePreview,
        px(800.0),
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &theme,
    );
    assert_eq!(spec.font_size, px(15.0));
    assert_eq!(spec.line_height, px(24.0));
    assert_eq!(spec.override_color, Some(theme.text_secondary));
}

#[test]
fn test_image_dimension_extraction_and_layout_height() {
    use crate::http::dimensions::extract_image_dimensions;

    // 1. Test PNG header parser: 1920x1080
    let mut png_bytes = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
    png_bytes.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
    png_bytes.extend_from_slice(&1920u32.to_be_bytes());
    png_bytes.extend_from_slice(&1080u32.to_be_bytes());
    png_bytes.extend_from_slice(&[8, 6, 0, 0, 0]);

    let dims = extract_image_dimensions(&png_bytes);
    assert_eq!(dims, Some((1920, 1080)));

    // 2. Test get_line_layout_height with recorded dimensions
    let test_url = "https://www.testdomain.com/test_1080p.png";
    crate::http::mark_url_loaded_with_size(test_url, Some((1920, 1080)));

    let lines = vec![format!("![]({})", test_url)];
    let parsed_doc = MarkdownScanner::scan_source(&lines);

    // With content_width = 800.0: expected image height = 1080 * 800 / 1920 = 450.0 px
    // Total height = base_h (38.0) + 450.0 + 12.0 = 500.0 px
    let h = get_line_layout_height(
        &lines,
        0,
        &parsed_doc[0],
        LineLayoutContext {
            is_active: true,
            ..LineLayoutContext::live_preview(px(800.0))
        },
    );
    assert_eq!(h, px(500.0));

    // 3. Test broken/failed image fallback card height (40px error card + 12px margins)
    let broken_url = "images/broken_non_existent.png";
    let broken_lines = vec![format!("![]({})", broken_url)];
    let broken_parsed = MarkdownScanner::scan_source(&broken_lines);

    // Inactive: base_h (8.0) + 40.0 (fallback card) + 12.0 (margins) = 60.0 px
    let h_broken_inactive = get_line_layout_height(
        &broken_lines,
        0,
        &broken_parsed[0],
        LineLayoutContext::live_preview(px(800.0)),
    );
    assert_eq!(h_broken_inactive, px(60.0));

    // Active: base_h (38.0) + 40.0 (fallback card) + 12.0 (margins) = 90.0 px
    let h_broken_active = get_line_layout_height(
        &broken_lines,
        0,
        &broken_parsed[0],
        LineLayoutContext {
            is_active: true,
            ..LineLayoutContext::live_preview(px(800.0))
        },
    );
    assert_eq!(h_broken_active, px(90.0));

    // 4. Test remote HTTP 404 failure transitions to 40px broken card
    let failed_remote_url = "https://example.com/non_existent_image_404.png";
    crate::http::mark_url_failed(failed_remote_url);
    let remote_fail_lines = vec![format!("![]({})", failed_remote_url)];
    let remote_fail_parsed = MarkdownScanner::scan_source(&remote_fail_lines);
    let h_remote_fail = get_line_layout_height(
        &remote_fail_lines,
        0,
        &remote_fail_parsed[0],
        LineLayoutContext::live_preview(px(800.0)),
    );
    assert_eq!(h_remote_fail, px(60.0));
}

#[test]
fn test_image_drag_selection_reveals_raw_markdown() {
    use crate::buffer::{Position, Selection};

    let lines = vec![
        "Paragraph before".to_string(),
        "![Banner](https://www.testdomain.com/banner.webp)".to_string(),
        "Paragraph after".to_string(),
    ];
    let parsed_doc = MarkdownScanner::scan_source(&lines);

    let selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 5),
        head: Position::new(crate::buffer::SourceLine::new(2), 3),
    };

    let (start, end) = selection.range();
    let img_line_idx = 1;

    let is_selected_line = img_line_idx >= start.line.index() && img_line_idx <= end.line.index();
    assert!(is_selected_line);

    let spans = &parsed_doc[1].spans;
    let is_active_caret = is_selected_line;

    for span in spans {
        assert!(span.is_visible(is_active_caret, 0, false));
    }
}

#[test]
fn test_multiline_selection_does_not_disclose_inactive_line_inline_markers() {
    let lines = vec![
        "Line 0 starting text".to_string(),
        "Line 1 with **bold** and *italic* words".to_string(),
        "Line 2 ending text".to_string(),
    ];
    let parsed_doc = MarkdownScanner::scan_source(&lines);

    let drag_head_col = 15;
    let is_active_line_1 = false;

    let spans_line_1 = &parsed_doc[1].spans;
    for span in spans_line_1 {
        if span.is_marker() {
            assert!(!span.is_visible(is_active_line_1, drag_head_col, false));
        } else if span.is_bold || span.is_italic {
            assert!(span.is_visible(is_active_line_1, drag_head_col, false));
        }
    }
}

#[test]
fn test_ime_composition_after_heading_prefix() {
    use crate::buffer::{Position, Selection, TextBuffer};

    let mut buffer = TextBuffer::new();
    let mut marked_range: Option<std::ops::Range<usize>> = None;

    // 1. User types "# "
    buffer.insert_text("# ");
    assert_eq!(buffer.lines(), &["# ", ""]);
    assert_eq!(
        buffer.selection(),
        Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2))
    );

    // 2. User types 'w' in Chinese IME (composition starts with "w")
    let range_1 = marked_range.clone().unwrap_or_else(|| {
        let head = buffer.pos_to_utf16_offset(crate::buffer::SourcePosition::from_position(
            buffer.cursor_pos(),
        ));
        let anchor = buffer.pos_to_utf16_offset(crate::buffer::SourcePosition::from_position(
            buffer.selection().anchor,
        ));
        head.min(anchor)..head.max(anchor)
    });
    let start_pos_1 = buffer.utf16_offset_to_pos(range_1.start);
    let end_pos_1 = buffer.utf16_offset_to_pos(range_1.end);
    buffer.set_selection(Selection {
        anchor: start_pos_1.to_position(),
        head: end_pos_1.to_position(),
    });
    buffer.insert_text("w");
    marked_range = Some(range_1.start..(range_1.start + 1));
    buffer.set_cursor(buffer.utf16_offset_to_pos(range_1.start + 1).to_position());

    assert_eq!(buffer.lines(), &["# w", ""]);
    assert_eq!(
        buffer.selection(),
        Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 3))
    );
    assert_eq!(marked_range, Some(2..3));

    // 3. User types 'o' in Chinese IME (composition updates to "wo")
    let range_2 = marked_range.clone().unwrap_or_else(|| {
        let head = buffer.pos_to_utf16_offset(crate::buffer::SourcePosition::from_position(
            buffer.cursor_pos(),
        ));
        let anchor = buffer.pos_to_utf16_offset(crate::buffer::SourcePosition::from_position(
            buffer.selection().anchor,
        ));
        head.min(anchor)..head.max(anchor)
    });
    assert_eq!(range_2, 2..3); // Replaces the marked "w" at 2..3
    let start_pos_2 = buffer.utf16_offset_to_pos(range_2.start);
    let end_pos_2 = buffer.utf16_offset_to_pos(range_2.end);
    buffer.set_selection(Selection {
        anchor: start_pos_2.to_position(),
        head: end_pos_2.to_position(),
    });
    buffer.insert_text("wo");
    marked_range = Some(range_2.start..(range_2.start + 2));
    buffer.set_cursor(buffer.utf16_offset_to_pos(range_2.start + 2).to_position());

    assert_eq!(buffer.lines(), &["# wo", ""]);
    assert_eq!(
        buffer.selection(),
        Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 4))
    );
    assert_eq!(marked_range, Some(2..4));

    // 4. User confirms Chinese character "我"
    let range_3 = marked_range.take().unwrap();
    let start_pos_3 = buffer.utf16_offset_to_pos(range_3.start);
    let end_pos_3 = buffer.utf16_offset_to_pos(range_3.end);
    buffer.set_selection(Selection {
        anchor: start_pos_3.to_position(),
        head: end_pos_3.to_position(),
    });
    buffer.insert_text("我");

    assert_eq!(buffer.lines(), vec!["# 我", ""]);
    assert_eq!(
        buffer.selection(),
        Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 3))
    );
    assert_eq!(marked_range, None);

    // Verify it is properly scanned as Heading 1
    let parsed_doc = MarkdownScanner::scan_source(&buffer.lines());
    assert_eq!(parsed_doc.len(), 2);
    match &parsed_doc[0].kind {
        crate::markdown::BlockKind::Heading { level } => {
            assert_eq!(*level, 1);
        }
        _ => panic!("Expected Heading 1"),
    }
}

#[test]
fn test_text_soft_wrapping_and_multiline_height() {
    use crate::editor::shaping::calculate_wrapped_visual_lines_with_runs_fallback;

    // 1. Short text fits in 1 line
    let short_text = "This is a short line.";
    let lines_short = calculate_wrapped_visual_lines_with_runs_fallback(
        short_text,
        &[],
        px(15.0),
        px(800.0),
        true,
        false,
    );
    assert_eq!(lines_short, 1);

    // 2. Long text overflowing 800px width wraps into multiple lines
    let long_chinese_text = "SMC (Smart Money Concepts，聪明钱概念）是一套起源于外汇机构交易圈的分析框架。它的核心假设只有一句话：市场的走向由机构主导，机构的行为留下了可识别的痕迹。与传统技术指标（MACD、RSI、布林带）不同，SMC 不看滞后的统计数据，它看的是价格结构本身——那些机构建仓时必然留下的指纹。";
    let lines_long = calculate_wrapped_visual_lines_with_runs_fallback(
        long_chinese_text,
        &[],
        px(15.0),
        px(800.0),
        true,
        false,
    );
    assert!(lines_long >= 3);

    // 3. Layout height scales proportionally with wrapped lines
    let lines_vec = vec![long_chinese_text.to_string()];
    let parsed_doc = MarkdownScanner::scan_source(&lines_vec);

    let h_live = get_line_layout_height(
        &lines_vec,
        0,
        &parsed_doc[0],
        LineLayoutContext::live_preview(px(800.0)),
    );
    // Height should be 8px padding + (lines_long * 24px)
    let expected_h = px(8.0) + px(24.0) * (lines_long as f32);
    assert_eq!(h_live, expected_h);
}

#[test]
fn test_table_row_layout_heights() {
    let lines = vec![
        "| Col 1 | Col 2 |".to_string(), // idx = 0 (Header)
        "| --- | --- |".to_string(),     // idx = 1 (Delimiter)
        "| A | B |".to_string(),         // idx = 2 (Data Row 1)
        "| C | D |".to_string(),         // idx = 3 (Last Data Row)
    ];

    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 4);

    // Live Preview:
    // Header row = 42px (34px cell + 8px top margin)
    assert_eq!(
        get_line_layout_height(
            &lines,
            0,
            &parsed_doc[0],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(42.0)
    );
    // Delimiter row = 0px (always visually collapsed)
    assert_eq!(
        get_line_layout_height(
            &lines,
            1,
            &parsed_doc[1],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(0.0)
    );
    // Intermediate Data row = 30px
    assert_eq!(
        get_line_layout_height(
            &lines,
            2,
            &parsed_doc[2],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(30.0)
    );
    // Last Data row = 38px (30px cell + 8px bottom margin)
    assert_eq!(
        get_line_layout_height(
            &lines,
            3,
            &parsed_doc[3],
            LineLayoutContext::live_preview(px(800.0)),
        ),
        px(38.0)
    );
}

#[test]
fn test_multiline_wrapped_table_row_layout_height() {
    let lines = vec![
        "| 特性 | 说明 |".to_string(),
        "| --- | --- |".to_string(),
        "| 链接 | [查看文档](https://github.com/long/url/that/wraps/to/multiple/lines) |"
            .to_string(),
    ];

    let parsed_doc = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed_doc.len(), 3);

    // When inactive: hidden markers -> 1 line height (38px with bottom margin)
    let h_inactive = get_line_layout_height(
        &lines,
        2,
        &parsed_doc[2],
        LineLayoutContext::live_preview(px(400.0)),
    );
    assert_eq!(h_inactive, px(38.0));

    // When active at col 10 (inside the link): link markdown syntax is disclosed, wrapping to multiple lines -> row height expands!
    let h_active = get_line_layout_height(
        &lines,
        2,
        &parsed_doc[2],
        LineLayoutContext {
            is_active: true,
            cursor_col: 10,
            ..LineLayoutContext::live_preview(px(400.0))
        },
    );
    assert!(
        h_active > px(38.0),
        "Table row height dynamically expands when cell wraps onto multiple lines"
    );
}

#[test]
fn test_empty_document_live_preview_cursor_cannot_land_on_trailing_separator() {
    use crate::buffer::{Position, TextBuffer};

    let mut buf = TextBuffer::new();
    assert_eq!(&buf.lines(), &["", ""]);

    // In Live Preview: line 0 is editable, line 1 is syntactic separator (collapsed to 0px)
    assert!(!is_syntactic_separator(&buf.lines(), SourceLine::new(0)));
    assert!(is_syntactic_separator(&buf.lines(), SourceLine::new(1)));

    // Navigating down from line 0 in Live Preview stays on line 0
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    // In Source mode, line 1 is accessible
    buf.move_down(false);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );
}

#[test]
fn test_ime_localized_text_for_range_accuracy() {
    let text = "Hello world!\n你好，世界！这是一段中文输入法测试。\nThird line here.\n";
    let buf = crate::buffer::TextBuffer::from_str(text, None);

    // Test single-line range (e.g. "你好，世界！")
    let start_pos = buf.utf16_offset_to_pos(13); // Start of second line
    assert_eq!(start_pos.line, SourceLine::new(1));
    assert_eq!(start_pos.col, 0);

    let end_pos = buf.utf16_offset_to_pos(19); // 6 chars: 你好，世界！
    assert_eq!(end_pos.line, SourceLine::new(1));
    assert_eq!(end_pos.col, 6);

    let line = &buf.lines()[1];
    let slice: String = line
        .chars()
        .skip(start_pos.col)
        .take(end_pos.col - start_pos.col)
        .collect();
    assert_eq!(slice, "你好，世界！");
}

#[test]
fn test_mouse_hit_testing_line_index_resolution() {
    use gpui::{Bounds, point, size};

    let lines = [
        "# Heading 1".to_string(),
        "First regular paragraph.".to_string(),
        "Second regular paragraph.".to_string(),
    ];
    let buf = crate::buffer::TextBuffer::from_str(&lines.join("\n"), None);
    let parsed_doc =
        std::sync::Arc::new(crate::markdown::MarkdownScanner::scan_source(&buf.lines()));

    let mut cache = crate::editor::layout::DocumentLayoutCache {
        parsed_lines: parsed_doc.clone().into(),
        ..Default::default()
    };

    let content_width = px(800.0);

    for (idx, parsed) in cache.parsed_lines.iter().enumerate() {
        let lcx = crate::editor::layout::LineLayoutContext::live_preview(content_width);
        let h = crate::editor::layout::get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        cache
            .metrics
            .splice(cache.metrics.len()..cache.metrics.len(), vec![h]);
    }

    // Document offsets:
    // Line 0 (Heading): y in [24.0, 78.0) (height 54.0)
    // Line 1 (Paragraph): y in [78.0, 110.0) (height 32.0)
    // Line 2 (Paragraph): y in [110.0, 142.0) (height 32.0)
    assert_eq!(cache.metrics.top(0).unwrap(), px(24.0));
    assert_eq!(cache.metrics.top(1).unwrap(), px(78.0));
    assert_eq!(cache.metrics.top(2).unwrap(), px(110.0));

    // Viewport layout: top in window coordinates is at 70px (TitleBar 36px + TabBar 34px)
    let viewport = Bounds {
        origin: point(px(0.0), px(70.0)),
        size: size(px(1000.0), px(700.0)),
    };
    let scroll_top = px(0.0);

    // Hit-testing helper simulating doc_y calculation
    let resolve_line = |point_y: gpui::Pixels, scroll: gpui::Pixels| -> usize {
        let doc_y = (point_y - viewport.origin.y + scroll).max(px(0.0));
        let idx = cache.metrics.offsets().partition_point(|&y| y <= doc_y);
        idx.saturating_sub(1).min(cache.parsed_lines.len() - 1)
    };

    // 1. Click on Line 0 (window Y = 70.0 + 24.0 + 10.0 = 104.0) -> Line 0
    assert_eq!(resolve_line(px(104.0), scroll_top), 0);

    // 2. Click on Line 1 (window Y = 70.0 + 78.0 + 10.0 = 158.0) -> Line 1
    assert_eq!(resolve_line(px(158.0), scroll_top), 1);

    // 3. Click on Line 2 (window Y = 70.0 + 110.0 + 10.0 = 190.0) -> Line 2
    assert_eq!(resolve_line(px(190.0), scroll_top), 2);

    // 4. Click in top padding (window Y = 70.0 + 10.0 = 80.0) -> snaps to Line 0
    assert_eq!(resolve_line(px(80.0), scroll_top), 0);

    // 5. With scroll offset = 50px:
    // Line 1 is now at doc_y = 78.0 -> window Y = 70.0 + 78.0 - 50.0 + 10.0 = 108.0
    assert_eq!(resolve_line(px(108.0), px(50.0)), 1);

    // Contrast with the previous bug where viewport.origin.y was 36px:
    let buggy_viewport_top = px(36.0);
    let click_bottom_of_line_0 = px(70.0 + 65.0); // 135px
    let correct_res = resolve_line(click_bottom_of_line_0, scroll_top);
    assert_eq!(correct_res, 0); // Correctly Line 0!
    let old_bug_res = {
        let d = (click_bottom_of_line_0 - buggy_viewport_top + scroll_top).max(px(0.0));
        cache
            .metrics
            .offsets()
            .partition_point(|&y| y <= d)
            .saturating_sub(1)
    };
    assert_eq!(old_bug_res, 1); // Reproduces the old bug where Line 0 was mapped to Line 1!
}

#[test]
fn test_source_mode_line_index_resolution() {
    use crate::editor::RenderMode;
    use gpui::{Bounds, point, size};

    let lines = [
        "fn main() {".to_string(),
        "    println!(\"Hello!\");".to_string(),
        "}".to_string(),
    ];
    let buf = crate::buffer::TextBuffer::from_str(&lines.join("\n"), None);
    let parsed_doc =
        std::sync::Arc::new(crate::markdown::MarkdownScanner::scan_source(&buf.lines()));

    let mut cache = crate::editor::layout::DocumentLayoutCache {
        parsed_lines: parsed_doc.clone().into(),
        render_mode: RenderMode::Source,
        ..Default::default()
    };

    let content_width = px(900.0);

    for (idx, parsed) in cache.parsed_lines.iter().enumerate() {
        let lcx = crate::editor::layout::LineLayoutContext::source(content_width);
        let h = crate::editor::layout::get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        cache
            .metrics
            .splice(cache.metrics.len()..cache.metrics.len(), vec![h]);
    }

    // In Source mode, every line height is exactly 24px
    assert_eq!(cache.metrics.height(0).unwrap(), px(24.0));
    assert_eq!(cache.metrics.height(1).unwrap(), px(24.0));
    assert_eq!(cache.metrics.height(2).unwrap(), px(24.0));

    let viewport = Bounds {
        origin: point(px(0.0), px(70.0)),
        size: size(px(1000.0), px(700.0)),
    };

    // Test line index mapping for all lines
    for line in 0..3 {
        let y_middle = px(70.0) + cache.metrics.top(line).unwrap() + px(12.0);
        let doc_y = (y_middle - viewport.origin.y).max(px(0.0));
        let idx = cache.metrics.offsets().partition_point(|&y| y <= doc_y);
        let resolved_line = idx.saturating_sub(1).min(cache.parsed_lines.len() - 1);
        assert_eq!(resolved_line, line, "Line {} should resolve exactly", line);
    }
}

#[test]
fn test_content_width_clamped_by_viewport_width() {
    // A very wide viewport must not produce an unbounded content column.
    let content_w = crate::editor::shaping::compute_content_width(
        px(1920.0),
        crate::editor::RenderMode::LivePreview,
    );
    assert!(content_w > px(0.0) && content_w <= px(860.0));
}

#[test]
fn test_hit_testing_monotonicity_and_strict_boundary_invariants() {
    let lines = [
        "# Chapter 1: Introduction".to_string(),
        "".to_string(), // Collapsed separator
        "This is a paragraph with several words for hit testing.".to_string(),
        "- [ ] First todo task item".to_string(),
        "- [x] Second completed task item".to_string(),
        "```rust".to_string(),
        "fn main() { println!(\"Hi\"); }".to_string(),
        "```".to_string(),
        "Final paragraph line.".to_string(),
    ];
    let buf = crate::buffer::TextBuffer::from_str(&lines.join("\n"), None);
    let parsed_doc =
        std::sync::Arc::new(crate::markdown::MarkdownScanner::scan_source(&buf.lines()));

    let mut cache = crate::editor::layout::DocumentLayoutCache {
        parsed_lines: parsed_doc.clone().into(),
        ..Default::default()
    };

    let content_width = px(800.0);

    for (idx, parsed) in cache.parsed_lines.iter().enumerate() {
        let lcx = crate::editor::layout::LineLayoutContext::live_preview(content_width);
        let h = crate::editor::layout::get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        cache
            .metrics
            .splice(cache.metrics.len()..cache.metrics.len(), vec![h]);
    }

    let viewport_top = px(70.0);

    let resolve = |win_y: gpui::Pixels, scroll: gpui::Pixels| -> usize {
        let doc_y = (win_y - viewport_top + scroll).max(px(0.0));
        let idx = cache
            .metrics
            .offsets()
            .partition_point(|&offset| offset <= doc_y);
        idx.saturating_sub(1).min(cache.parsed_lines.len() - 1)
    };

    // 1. Boundary & Exact interval mapping for each line
    for line_idx in 0..cache.parsed_lines.len() {
        let top = cache.metrics.top(line_idx).unwrap();
        let h = cache.metrics.height(line_idx).unwrap();
        if h <= px(0.0) {
            continue; // Skip collapsed lines
        }

        // Exact top of the line
        let win_top = viewport_top + top;
        let res_top = resolve(win_top, px(0.0));
        assert_eq!(
            res_top, line_idx,
            "Exact top of line {} should map to {}",
            line_idx, line_idx
        );

        // Middle of the line
        let win_mid = viewport_top + top + h / 2.0;
        let res_mid = resolve(win_mid, px(0.0));
        assert_eq!(
            res_mid, line_idx,
            "Middle of line {} should map to {}",
            line_idx, line_idx
        );

        // Exact bottom (epsilon before next line)
        let win_bottom = viewport_top + top + h - px(0.1);
        let res_bottom = resolve(win_bottom, px(0.0));
        assert_eq!(
            res_bottom, line_idx,
            "Bottom of line {} should map to {}",
            line_idx, line_idx
        );
    }

    // 2. Monotonicity: as window Y increases, resolved line index never decreases
    let mut last_resolved = 0;
    for sample_step in 0..300 {
        let sample_y = viewport_top + px(sample_step as f32 * 2.0);
        let resolved = resolve(sample_y, px(0.0));
        assert!(
            resolved >= last_resolved,
            "Hit-testing monotonicity violation: sample_y={:?} resolved={} < last_resolved={}",
            sample_y,
            resolved,
            last_resolved
        );
        last_resolved = resolved;
    }

    // 3. Scroll invariance: resolve(y, scroll) == resolve(y + scroll, 0)
    for scroll in [px(10.0), px(50.0), px(120.0), px(300.0)] {
        for sample_y in [px(80.0), px(120.0), px(200.0), px(350.0)] {
            let res_with_scroll = resolve(sample_y, scroll);
            let res_without_scroll = resolve(sample_y + scroll, px(0.0));
            assert_eq!(
                res_with_scroll, res_without_scroll,
                "Scroll invariance failed: at sample_y={:?}, scroll={:?}",
                sample_y, scroll
            );
        }
    }
}

#[test]
fn test_column_mapping_bijectivity_and_monotonicity() {
    use crate::editor::shaping::raw_col_to_visible_byte_with_selection;
    use crate::editor::shaping::runs::visible_byte_to_raw_col_with_selection;
    use crate::markdown::parse_inline_spans;

    let raw_text = "Hello **bold text** and *italic* and `code` here!";
    let spans = parse_inline_spans(raw_text, 0);
    let total_len = raw_text.chars().count();

    // 1. In active caret mode (disclosed syntax), raw_col -> visible_byte -> raw_col is a bijective roundtrip
    for col in 0..=total_len {
        let vis_byte = raw_col_to_visible_byte_with_selection(col, &spans, true, col, false, false);
        let roundtrip_col = visible_byte_to_raw_col_with_selection(
            vis_byte, &spans, true, col, false, total_len, false,
        );
        assert_eq!(
            roundtrip_col, col,
            "Active caret column bijection failed at col {}",
            col
        );
    }

    // 2. In inactive mode (collapsed syntax), raw_col -> visible_byte is monotonic non-decreasing
    let mut prev_byte = 0;
    for col in 0..=total_len {
        let vis_byte = raw_col_to_visible_byte_with_selection(col, &spans, false, 0, false, false);
        assert!(
            vis_byte >= prev_byte,
            "Visible byte offset must be monotonic non-decreasing at col {}",
            col
        );
        prev_byte = vis_byte;
    }

    // 3. Source mode is always bijective regardless of active state
    for col in 0..=total_len {
        let vis_byte = raw_col_to_visible_byte_with_selection(col, &spans, false, 0, true, false);
        let roundtrip = visible_byte_to_raw_col_with_selection(
            vis_byte, &spans, false, 0, true, total_len, false,
        );
        assert_eq!(
            roundtrip, col,
            "Source mode column bijection failed at col {}",
            col
        );
    }
}

#[test]
fn test_editor_clipboard_prefix_expansion_live_preview() {
    use crate::buffer::{Position, Selection, TextBuffer};
    use crate::editor::{Editor, RenderMode};

    let mut buf = TextBuffer::from_str("# Main Heading\nParagraph content\n- List Item", None);

    // 1. Selecting from start of visible heading (col = 2, after "# ") across multiline in Live Preview
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 2),
        head: Position::new(crate::buffer::SourceLine::new(1), 9),
    });
    let clip_text =
        Editor::selected_text_for_clipboard_internal(&buf, RenderMode::LivePreview).unwrap();
    assert_eq!(clip_text, "# Main Heading\nParagraph");

    // In Source mode, exact selection is preserved without prefix expansion
    let source_clip =
        Editor::selected_text_for_clipboard_internal(&buf, RenderMode::Source).unwrap();
    assert_eq!(source_clip, "Main Heading\nParagraph");

    // 2. Selecting entire single-line heading from col = 2 to end of line in Live Preview
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 2),
        head: Position::new(crate::buffer::SourceLine::new(0), 14),
    });
    let clip_single =
        Editor::selected_text_for_clipboard_internal(&buf, RenderMode::LivePreview).unwrap();
    assert_eq!(clip_single, "# Main Heading");

    // 3. Substring selection within heading (col = 7 to 14: "Heading") does not expand prefix
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 7),
        head: Position::new(crate::buffer::SourceLine::new(0), 14),
    });
    let clip_sub =
        Editor::selected_text_for_clipboard_internal(&buf, RenderMode::LivePreview).unwrap();
    assert_eq!(clip_sub, "Heading");
}

#[test]
fn test_auto_surround_pairs_mapping() {
    use crate::buffer::{Position, Selection, TextBuffer};

    let mut buf = TextBuffer::from_str("Selected text", None);
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 0),
        head: Position::new(crate::buffer::SourceLine::new(0), 8), // "Selected"
    });

    // Test bracket surround
    buf.surround_selection("(", ")");
    assert_eq!(buf.lines()[0], "(Selected) text");

    // Test Chinese book quote surround
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 1),
        head: Position::new(crate::buffer::SourceLine::new(0), 9), // "Selected"
    });
    buf.surround_selection("《", "》");
    assert_eq!(buf.lines()[0], "(《Selected》) text");
}

#[test]
fn test_image_layout_invalidates_and_resizes_on_cache_update() {
    let url = "https://example.com/responsive_header.png";
    let markdown = format!("# Title\n\n![Header]({})\n\nFooter paragraph.", url);
    let buf = crate::buffer::TextBuffer::from_str(&markdown, None);

    let parsed_doc =
        std::sync::Arc::new(crate::markdown::MarkdownScanner::scan_source(&buf.lines()));
    let content_width = px(800.0);
    let cursor_line = 0;

    // 1. Initial layout calculation when image is not loaded
    let mut initial_cache = crate::editor::layout::DocumentLayoutCache {
        buffer_version: buf.version(),
        buffer_revision: buf.revision(),
        buffer_structure_epoch: buf.structure_epoch(),
        lines_len: buf.line_count(),
        render_mode: crate::editor::RenderMode::LivePreview,
        content_width,
        active_line: crate::buffer::SourceLine::new(cursor_line),
        active_col: 0,
        selection_range: None,
        active_math_block: None,
        active_mermaid_block: None,
        marked_range: None,
        marked_line: None,
        doc_path: None,
        image_cache_version: crate::http::image_cache_version(),
        syntax_cache_version: crate::syntax::syntax_cache_version(),
        plugin_block_cache_version: crate::plugins::block_render::block_render_version(),
        fold_version: 0,
        font_size: 15.0,
        line_height: 1.6,
        soft_wrap: true,
        is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
        from_loading: false,
        parsed_lines: parsed_doc.clone().into(),
        metrics: Default::default(),
        space_width: px(0.0),

        separators: Default::default(),
        quote_projection: std::sync::Arc::new(crate::markdown::QuoteProjection::from_lines(
            &buf.lines(),
        )),
        quote_ranges: Default::default(),
    };

    for (idx, parsed) in parsed_doc.iter().enumerate() {
        let lcx = crate::editor::layout::LineLayoutContext::live_preview(content_width);
        let h = crate::editor::layout::get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        initial_cache.metrics.splice(
            initial_cache.metrics.len()..initial_cache.metrics.len(),
            vec![h],
        );
    }

    // Image line is line 2 (0: # Title, 1: empty, 2: ![Header]...)
    // Initially not loaded: base_h(padding_vertical=8px) + 140px + 12px = 160px
    let placeholder_height = initial_cache.metrics.height(2).unwrap();
    assert_eq!(placeholder_height, px(8.0) + px(140.0) + px(12.0));

    // 2. Simulate image finishing downloading in background
    let initial_img_v = initial_cache.image_cache_version;
    crate::http::mark_url_loaded_with_size(url, Some((1600, 800))); // 2:1 aspect ratio -> 800px width yields 400px height
    let new_img_v = crate::http::image_cache_version();
    assert!(new_img_v > initial_img_v);

    // 3. Recompute layout with updated image cache
    let mut updated_cache = initial_cache.clone();

    updated_cache.metrics = crate::editor::line_metrics::LineMetrics::default();

    for (idx, parsed) in parsed_doc.iter().enumerate() {
        let lcx = crate::editor::layout::LineLayoutContext::live_preview(content_width);
        let h = crate::editor::layout::get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        updated_cache.metrics.splice(
            updated_cache.metrics.len()..updated_cache.metrics.len(),
            vec![h],
        );
    }
    updated_cache.image_cache_version = new_img_v;

    // Image line height is now base_h(8px) + img_h(400px) + 12px = 420px
    let loaded_height = updated_cache.metrics.height(2).unwrap();
    assert_eq!(loaded_height, px(8.0) + px(400.0) + px(12.0));
    assert_ne!(placeholder_height, loaded_height);

    // Total document height expanded accordingly
    let height_growth = loaded_height - placeholder_height;
    assert_eq!(
        updated_cache.metrics.total_height() - initial_cache.metrics.total_height(),
        height_growth
    );
}

#[test]
fn test_display_map_fold_regions_and_visibility() {
    use crate::editor::display_map::DisplayMap;

    let mut dmap = DisplayMap::new();
    let total_lines = 20;

    // Initially no lines are folded
    for i in 0..total_lines {
        assert!(
            !dmap
                .fold_map()
                .is_line_folded(crate::buffer::SourceLine::new(i))
        );
        assert!(
            !dmap
                .fold_map()
                .is_fold_header(crate::buffer::SourceLine::new(i))
        );
    }

    // Fold section lines 5..=10 (5 is header, lines 6..=10 hidden)
    dmap.fold_map_mut().fold(
        crate::buffer::SourceLine::new(5),
        crate::buffer::SourceLine::new(10),
    );
    assert!(
        dmap.fold_map()
            .is_fold_header(crate::buffer::SourceLine::new(5))
    );
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(5))
    );
    for line in 6..=10 {
        assert!(
            dmap.fold_map()
                .is_line_folded(crate::buffer::SourceLine::new(line))
        );
    }
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(5), total_lines),
        Some(SourceLine::new(11))
    );
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(11)),
        Some(SourceLine::new(5))
    );

    // Fold another section: lines 12..=15 (lines 13..=15 hidden)
    dmap.fold_map_mut().fold(
        crate::buffer::SourceLine::new(12),
        crate::buffer::SourceLine::new(15),
    );
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(12), total_lines),
        Some(SourceLine::new(16))
    );
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(16)),
        Some(SourceLine::new(12))
    );

    // Unfold all
    dmap.fold_map_mut().unfold_all();
    for i in 0..total_lines {
        assert!(
            !dmap
                .fold_map()
                .is_line_folded(crate::buffer::SourceLine::new(i))
        );
    }
}

#[gpui::test]
fn fold_regions_follow_edits_and_history(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(
            TextBuffer::from_str("before\n# Fold\na\nb\nafter", None),
            cx,
        )
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, _| {
            editor.fold_internal(SourceLine::new(1), SourceLine::new(3));
            editor
                .buffer
                .set_cursor(Position::new(SourceLine::new(0), 0));
            editor.buffer.insert_text("inserted\n");
            editor.ensure_layout_cache();
            assert!(editor.is_fold_header(SourceLine::new(2)));
            assert!(!editor.is_line_folded(SourceLine::new(2)));
            assert!(editor.is_line_folded(SourceLine::new(4)));
            editor.buffer.undo();
            editor.ensure_layout_cache();
            assert!(editor.is_fold_header(SourceLine::new(1)));
            assert!(editor.is_line_folded(SourceLine::new(3)));
            editor.buffer.redo();
            editor.ensure_layout_cache();
            assert!(editor.is_fold_header(SourceLine::new(2)));
            editor
                .buffer
                .set_cursor(Position::new(SourceLine::new(3), 0));
            editor.buffer.insert_text("changed");
            editor.ensure_layout_cache();
            assert!(editor.display_map().fold_map().folded_regions().is_empty());
        });
    });
}

#[test]
fn test_folding_layout_height_and_navigation() {
    use crate::buffer::TextBuffer;
    use crate::editor::display_map::DisplayMap;
    use crate::editor::layout::{DocumentLayoutCache, LineLayoutContext, get_line_layout_height};
    use crate::markdown::MarkdownScanner;

    let markdown = "Line 0\nLine 1\nLine 2\nLine 3\nLine 4\nLine 5";
    let buf = TextBuffer::from_str(markdown, None);
    let parsed_doc = std::sync::Arc::new(MarkdownScanner::scan_source(&buf.lines()));
    let content_width = px(800.0);

    let mut dmap = DisplayMap::new();
    assert_eq!(dmap.version(), 0);

    // Initial unfolded layout
    let mut initial_cache = DocumentLayoutCache {
        buffer_version: buf.version(),
        buffer_revision: buf.revision(),
        buffer_structure_epoch: buf.structure_epoch(),
        lines_len: buf.line_count(),
        render_mode: crate::editor::RenderMode::LivePreview,
        content_width,
        active_line: crate::buffer::SourceLine::new(0),
        active_col: 0,
        selection_range: None,
        active_math_block: None,
        active_mermaid_block: None,
        marked_range: None,
        marked_line: None,
        doc_path: None,
        image_cache_version: 0,
        syntax_cache_version: 0,
        plugin_block_cache_version: 0,
        fold_version: dmap.version(),
        font_size: 15.0,
        line_height: 1.6,
        soft_wrap: true,
        is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
        from_loading: false,
        parsed_lines: parsed_doc.clone().into(),
        metrics: Default::default(),
        space_width: px(0.0),

        separators: Default::default(),
        quote_projection: std::sync::Arc::new(crate::markdown::QuoteProjection::from_lines(
            &buf.lines(),
        )),
        quote_ranges: Default::default(),
    };

    for (idx, parsed) in parsed_doc.iter().enumerate() {
        let is_folded = dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(idx));
        let lcx = LineLayoutContext::live_preview(content_width).with_folded(is_folded);
        let h = get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        initial_cache.metrics.splice(
            initial_cache.metrics.len()..initial_cache.metrics.len(),
            vec![h],
        );
    }

    // All lines should have non-zero height initially
    for h in &initial_cache.metrics.heights() {
        assert!(*h > px(0.0));
    }

    // Fold lines 1..=3 (line 1 is header; lines 2, 3 folded away)
    dmap.fold_map_mut().fold(
        crate::buffer::SourceLine::new(1),
        crate::buffer::SourceLine::new(3),
    );
    assert_eq!(dmap.version(), 1);
    assert!(
        dmap.fold_map()
            .is_fold_header(crate::buffer::SourceLine::new(1))
    );
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(1))
    );
    assert!(
        dmap.fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(2))
    );
    assert!(
        dmap.fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(3))
    );
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(4))
    );

    // Next / Prev navigation skipping folded lines
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(0), buf.line_count()),
        Some(SourceLine::new(1))
    );
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(1), buf.line_count()),
        Some(SourceLine::new(4))
    );
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(4)),
        Some(SourceLine::new(1))
    );

    // Recompute folded layout
    let mut folded_cache = DocumentLayoutCache {
        buffer_version: buf.version(),
        buffer_revision: buf.revision(),
        buffer_structure_epoch: buf.structure_epoch(),
        lines_len: buf.line_count(),
        render_mode: crate::editor::RenderMode::LivePreview,
        content_width,
        active_line: crate::buffer::SourceLine::new(0),
        active_col: 0,
        selection_range: None,
        active_math_block: None,
        active_mermaid_block: None,
        marked_range: None,
        marked_line: None,
        doc_path: None,
        image_cache_version: 0,
        syntax_cache_version: 0,
        plugin_block_cache_version: 0,
        fold_version: dmap.version(),
        font_size: 15.0,
        line_height: 1.6,
        soft_wrap: true,
        is_dark_theme: crate::theme::DEFAULT_THEME.is_dark(),
        from_loading: false,
        parsed_lines: parsed_doc.clone().into(),
        metrics: Default::default(),
        space_width: px(0.0),

        separators: Default::default(),
        quote_projection: std::sync::Arc::new(crate::markdown::QuoteProjection::from_lines(
            &buf.lines(),
        )),
        quote_ranges: Default::default(),
    };

    for (idx, parsed) in parsed_doc.iter().enumerate() {
        let is_folded = dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(idx));
        let lcx = LineLayoutContext::live_preview(content_width).with_folded(is_folded);
        let h = get_line_layout_height(&buf.lines(), idx, parsed, lcx);

        folded_cache.metrics.splice(
            folded_cache.metrics.len()..folded_cache.metrics.len(),
            vec![h],
        );
    }

    // Folded lines 2 and 3 must have height 0
    assert_eq!(folded_cache.metrics.height(2).unwrap(), px(0.0));
    assert_eq!(folded_cache.metrics.height(3).unwrap(), px(0.0));
    // Header line 1 and remaining lines retain normal height
    assert_eq!(
        folded_cache.metrics.height(1).unwrap(),
        initial_cache.metrics.height(1).unwrap()
    );
    assert_eq!(
        folded_cache.metrics.height(4).unwrap(),
        initial_cache.metrics.height(4).unwrap()
    );

    // Total height shrunk by exactly the heights of lines 2 and 3
    let folded_height_sum =
        initial_cache.metrics.height(2).unwrap() + initial_cache.metrics.height(3).unwrap();
    assert_eq!(
        initial_cache.metrics.total_height() - folded_cache.metrics.total_height(),
        folded_height_sum
    );

    // Unfold line 1
    assert!(
        dmap.fold_map_mut()
            .unfold(crate::buffer::SourceLine::new(1))
    );
    assert_eq!(dmap.version(), 2);
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(2))
    );
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(3))
    );
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(1), buf.line_count()),
        Some(SourceLine::new(2))
    );
}

#[test]
fn test_soft_wrap_multi_line_visual_calculation() {
    use crate::editor::shaping::calculate_wrapped_visual_lines_with_runs_fallback;

    let short_text = "Hello world";
    assert_eq!(
        calculate_wrapped_visual_lines_with_runs_fallback(
            short_text,
            &[],
            px(14.0),
            px(800.0),
            true,
            false
        ),
        1
    );

    // 200 ASCII chars ~ 200 * (14.0 * 0.55 = 7.7px) ~ 1540px total width
    let long_ascii = "a".repeat(200);
    let wrapped_800 = calculate_wrapped_visual_lines_with_runs_fallback(
        &long_ascii,
        &[],
        px(14.0),
        px(800.0),
        true,
        false,
    );
    assert!(
        wrapped_800 >= 2,
        "200 characters should wrap to at least 2 visual lines under 800px"
    );

    let wrapped_200 = calculate_wrapped_visual_lines_with_runs_fallback(
        &long_ascii,
        &[],
        px(14.0),
        px(200.0),
        true,
        false,
    );
    assert!(
        wrapped_200 >= 7,
        "200 characters should wrap to at least 7 visual lines under 200px"
    );

    // Wide characters (CJK)
    let cjk_text = "中文测试".repeat(20); // 80 CJK chars -> 80 * 14px = 1120px
    let cjk_wrapped = calculate_wrapped_visual_lines_with_runs_fallback(
        &cjk_text,
        &[],
        px(14.0),
        px(400.0),
        true,
        false,
    );
    assert!(
        cjk_wrapped >= 3,
        "80 CJK characters should wrap to at least 3 visual lines under 400px"
    );
}

#[test]
fn test_fold_redirection_and_boundary_invariants() {
    use crate::editor::display_map::DisplayMap;

    let mut dmap = DisplayMap::new();

    // Document with 30 lines
    let total_lines = 30;

    // Fold section A: lines 4..=8 (4 is header, 5..=8 hidden)
    dmap.fold_map_mut().fold(
        crate::buffer::SourceLine::new(4),
        crate::buffer::SourceLine::new(8),
    );
    // Fold section B: lines 12..=20 (12 is header, 13..=20 hidden)
    dmap.fold_map_mut().fold(
        crate::buffer::SourceLine::new(12),
        crate::buffer::SourceLine::new(20),
    );

    // Test line folding status
    assert!(
        dmap.fold_map()
            .is_fold_header(crate::buffer::SourceLine::new(4))
    );
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(4))
    );
    for line in 5..=8 {
        assert!(
            dmap.fold_map()
                .is_line_folded(crate::buffer::SourceLine::new(line))
        );
    }
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(9))
    );

    assert!(
        dmap.fold_map()
            .is_fold_header(crate::buffer::SourceLine::new(12))
    );
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(12))
    );
    for line in 13..=20 {
        assert!(
            dmap.fold_map()
                .is_line_folded(crate::buffer::SourceLine::new(line))
        );
    }
    assert!(
        !dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(21))
    );

    // Next visible line navigation
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(3), total_lines),
        Some(SourceLine::new(4))
    );
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(4), total_lines),
        Some(SourceLine::new(9))
    ); // Skips 5..=8
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(9), total_lines),
        Some(SourceLine::new(10))
    );
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(11), total_lines),
        Some(SourceLine::new(12))
    );
    assert_eq!(
        dmap.next_visible_line(SourceLine::new(12), total_lines),
        Some(SourceLine::new(21))
    ); // Skips 13..=20

    // Prev visible line navigation
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(21)),
        Some(SourceLine::new(12))
    ); // Skips 20 down to header 12
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(12)),
        Some(SourceLine::new(11))
    );
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(9)),
        Some(SourceLine::new(4))
    ); // Skips 8 down to header 4
    assert_eq!(
        dmap.prev_visible_line(SourceLine::new(4)),
        Some(SourceLine::new(3))
    );

    // Mouse click redirection simulation: if clicked line is folded, resolve to header
    let simulate_click = |clicked_line: usize| -> usize {
        if dmap
            .fold_map()
            .is_line_folded(crate::buffer::SourceLine::new(clicked_line))
        {
            dmap.fold_map()
                .folded_regions()
                .iter()
                .find(|r| clicked_line > r.start_line.index() && clicked_line <= r.end_line.index())
                .map(|r| r.start_line.index())
                .unwrap_or(clicked_line)
        } else {
            clicked_line
        }
    };

    assert_eq!(simulate_click(4), 4);
    assert_eq!(simulate_click(5), 4);
    assert_eq!(simulate_click(7), 4);
    assert_eq!(simulate_click(8), 4);
    assert_eq!(simulate_click(9), 9);
    assert_eq!(simulate_click(15), 12);
    assert_eq!(simulate_click(20), 12);
    assert_eq!(simulate_click(21), 21);
}

#[test]
fn test_mouse_hit_testing_live_preview_offsets() {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Bounds, TestAppContext, point, px, size};

    let mut cx = TestAppContext::single();
    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let lines = [
        "Normal paragraph text here.",
        "- [ ] Task item text",
        "- Bullet item text",
        "1. Ordered item text",
        "> Quote block text",
        "```rust",
        "fn main() {}",
        "```",
        "# Heading 1 title",
        "你好中文段落测试",
    ];

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let buf = TextBuffer::from_str(&lines.join("\n"), None);
        Editor::new_with_buffer(buf, cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            ed.ensure_layout_cache();

            // Line 0: Normal paragraph ("Normal paragraph text here.")
            let line_0_bounds = ed.line_screen_bounds(SourceLine::new(0), ed.viewport_bounds);
            let click_0 = point(
                line_0_bounds.origin.x + px(1.0),
                line_0_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_0, window),
                Position::new(crate::buffer::SourceLine::new(0), 0)
            );

            // Line 1: TaskList ("- [ ] Task item text", prefix len 6)
            let line_1_bounds = ed.line_screen_bounds(SourceLine::new(1), ed.viewport_bounds);
            let click_1 = point(
                line_1_bounds.origin.x + px(1.0),
                line_1_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_1, window),
                Position::new(crate::buffer::SourceLine::new(1), 6)
            );
            assert_eq!(
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(1), 6), window),
                px(24.0)
            );

            // Line 2: BulletList ("- Bullet item text", prefix len 2)
            let line_2_bounds = ed.line_screen_bounds(SourceLine::new(2), ed.viewport_bounds);
            let click_2 = point(
                line_2_bounds.origin.x + px(1.0),
                line_2_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_2, window),
                Position::new(crate::buffer::SourceLine::new(2), 2)
            );
            assert_eq!(
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(2), 2), window),
                px(22.0)
            );

            // Line 3: OrderedList ("1. Ordered item text", prefix len 3)
            let line_3_bounds = ed.line_screen_bounds(SourceLine::new(3), ed.viewport_bounds);
            let click_3 = point(
                line_3_bounds.origin.x + px(1.0),
                line_3_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_3, window),
                Position::new(crate::buffer::SourceLine::new(3), 3)
            );
            assert_eq!(
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(3), 3), window),
                px(24.0)
            );

            // Line 4: quoted paragraph ("> Quote block text", prefix len 2)
            let line_4_bounds = ed.line_screen_bounds(SourceLine::new(4), ed.viewport_bounds);
            let click_4 = point(
                line_4_bounds.origin.x + px(1.0),
                line_4_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_4, window),
                Position::new(crate::buffer::SourceLine::new(4), 2)
            );
            assert_eq!(
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(4), 2), window),
                px(18.0)
            );

            // Line 6: CodeBlockContent ("fn main() {}", starts at col 0)
            let line_6_bounds = ed.line_screen_bounds(SourceLine::new(6), ed.viewport_bounds);
            let click_6 = point(
                line_6_bounds.origin.x + px(1.0),
                line_6_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_6, window),
                Position::new(crate::buffer::SourceLine::new(6), 0)
            );
            assert_eq!(
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(6), 0), window),
                px(14.0)
            );

            // Line 8: Heading ("# Heading 1 title", prefix len 2)
            let line_8_bounds = ed.line_screen_bounds(SourceLine::new(8), ed.viewport_bounds);
            let click_8 = point(
                line_8_bounds.origin.x + px(1.0),
                line_8_bounds.origin.y + px(20.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_8, window),
                Position::new(crate::buffer::SourceLine::new(8), 2)
            );

            // Line 9: Chinese ("你好中文段落测试")
            let line_9_bounds = ed.line_screen_bounds(SourceLine::new(9), ed.viewport_bounds);
            let click_9 = point(
                line_9_bounds.origin.x + px(1.0),
                line_9_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_9, window),
                Position::new(crate::buffer::SourceLine::new(9), 0)
            );
            // Test clicking in the bottom half of the heading to the right of text
            let click_8_bottom_half_end = point(
                line_8_bounds.origin.x + px(300.0),
                line_8_bounds.origin.y + px(42.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_8_bottom_half_end, window),
                Position::new(crate::buffer::SourceLine::new(8), 17)
            );

            // Test clicking in the bottom padding/gap of heading to the right of text
            let click_8_gap_end = point(
                line_8_bounds.origin.x + px(300.0),
                line_8_bounds.origin.y + px(52.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_8_gap_end, window),
                Position::new(crate::buffer::SourceLine::new(8), 17)
            );

            // Test clicking in the bottom padding/gap of paragraph 0 to the right of text
            let click_0_gap_end = point(
                line_0_bounds.origin.x + px(300.0),
                line_0_bounds.origin.y + px(30.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_0_gap_end, window),
                Position::new(crate::buffer::SourceLine::new(0), 27)
            );

            // Test clicking in the middle of heading text in the bottom half
            let mid_x =
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(8), 8), window);
            let click_8_mid_bottom = point(
                line_8_bounds.origin.x + mid_x,
                line_8_bounds.origin.y + px(38.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_8_mid_bottom, window),
                Position::new(crate::buffer::SourceLine::new(8), 8)
            );
        });
    });
}

#[gpui::test]
fn test_clicking_display_math_enters_source_and_preview_editing(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Bounds, point, px, size};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let buffer = TextBuffer::from_str("Before\n$$\nx + y\n$$\nAfter", None);
        Editor::new_with_buffer(buffer, cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            editor.ensure_layout_cache();
            let before = editor.buffer.full_line_materializations();
            let formula_bounds =
                editor.line_screen_bounds(SourceLine::new(1), editor.viewport_bounds);
            let click = point(
                formula_bounds.origin.x + px(200.0),
                formula_bounds.origin.y + px(12.0),
            );

            assert_eq!(
                editor.find_pos_for_mouse_point(click, window),
                Position::new(crate::buffer::SourceLine::new(2), 5)
            );
            assert_eq!(editor.buffer.full_line_materializations(), before);
            assert_eq!(
                editor.find_pos_for_mouse_point_mut(click, window),
                Position::new(crate::buffer::SourceLine::new(2), 5)
            );
            assert_eq!(editor.buffer.full_line_materializations(), before);
            editor
                .buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(2), 5));
            editor.ensure_layout_cache();
            assert_eq!(editor.layout_snapshot().metrics.height(1).unwrap(), px(0.0));
            assert!(editor.layout_snapshot().metrics.height(2).unwrap() > px(0.0));
            assert_eq!(editor.layout_snapshot().metrics.height(3).unwrap(), px(0.0));
        });
    });
}

#[gpui::test]
fn editing_display_math_updates_its_layout_snapshot_and_preview(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        Editor::new_with_buffer(TextBuffer::from_str("$$\nx + y\n$$", None), cx)
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |editor, cx| {
            editor
                .buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(1), 5));
            editor.ensure_layout_cache();
            assert_eq!(
                editor.layout_snapshot().parsed_lines.row(0).unwrap().spans[0]
                    .math
                    .as_ref()
                    .unwrap()
                    .tex,
                "x + y"
            );

            editor.perform_edit(cx, |editor| editor.buffer_mut().insert_text(" + z"));
            assert_eq!(
                editor
                    .buffer()
                    .line(crate::buffer::SourceLine::new(1))
                    .as_deref(),
                Some("x + y + z")
            );
            editor.ensure_layout_cache();

            let layout = editor.layout_snapshot();
            assert_eq!(layout.buffer_version, editor.buffer().version());
            assert_eq!(layout.parsed_lines.row(1).unwrap().raw_text, "x + y + z");
            assert_eq!(
                layout.parsed_lines.row(0).unwrap().spans[0]
                    .math
                    .as_ref()
                    .unwrap()
                    .tex,
                "x + y + z"
            );
            assert!(layout.metrics.height(1).unwrap() > gpui::px(0.0));
        });
    });
}

#[gpui::test]
fn test_live_preview_vertical_navigation_skips_math_delimiters(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Bounds, point, px, size};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let buffer = TextBuffer::from_str("Before\n$$\nx +\ny\n$$\nAfter", None);
        Editor::new_with_buffer(buffer, cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            editor.ensure_layout_cache();

            let formula_bounds =
                editor.line_screen_bounds(SourceLine::new(1), editor.viewport_bounds);
            let click = point(
                formula_bounds.origin.x + px(200.0),
                formula_bounds.origin.y + px(12.0),
            );
            let clicked_pos = editor.find_pos_for_mouse_point_mut(click, window);
            editor.buffer_mut().set_cursor(clicked_pos);
            editor.ensure_layout_cache();
            assert_eq!(
                clicked_pos,
                Position::new(crate::buffer::SourceLine::new(3), 1)
            );

            editor.move_up(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(2));

            editor.move_up(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(0));

            editor.move_down(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(2));

            editor.move_down(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(3));

            editor.move_down(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(5));

            editor.move_up(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(3));

            editor.move_up(false, window);
            assert_eq!(editor.buffer().cursor_pos().line, SourceLine::new(2));
        });
    });
}

#[gpui::test]
fn live_navigation_skips_code_fence_footers(cx: &mut gpui::TestAppContext) {
    use super::{Editor, RenderMode};
    use crate::buffer::{Position, TextBuffer};

    for (content, last_code, after) in [
        ("Before\n```rust\nx\n```\nAfter".to_owned(), 2, 4),
        ("Before\n> ```rust\n> x\n> ```\nAfter".to_owned(), 2, 4),
        (
            format!("Before\n```rust\n{}```\nAfter", "x\n".repeat(1100)),
            1101,
            1103,
        ),
        ("Before\n```rust\n```\nAfter".to_owned(), 1, 3),
    ] {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
        });
        cx.update(|window, cx| {
            editor.update(cx, |editor, _| {
                editor.render_mode = RenderMode::LivePreview;
                let before = editor.buffer.full_line_materializations();
                for select in [false, true] {
                    editor
                        .buffer
                        .set_cursor(Position::new(SourceLine::new(last_code), 0));
                    editor.move_down(select, window);
                    assert_eq!(
                        editor.buffer.cursor_pos().line,
                        SourceLine::new(after),
                        "down, select={select}"
                    );
                    if select {
                        assert_eq!(
                            editor.buffer.selection().anchor,
                            Position::new(SourceLine::new(last_code), 0)
                        );
                    }
                    editor
                        .buffer
                        .set_cursor(Position::new(SourceLine::new(after), 0));
                    editor.move_up(select, window);
                    assert_eq!(
                        editor.buffer.cursor_pos().line,
                        SourceLine::new(last_code),
                        "up, select={select}"
                    );
                }
                assert_eq!(editor.buffer.full_line_materializations(), before);
                editor.render_mode = RenderMode::Source;
                editor
                    .buffer
                    .set_cursor(Position::new(SourceLine::new(last_code), 0));
                editor.move_down(false, window);
                assert_eq!(editor.buffer.cursor_pos().line, SourceLine::new(after - 1));
            });
        });
    }
}

#[gpui::test]
fn live_hit_testing_maps_code_fence_footer_to_content(cx: &mut gpui::TestAppContext) {
    use super::Editor;
    use crate::buffer::{Position, TextBuffer};

    let (editor, cx) = cx.add_window_view(|_, cx| {
        Editor::new_with_buffer(
            TextBuffer::from_str("Before\n```rust\nlet x = 1;\n```\nAfter", None),
            cx,
        )
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, _| {
            editor.ensure_layout_cache();
            let bounds =
                editor.line_screen_bounds(SourceLine::new(3), editor.viewport_bounds_val());
            let position = editor.find_pos_for_mouse_point(bounds.center(), window);
            assert_eq!(position, Position::new(SourceLine::new(2), 10));
        });
    });
}

#[gpui::test]
fn live_code_fence_navigation_at_document_end(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};

    for content in ["```rust\nx\n```", "```rust\n```"] {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            super::Editor::new_with_buffer(TextBuffer::from_str(content, None), cx)
        });
        cx.update(|window, cx| {
            editor.update(cx, |editor, _| {
                let last_code = if content == "```rust\n```" { 0 } else { 1 };
                editor
                    .buffer
                    .set_cursor(Position::new(SourceLine::new(last_code), 0));
                let before = editor.buffer.revision();
                editor.move_down(true, window);
                assert_eq!(editor.buffer.cursor_pos().line, SourceLine::new(last_code));
                assert_eq!(editor.buffer.revision(), before);

                editor.move_down(false, window);
                let paragraph = editor.buffer.cursor_pos().line;
                assert!(paragraph.index() > last_code, "{content}");
                assert_eq!(editor.buffer.line_len(paragraph), 0);
                assert!(!editor.buffer.is_in_code_fence(paragraph));
                editor.move_up(false, window);
                assert_eq!(editor.buffer.cursor_pos().line, SourceLine::new(last_code));
            });
        });
    }
}

#[gpui::test]
fn switching_to_live_projects_code_fence_footer(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};

    for (content, footer) in [
        ("```rust\nx\n```".to_owned(), 2),
        ("```rust\n```".to_owned(), 1),
        ("> ```rust\n> x\n> ```".to_owned(), 2),
        (format!("```rust\n{}```", "x\n".repeat(1100)), 1101),
    ] {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
        });
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_render_mode(super::RenderMode::Source, cx);
                editor
                    .buffer
                    .set_cursor(Position::new(SourceLine::new(footer), 0));
                let before = editor.buffer.full_line_materializations();
                editor.set_render_mode(super::RenderMode::LivePreview, cx);
                assert_eq!(editor.buffer.cursor_pos().line, SourceLine::new(footer - 1));
                assert_eq!(editor.buffer.full_line_materializations(), before);
            });
        });
    }
}

#[gpui::test]
fn selecting_all_preserves_closing_code_fence(cx: &mut gpui::TestAppContext) {
    let content = "Before\n```rust\nx\n```";
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(content, None), cx)
    });
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.select_all(cx);
            assert_eq!(editor.buffer.selected_text().as_deref(), Some(content));
            editor.perform_edit(cx, |editor| editor.buffer.insert_text(""));
            assert_eq!(editor.buffer.char_count(), 0);
        });
    });
}

#[gpui::test]
fn test_clicking_empty_display_math_creates_an_editable_source_line(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Bounds, point, px, size};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        Editor::new_with_buffer(TextBuffer::from_str("$$\n$$", None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            editor.ensure_layout_cache();
            let formula_bounds =
                editor.line_screen_bounds(SourceLine::new(0), editor.viewport_bounds);
            let click = point(
                formula_bounds.origin.x + px(200.0),
                formula_bounds.origin.y + px(12.0),
            );

            assert_eq!(
                editor.find_pos_for_mouse_point_mut(click, window),
                Position::new(crate::buffer::SourceLine::new(1), 0)
            );
            assert_eq!(editor.buffer().line_count(), 3);
            assert_eq!(
                editor
                    .buffer()
                    .line(crate::buffer::SourceLine::new(1))
                    .as_deref(),
                Some("")
            );
        });
    });
}

#[gpui::test]
fn test_nested_inline_code_shaping_and_runs(cx: &mut gpui::TestAppContext) {
    cx.update(|_cx| {
        let text = "2. **创建 `app.js` 文件**:";
        let parsed = crate::markdown::MarkdownScanner::scan_source(&[text.to_string()]);
        assert_eq!(parsed.len(), 1);

        let scx = super::shaping::LineShapingContext::new(
            &crate::theme::DEFAULT_THEME,
            None,
            false,
            false,
            0,
        );
        let base_style = gpui::TextStyle::default();
        let (line_str, runs) =
            super::shaping::build_line_runs(&parsed[0].spans, scx, None, &base_style);

        // When inactive (not active caret), list prefix container is on the side, but span has prefix text, markers are hidden:
        // Visible text string contains "2. 创建 app.js 文件:"
        assert!(line_str.contains("创建 app.js 文件:"));

        // Find the "app.js" run:
        let app_js_run = runs
            .iter()
            .find(|r| r.background_color == Some(crate::theme::DEFAULT_THEME.inline_code_bg));
        assert!(
            app_js_run.is_some(),
            "Expected a TextRun with inline_code_bg"
        );
        let run = app_js_run.unwrap();
        assert_eq!(
            run.font.family,
            crate::platform::platform_monospace_font(),
            "Inline code should use platform monospace font"
        );
    });
}

#[gpui::test]
fn test_ensure_layout_cache_reentrancy_safe(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_window, cx| super::Editor::new(cx));
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            use gpui::{Bounds, point, px, size};
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), px(600.0)),
            };

            // 1. Acquire an immutable layout snapshot
            let old_snapshot = ed.layout_snapshot();

            // 2. Simulate an async image loading in the background while old_snapshot is still held
            crate::http::record_image_size("https://example.com/reentrancy_test.png", 200, 200);
            let current_v = crate::http::image_cache_version();
            assert!(current_v > old_snapshot.image_cache_version);

            // 3. Obtain a new snapshot while old_snapshot is still held by caller
            let new_snapshot = ed.layout_snapshot();
            assert_eq!(new_snapshot.image_cache_version, current_v);

            // 4. Invariants hold: both snapshots are valid and independent, zero RefCell collisions
            let total_h = ed.get_total_content_height();
            assert!(total_h > px(0.0));
            assert_eq!(total_h, new_snapshot.metrics.total_height());
        });
    });
}

/// Autoscroll: `scroll_to_cursor` must keep the cursor line inside the comfort margin band.
#[gpui::test]
fn test_scroll_to_cursor_keeps_cursor_within_comfort_margin(cx: &mut gpui::TestAppContext) {
    use crate::buffer::Position;
    use gpui::{Bounds, point, px, size};

    let content = (0..200)
        .map(|i| format!("Paragraph line number {}", i))
        .collect::<Vec<_>>()
        .join("\n");

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&content, None), cx)
    });
    cx.run_until_parked();

    let viewport_height = px(800.0);
    let comfort_margin = px(56.0);

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(1000.0), viewport_height),
            };

            // 1. Cursor already well inside the viewport -> the scroll offset must not move.
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(10), 0));
            ed.scroll_state_mut().set_direct(px(0.0), px(100_000.0));
            ed.scroll_to_cursor();
            assert_eq!(ed.scroll_state().target_scroll_top, px(0.0));

            // 2. Cursor far below the viewport -> it must land inside the comfort band.
            let target_line = 150;
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(target_line), 0));
            ed.scroll_to_cursor();

            let (line_top, line_bottom) =
                ed.get_line_y_range(crate::buffer::SourceLine::new(target_line));
            let scroll = ed.scroll_state().target_scroll_top;
            assert!(
                scroll + comfort_margin <= line_top,
                "cursor line top must sit at or below the top comfort margin"
            );
            assert!(
                line_bottom <= scroll + viewport_height - comfort_margin,
                "cursor line bottom must sit at or above the bottom comfort margin"
            );

            // 3. Cursor back at the top -> scrolling up must be honoured.
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
            ed.scroll_to_cursor();
            let scroll_up = ed.scroll_state().target_scroll_top;
            assert!(
                scroll_up < scroll,
                "moving the cursor above the viewport must reduce the scroll offset"
            );
            assert!(scroll_up <= ed.get_line_y_range(crate::buffer::SourceLine::new(0)).0);
        });
    });
}

#[gpui::test]
fn rope_hot_path_layout_reads_lines_without_materializing_the_document(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{SourceLine, TextBuffer};
    use gpui::{Bounds, point, px, size};

    let content = "# Heading\n\nParagraph with **bold** text\nnext line\n\n> quoted text\n";
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(content, None), cx)
    });
    cx.update(|_window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), px(600.0)),
            };
            for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
                editor.render_mode = mode;
                editor.invalidate_layout_cache();
                let before = editor.buffer.full_line_materializations();
                editor.ensure_layout_cache();
                assert_eq!(editor.buffer.full_line_materializations(), before);
                editor
                    .buffer
                    .record_single_line_edit(SourceLine::new(2), |line, _| {
                        line.push_str(" edited");
                    });
                editor.ensure_layout_cache();
                assert_eq!(editor.buffer.full_line_materializations(), before);
            }
        });
    });
}

#[gpui::test]
fn live_preview_drag_does_not_materialize_the_document(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use gpui::{Bounds, point, px, size};

    let content = format!("{}# Final heading", "paragraph text\n\n".repeat(2_000));
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.render_mode = super::RenderMode::LivePreview;
            editor.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), px(600.0)),
            };
            editor.ensure_layout_cache();
            let before = editor.buffer.full_line_materializations();
            editor.is_dragging = true;
            for y in [px(40.0), px(70.0), px(100.0), px(130.0)] {
                editor.handle_drag_move(point(px(100.0), y), window, cx);
            }
            assert_eq!(editor.buffer.full_line_materializations(), before);
        });
    });
}

#[gpui::test]
fn live_preview_vertical_navigation_does_not_materialize_the_document(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use crate::config::AppConfig;
    use crate::theme::ThemeManager;
    use gpui::{Bounds, point, px, size};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let content = (0..1_000)
        .map(|index| format!("Paragraph {index}\n\n"))
        .collect::<String>();
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.render_mode = super::RenderMode::LivePreview;
            editor.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), px(600.0)),
            };
            editor
                .buffer
                .set_cursor(Position::new(SourceLine::new(0), 0));
            editor.ensure_layout_cache();
            let before = editor.buffer.full_line_materializations();

            editor.move_down(false, window);
            assert_eq!(editor.buffer.cursor_pos().line, SourceLine::new(2));
            editor.move_up(false, window);
            assert_eq!(editor.buffer.cursor_pos().line, SourceLine::new(0));
            assert_eq!(editor.buffer.full_line_materializations(), before);
        });
    });
}

#[gpui::test]
fn switching_to_live_preview_does_not_materialize_the_document(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, SourceLine, TextBuffer};

    let content = format!("# Heading\n\n{}Tail", "Paragraph\n\n".repeat(1_000));
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.update(|_window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.render_mode = super::RenderMode::Source;
            editor
                .buffer
                .set_cursor(Position::new(SourceLine::new(1), 0));
            editor.ensure_layout_cache();
            let before = editor.buffer.full_line_materializations();

            editor.normalize_cursor_for_mode(super::RenderMode::LivePreview);

            assert_eq!(
                editor.buffer.cursor_pos(),
                Position::new(SourceLine::new(0), 2)
            );
            assert_eq!(editor.buffer.full_line_materializations(), before);
        });
    });
}

#[gpui::test]
fn tail_edit_blank_lines_reuse_prefix_layout(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use gpui::AppContext;
    for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
        for tail in ["", "Tail"] {
            for text in ["x", "\n"] {
                let content = format!(
                    "# Unchanged heading\n\n{}\n{tail}",
                    "paragraph\n\n".repeat(50)
                );
                let editor = cx.new(|cx| {
                    super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
                });
                editor.update(cx, |ed, _| {
                    ed.render_mode = mode;
                    ed.buffer.move_to_doc_end(false);
                    ed.ensure_layout_cache();
                    let (prefix, syntax_version, image_version) = {
                        let layout = ed.layout_snapshot();
                        (layout.parsed_lines.row(0).unwrap(), layout.syntax_cache_version, layout.image_cache_version)
                    };
                    ed.buffer.insert_text(text);
                    ed.measure_all_pending_for_test();
                    let incremental = ed.layout_snapshot();
                    // Background resource completion legitimately invalidates layout.
                    if incremental.syntax_cache_version == syntax_version
                        && incremental.image_cache_version == image_version
                    {
                        assert_eq!(incremental.parsed_lines.row(0).unwrap().raw_text, prefix.raw_text,
                            "ordinary tail edits must preserve prefix text: {mode:?}, tail={tail:?}, text={text:?}");
                    }
                    ed.invalidate_layout_cache();
                    ed.measure_all_pending_for_test();
                    let rebuilt = ed.layout_snapshot();
                    assert_eq!(incremental.parsed_lines, rebuilt.parsed_lines);
                    assert_eq!(incremental.metrics.heights(), rebuilt.metrics.heights());
                    assert_eq!(incremental.metrics.offsets(), rebuilt.metrics.offsets());
                    assert_eq!(incremental.metrics.total_height(), rebuilt.metrics.total_height());
                });
            }
        }
    }
}

#[gpui::test]
fn tail_edit_layout_matches_rebuild_across_block_boundaries(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use gpui::AppContext;
    let tails = [
        "paragraph\n",
        "paragraph\n\n",
        "# Heading\n",
        "> quote\n",
        "> quote\n> ",
        "- list\n",
        "| A | B |\n| --- | --- |\n| a | b |\n",
        "```text\ncode\n```\n",
        "```text\ncode\n",
        "$$\nx\n$$\n",
        "$$\nx\n",
    ];
    for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
        for tail in tails {
            for text in ["x", "\n", "> quote", "\n\n"] {
                let content = format!("# Prefix\n\n{tail}");
                let editor = cx.new(|cx| {
                    super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
                });
                editor.update(cx, |ed, _| {
                    ed.render_mode = mode;
                    ed.buffer.move_to_doc_end(false);
                    ed.ensure_layout_cache();
                    ed.buffer.insert_text(text);
                    let incremental = ed.layout_snapshot();
                    ed.invalidate_layout_cache();
                    let rebuilt = ed.layout_snapshot();
                    assert_eq!(
                        incremental.parsed_lines, rebuilt.parsed_lines,
                        "{mode:?}, {tail:?}, {text:?}"
                    );
                    assert_eq!(
                        incremental.metrics.heights(),
                        rebuilt.metrics.heights(),
                        "{mode:?}, {tail:?}, {text:?}"
                    );
                    assert_eq!(incremental.metrics.offsets(), rebuilt.metrics.offsets());
                    assert_eq!(
                        incremental.metrics.total_height(),
                        rebuilt.metrics.total_height()
                    );
                });
            }
        }
    }
}

fn assert_rope_scroll_frames_do_not_copy_document(
    cx: &mut gpui::TestAppContext,
    mode: super::RenderMode,
) {
    use crate::buffer::TextBuffer;
    use gpui::size;

    let content = (0..5_000)
        .map(|line| match line % 10 {
            0 => format!("## Section {line}"),
            2 => "> Quoted text with **emphasis**".to_owned(),
            4 => "| Name | Value |".to_owned(),
            5 => "| --- | --- |".to_owned(),
            6 => "| Unicode | 界🙂 |".to_owned(),
            1 | 3 | 7 => String::new(),
            _ => format!("Paragraph {line} with **bold** and ordinary text."),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.simulate_resize(size(px(800.0), px(600.0)));
    cx.update(|_window, cx| {
        editor.update(cx, |editor, _cx| {
            editor.render_mode = mode;
            editor.has_explicit_render_mode = true;
            editor.invalidate_layout_cache();
        });
    });
    // Settle the viewport and window text system before checking cache reuse.
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });

    for fraction in [0.0, 0.5, 1.0, 0.5, 0.0] {
        cx.update(|window, cx| {
            let (before, cached_layout) = editor.update(cx, |editor, _cx| {
                let layout = editor.layout_snapshot();
                let max_scroll =
                    (layout.metrics.total_height() - editor.viewport_bounds.size.height).max(px(0.0));
                editor.scroll.set_direct(max_scroll * fraction, max_scroll);
                (editor.buffer.full_line_materializations(), layout)
            });
            window.refresh();
            window.draw(cx).clear(cx);
            let editor = editor.read(cx);
            assert!(editor.viewport_bounds.size.height > px(0.0));
            assert!(!editor.layout_snapshot().parsed_lines.is_empty());
            assert_eq!(
                editor.buffer.full_line_materializations(),
                before,
                "scroll painting must not materialize the entire document ({mode:?})"
            );
            let current_layout = editor.layout_snapshot();
            // Background resource completion legitimately invalidates layout,
            // even when the document and viewport have not changed.
            if cached_layout.image_cache_version == current_layout.image_cache_version
                && cached_layout.syntax_cache_version == current_layout.syntax_cache_version
            {
                assert!(
                    cached_layout.parsed_lines.shares_storage_with(&current_layout.parsed_lines),
                    "scroll painting must reuse parsed windows while resource versions are stable ({mode:?})"
                );
            }
        });
    }
}

#[gpui::test]
fn rope_scroll_frames_source_do_not_copy_document(cx: &mut gpui::TestAppContext) {
    assert_rope_scroll_frames_do_not_copy_document(cx, super::RenderMode::Source);
}

#[gpui::test]
fn scroll_frames_prepare_only_viewport_text(cx: &mut gpui::TestAppContext) {
    use super::shaping::preparation_metrics;
    use crate::buffer::TextBuffer;
    use gpui::size;

    let content = (0..500)
        .map(|line| format!("Paragraph {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.simulate_resize(size(px(800.0), px(120.0)));
    for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
        cx.update(|window, cx| {
            editor.update(cx, |editor, _| {
                editor.render_mode = mode;
                editor.has_explicit_render_mode = true;
                editor.invalidate_layout_cache();
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.update(|window, cx| {
            let visible_lines = editor.update(cx, |editor, _| {
                editor.scroll.set_direct(px(1201.0), px(100_000.0));
                let layout = editor.layout_snapshot();
                let top = editor.scroll.current_scroll_top;
                let bottom = top + editor.viewport_bounds.size.height;
                layout.metrics.offsets().iter().zip(&layout.metrics.heights())
                    .filter(|(y, height)| **y < bottom && **y + **height > top)
                    .count()
            });
            let measured_before = editor.read(cx).layout_stats.get().lines_measured;
            preparation_metrics::reset();
            window.refresh();
            window.draw(cx).clear(cx);
            let calls = preparation_metrics::calls();
            let newly_measured = editor.read(cx).layout_stats.get().lines_measured - measured_before;
            assert!(calls > 0);
            assert!(
                calls <= visible_lines * 2 + newly_measured,
                "scroll prepared {calls} text runs for only {visible_lines} visible lines ({mode:?})"
            );
            assert!(newly_measured <= visible_lines + 64);
        });
    }
}

#[gpui::test]
fn rope_scroll_frames_live_preview_do_not_copy_document(cx: &mut gpui::TestAppContext) {
    assert_rope_scroll_frames_do_not_copy_document(cx, super::RenderMode::LivePreview);
}

/// The incremental layout path (`Editor::ensure_layout_cache` after an edit) must produce exactly
/// the same layout as a full rebuild of the same edited content.
#[gpui::test]
fn test_layout_cache_incremental_update_matches_full_rebuild(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, Bounds, point, px, size};

    // Paragraph blocks separated by blank lines; line 45 sits inside the block [41, 50).
    let build_content = |line_45_suffix: &str| {
        (0..100)
            .map(|i| {
                if i % 10 == 0 {
                    String::new()
                } else if i == 45 {
                    format!("Paragraph block content line {}{}", i, line_45_suffix)
                } else {
                    format!("Paragraph block content line {}", i)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let edit_suffix = " with a very long modification that alters wrapping";
    let original = build_content("");
    let edited = build_content(edit_suffix);

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&original, None), cx)
    });
    cx.run_until_parked();

    // Ground truth: a fresh editor whose first layout pass is a full rebuild of the edited text.
    let ground_truth = cx.update(|_window, cx| {
        cx.new(|cx| {
            super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&edited, None), cx)
        })
    });

    let viewport = Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };

    let (incremental, full) = cx.update(|_window, cx| {
        let incremental = editor.update(cx, |ed, _cx| {
            ed.viewport_bounds = viewport;
            ed.ensure_layout_cache();
            ed.buffer_mut()
                .record_single_line_edit(SourceLine::new(45), |line, _| line.push_str(edit_suffix));
            ed.ensure_layout_cache();
            ed.layout_snapshot()
        });
        let full = ground_truth.update(cx, |ed, _cx| {
            ed.viewport_bounds = viewport;
            ed.ensure_layout_cache();
            ed.layout_snapshot()
        });
        (incremental, full)
    });

    assert_eq!(
        incremental.parsed_lines, full.parsed_lines,
        "incrementally parsed lines must match a full rebuild"
    );
    assert_eq!(
        incremental.metrics.heights(),
        full.metrics.heights(),
        "incremental line heights must match a full rebuild"
    );
    assert_eq!(
        incremental.metrics.offsets(),
        full.metrics.offsets(),
        "incremental line Y offsets must match a full rebuild"
    );
    assert_eq!(
        incremental.metrics.total_height(),
        full.metrics.total_height(),
        "incremental total height must match a full rebuild"
    );
}

#[gpui::test]
fn local_edit_reuses_unchanged_projection_lines(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(
            crate::buffer::TextBuffer::from_str("first\n\n> quote\n\nlast", None),
            cx,
        )
    });
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            let before = ed.layout_snapshot();
            let unchanged = before.quote_projection.normalized_line(0).into_owned();
            drop(before);
            ed.buffer
                .record_single_line_edit(SourceLine::new(2), |line, _| line.push_str(" changed"));
            let after = ed.layout_snapshot();
            assert_eq!(after.quote_projection.normalized_line(0), unchanged);
            assert_eq!(
                after.quote_projection.normalized_lines()[2],
                "quote changed"
            );
        });
    });
}

#[gpui::test]
fn projection_snapshots_survive_edits_and_skipped_history_revisions(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(
            crate::buffer::TextBuffer::from_str("first\n\n> quote\n\nlast", None),
            cx,
        )
    });
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            let original = ed.layout_snapshot();
            ed.buffer
                .record_single_line_edit(SourceLine::new(2), |line, _| line.push_str(" changed"));
            let edited = ed.layout_snapshot();
            assert_eq!(original.quote_projection.normalized_lines()[2], "quote");
            assert_eq!(
                edited.quote_projection.normalized_lines()[2],
                "quote changed"
            );

            ed.buffer.undo();
            ed.buffer
                .record_single_line_edit(SourceLine::new(4), |line, _| line.push_str(" branch"));
            let branched = ed.layout_snapshot();
            assert_eq!(branched.quote_projection.normalized_lines()[2], "quote");
            assert_eq!(
                branched.quote_projection.normalized_lines()[4],
                "last branch"
            );
            let incremental_lines = branched.parsed_lines.clone();
            let incremental_heights = branched.metrics.heights().clone();
            ed.invalidate_layout_cache();
            let rebuilt = ed.layout_snapshot();
            assert_eq!(incremental_lines, rebuilt.parsed_lines);
            assert_eq!(incremental_heights, rebuilt.metrics.heights());
        });
    });
}

#[gpui::test]
fn retained_projection_survives_local_and_structural_edits(cx: &mut gpui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(
            crate::buffer::TextBuffer::from_str("before\n```text\n> literal\n```\n> tail", None),
            cx,
        )
    });
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            let retained = ed.layout_snapshot().quote_projection.clone();
            ed.buffer
                .record_single_line_edit(SourceLine::new(2), |line, _| line.push_str(" changed"));
            assert_eq!(
                ed.layout_snapshot().quote_projection.normalized_lines()[2],
                "> literal changed"
            );
            assert_eq!(retained.normalized_lines()[2], "> literal");

            ed.buffer
                .record_single_line_edit(SourceLine::new(3), |line, _| line.clear());
            let after = ed.layout_snapshot();
            assert_eq!(
                after.quote_projection.normalized_lines()[2],
                "literal changed"
            );
            assert_eq!(retained.normalized_lines()[2], "> literal");
            let full = crate::markdown::QuoteProjection::from_source(&ed.buffer);
            assert_eq!(
                after.quote_projection.normalized_lines(),
                full.normalized_lines()
            );
            assert_eq!(
                after.quote_projection.quote_prefixes(),
                full.quote_prefixes()
            );
        });
    });
}

#[gpui::test]
fn test_debounced_auto_save_lifecycle(cx: &mut gpui::TestAppContext) {
    use std::time::Duration;

    struct TempTestFile {
        path: std::path::PathBuf,
    }
    impl Drop for TempTestFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    let file_name = format!(
        "inviscid_test_autosave_{}_{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let temp_path = std::env::temp_dir().join(file_name);
    std::fs::write(&temp_path, "Initial content\n").expect("Failed to write initial content");
    let _guard = TempTestFile {
        path: temp_path.clone(),
    };

    // Enable auto_save in AppConfig
    cx.update(|cx| {
        let mut config = crate::config::AppConfig::default();
        config.auto_save = true;
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let mut ed = super::Editor::new_with_path(temp_path.clone(), cx);
        ed.auto_save_delay = Duration::from_millis(50);
        ed
    });
    cx.run_until_parked();

    // Initial state: clean buffer, no auto save task
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert!(!ed.is_dirty());
            assert!(ed.auto_save_task.is_none());
        });
    });

    // 1. Perform edit via perform_edit (typing) -> buffer dirty, auto_save_task active
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("Added text ");
            });
            assert!(ed.is_dirty());
            assert!(ed.auto_save_task.is_some());
        });
    });

    // Advance virtual clock by 30ms (less than delay of 50ms) -> should NOT be saved yet
    cx.background_executor
        .advance_clock(Duration::from_millis(30));
    cx.run_until_parked();

    let content_after_30ms = std::fs::read_to_string(&temp_path).unwrap();
    assert_eq!(
        content_after_30ms, "Initial content\n",
        "File should not be saved before delay expires"
    );

    // 2. Perform another edit before 50ms expires -> debounce resets timer
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("more text ");
            });
            assert!(ed.is_dirty());
            assert!(ed.auto_save_task.is_some());
        });
    });

    // Advance by another 30ms (total 60ms, but only 30ms since last edit) -> still NOT saved
    cx.background_executor
        .advance_clock(Duration::from_millis(30));
    cx.run_until_parked();

    let content_after_debounce = std::fs::read_to_string(&temp_path).unwrap();
    assert_eq!(
        content_after_debounce, "Initial content\n",
        "Debounced edit should have reset timer"
    );

    // 3. Now let delay expire (advance 60ms) -> timer fires, auto-saves to disk
    cx.background_executor
        .advance_clock(Duration::from_millis(60));
    cx.run_until_parked();

    let content_after_save = std::fs::read_to_string(&temp_path).unwrap();
    assert!(
        content_after_save.contains("Added text more text"),
        "File must be saved to disk after debounce delay"
    );

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert!(!ed.is_dirty(), "Editor should be clean after auto save");
            assert!(
                ed.auto_save_task.is_none(),
                "Auto save task should be cleared"
            );
        });
    });

    // 4. Test Undo cancellation: edit, then undo back to clean state
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("temporary edit");
            });
            assert!(ed.is_dirty());
            assert!(ed.auto_save_task.is_some());

            // Undo back to saved content
            ed.undo(cx);
            assert!(!ed.is_dirty(), "Editor should be clean after undo");
            assert!(
                ed.auto_save_task.is_none(),
                "Auto save task must be cancelled on undo to clean"
            );
        });
    });

    // 5. Test Untitled document: should never schedule auto save
    let (untitled_editor, cx) = cx.add_window_view(|_window, cx| {
        let mut ed = super::Editor::new(cx);
        ed.auto_save_delay = Duration::from_millis(50);
        ed
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        untitled_editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("untitled text");
            });
            assert!(ed.is_dirty());
            assert!(
                ed.auto_save_task.is_none(),
                "Untitled editor must never schedule auto save"
            );
        });
    });
}

#[gpui::test]
fn test_debounced_auto_save_edge_cases(cx: &mut gpui::TestAppContext) {
    use gpui::EntityInputHandler;
    use std::time::Duration;

    struct TempTestFile {
        path: std::path::PathBuf,
    }
    impl Drop for TempTestFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    let file_name = format!(
        "inviscid_test_autosave_edge_{}_{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let temp_path = std::env::temp_dir().join(file_name);
    std::fs::write(&temp_path, "Edge case base\n").expect("Failed to write initial content");
    let _guard = TempTestFile {
        path: temp_path.clone(),
    };

    // 1. When auto_save is disabled in AppConfig, no task is scheduled on edit
    cx.update(|cx| {
        let mut config = crate::config::AppConfig::default();
        config.auto_save = false;
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let mut ed = super::Editor::new_with_path(temp_path.clone(), cx);
        ed.auto_save_delay = Duration::from_millis(50);
        ed
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("edit with auto_save disabled");
            });
            assert!(ed.is_dirty());
            assert!(
                ed.auto_save_task.is_none(),
                "Disabled auto_save config must not schedule task"
            );
        });
    });

    // 2. Enable auto_save, verify manual save cancels pending task
    cx.update(|_window, cx| {
        let mut config = crate::config::AppConfig::default();
        config.auto_save = true;
        cx.set_global(config);
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("new change");
            });
            assert!(ed.auto_save_task.is_some());

            // Manual save should immediately clear auto_save_task
            let task = ed.save_file_async(cx).expect("Save should succeed");
            assert!(
                ed.auto_save_task.is_none(),
                "Manual save must cancel auto save task"
            );
            drop(task);
        });
    });

    // 3. Setting read-only mode cancels pending task
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("another change");
            });
            assert!(ed.auto_save_task.is_some());

            ed.toggle_read_only();
            assert!(
                ed.auto_save_task.is_none(),
                "Setting read-only must cancel auto save task"
            );
            ed.toggle_read_only();
        });
    });

    // 4. InputHandler typing triggers debounced auto save
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_text_in_range(None, "typed via input handler", window, cx);
            assert!(ed.is_dirty());
            assert!(
                ed.auto_save_task.is_some(),
                "InputHandler typing must trigger debounced auto save"
            );
        });
    });
}

#[test]
fn test_dynamic_tab_size_indent_and_outdent() {
    use crate::buffer::{Position, Selection, TextBuffer};
    let mut buf = TextBuffer::from_str("line1\nline2\nline3", None);
    buf.set_selection(Selection::new(
        Position::new(crate::buffer::SourceLine::new(0), 0),
        Position::new(crate::buffer::SourceLine::new(2), 3),
    ));

    // Indent with tab_size 2
    buf.indent_lines_with_tab_size(2);
    assert_eq!(buf.to_string_content(), "  line1\n  line2\n  line3");

    // Outdent with tab_size 2
    buf.outdent_lines_with_tab_size(2);
    assert_eq!(buf.to_string_content(), "line1\nline2\nline3");

    // Indent with tab_size 4
    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_string_content(), "    line1\n    line2\n    line3");

    // Outdent with tab_size 4
    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_string_content(), "line1\nline2\nline3");
}

#[test]
fn test_soft_wrap_toggle_visual_lines() {
    use crate::editor::shaping::calculate_wrapped_visual_lines_with_runs_fallback;
    let long_text = "This is a very long line of text that exceeds standard container width and will wrap into multiple visual lines when soft wrap is active.";
    let width = px(200.0);
    let font_size = px(15.0);

    let wrapped_count = calculate_wrapped_visual_lines_with_runs_fallback(
        long_text,
        &[],
        font_size,
        width,
        true,
        false,
    );
    assert!(
        wrapped_count > 1,
        "Should wrap when soft_wrap is true, got {}",
        wrapped_count
    );

    let unwrapped_count = calculate_wrapped_visual_lines_with_runs_fallback(
        long_text,
        &[],
        font_size,
        width,
        false,
        false,
    );
    assert_eq!(
        unwrapped_count, 1,
        "Should never wrap when soft_wrap is false"
    );
}

#[gpui::test]
fn test_typography_and_settings_dynamic_sync(cx: &mut gpui::TestAppContext) {
    use super::{Editor, RenderMode};
    use gpui::Render;

    let mut config = crate::config::AppConfig::default();
    config.editor_font_size = 18.0;
    config.editor_width = crate::config::EditorWidth::Narrow;
    config.line_height = 2.0;
    config.soft_wrap = false;
    config.cursor_blink = false;
    config.default_render_mode = RenderMode::Source;
    cx.set_global(config);

    cx.add_window(|window, cx| {
        let mut editor = Editor::new(cx);
        assert_eq!(editor.render_mode, RenderMode::Source);
        assert_eq!(editor.font_size, 18.0);
        assert_eq!(editor.editor_width, crate::config::EditorWidth::Narrow);
        assert_eq!(editor.line_height, 2.0);
        assert_eq!(editor.soft_wrap, false);
        assert_eq!(editor.cursor_blink, false);
        assert!(!editor.has_blink_task());

        // Update global settings to simulate user modifying Settings panel
        let mut updated = cx.global::<crate::config::AppConfig>().clone();
        updated.editor_font_size = 24.0;
        updated.editor_width = crate::config::EditorWidth::Full;
        updated.line_height = 1.4;
        updated.soft_wrap = true;
        updated.cursor_blink = true;
        updated.default_render_mode = RenderMode::LivePreview;
        cx.set_global(updated);

        // Trigger render pass
        let _ = editor.render(window, cx);

        // Editor dynamically adopts updated settings
        assert_eq!(editor.render_mode, RenderMode::LivePreview);
        assert_eq!(editor.font_size, 24.0);
        assert_eq!(editor.editor_width, crate::config::EditorWidth::Full);
        assert_eq!(editor.line_height, 1.4);
        assert_eq!(editor.soft_wrap, true);
        assert_eq!(editor.cursor_blink, true);
        assert_eq!(editor.cursor_breathing, true);

        // Toggle cursor_breathing to false (classic blink mode)
        let mut config_breathing = cx.global::<crate::config::AppConfig>().clone();
        config_breathing.cursor_breathing = false;
        cx.set_global(config_breathing);
        let _ = editor.render(window, cx);
        assert_eq!(editor.cursor_breathing, false);

        // When cursor blink is reset, blink task is actively created in classic blink mode
        editor.reset_cursor_blink(cx);
        assert!(editor.has_blink_task());

        // Explicit user override on render mode should be preserved
        editor.set_render_mode(RenderMode::Source, cx);
        assert!(editor.has_explicit_render_mode);

        let mut config3 = cx.global::<crate::config::AppConfig>().clone();
        config3.default_render_mode = RenderMode::LivePreview;
        cx.set_global(config3);

        let _ = editor.render(window, cx);
        assert_eq!(
            editor.render_mode,
            RenderMode::Source,
            "Explicit mode must not be overridden by default"
        );

        editor
    });
}

#[test]
fn test_list_item_with_markdown_links_layout_height_matches_visible_text() {
    use crate::editor::layout::{
        LineLayoutContext, get_block_typography_with_metrics, get_line_layout_height,
    };
    use crate::markdown::MarkdownScanner;
    use gpui::px;

    let lines = vec![
        "- AI Logo generation [https://github.com/Nutlope/logocreator](https://github.com/Nutlope/logocreator)".to_string(),
        "- ACG 资源 [https://github.com/wotakumoe/wotaku](https://github.com/wotakumoe/wotaku)".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    assert_eq!(parsed.len(), 2);

    // In Live Preview under 800px width:
    // Visible text for line 0 is: "AI Logo generation https://github.com/Nutlope/logocreator" (57 chars)
    // It fits on a single visual line (57 * ~7px = ~400px < 800px).
    // Previously, raw_text (88 chars) wrapped or caused layout height to overestimate to 2 lines.
    let lcx = LineLayoutContext::live_preview(px(800.0));
    let typo = get_block_typography_with_metrics(&parsed[0].kind, 15.0, 1.6);
    let h0 = get_line_layout_height(&lines, 0, &parsed[0], lcx.clone());

    // Height must be exactly 1 visual line: padding_vertical + line_height
    assert_eq!(h0, typo.padding_vertical + typo.line_height);

    let h1 = get_line_layout_height(&lines, 1, &parsed[1], lcx);
    assert_eq!(h1, typo.padding_vertical + typo.line_height);
}

#[test]
fn test_source_mode_link_boundary_wrap_accuracy() {
    use crate::editor::LineLayoutContext;
    use crate::editor::layout::get_line_layout_height;
    use crate::markdown::MarkdownScanner;
    use gpui::px;

    // Line 9 from the user's issue:
    let line = "- 已收集了 763+ 款免费可商用的字体网站：ZeoSeven Fonts [https://fonts.zeoseven.com](https://fonts.zeoseven.com)";
    let lines = vec![line.to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);

    let font_size: f32 = 15.0;
    let line_height: f32 = 1.6;
    let single_line_h = px((font_size * line_height).round());

    // 1. In Live Preview when inactive, markers are collapsed and visible text fits in 1 line under 800px width.
    let lcx_live =
        LineLayoutContext::live_preview(px(800.0)).with_metrics(font_size, line_height, true);
    let h_live = get_line_layout_height(&lines, 0, &parsed[0], lcx_live);
    let typo = crate::editor::layout::get_block_typography_with_metrics(
        &parsed[0].kind,
        font_size,
        line_height,
    );
    assert_eq!(h_live, typo.padding_vertical + typo.line_height);

    // 2. In Source mode under 818px (available width 766px after 52px gutter), full raw markdown wraps to 2 visual lines.
    let lcx_src = LineLayoutContext::source(px(818.0)).with_metrics(font_size, line_height, true);
    let h_src = get_line_layout_height(&lines, 0, &parsed[0], lcx_src);
    assert_eq!(h_src, single_line_h * 2.0);
}

#[test]
fn test_source_mode_long_url_wrap_height_prevents_overlap() {
    use crate::editor::LineLayoutContext;
    use crate::editor::layout::get_line_layout_height;
    use crate::markdown::MarkdownScanner;
    use gpui::px;

    let lines = vec![
        "- AI Logo generation [https://github.com/Nutlope](https://github.com/Nutlope)".to_string(),
        "- 开源第三方 Youtube。没有广告，同时会阻止 Google 使用Cookie 和 JavaScript 跟踪 [https://github.com/FreeTubeApp/FreeTube](https://github.com/FreeTubeApp/FreeTube)".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    let font_size: f32 = 15.0;
    let line_height: f32 = 1.6;
    let single_line_h = px((font_size * line_height).round());

    // 1. Wide container (912px width, available width 860px after 52px gutter)
    let lcx_wide = LineLayoutContext::source(px(912.0)).with_metrics(font_size, line_height, true);
    let h0_wide = get_line_layout_height(&lines, 0, &parsed[0], lcx_wide.clone());
    assert_eq!(
        h0_wide, single_line_h,
        "Line 0 fits on 1 visual line in wide container"
    );

    let h1_wide = get_line_layout_height(&lines, 1, &parsed[1], lcx_wide);
    assert_eq!(
        h1_wide,
        single_line_h * 2.0,
        "Line 1 exceeds 860px and wraps to 2 visual lines"
    );

    // 2. Narrow container (720px width, available width 668px after 52px gutter)
    let lcx_narrow =
        LineLayoutContext::source(px(720.0)).with_metrics(font_size, line_height, true);
    let h0_narrow = get_line_layout_height(&lines, 0, &parsed[0], lcx_narrow);
    assert_eq!(
        h0_narrow,
        single_line_h * 2.0,
        "Line 0 wraps to 2 visual lines in narrow container"
    );
}

#[gpui::test]
fn test_live_preview_link_caret_disclosure_differential_layout_height(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};

    let content = "- 已收集了 763+ 款免费可商用的字体网站：ZeoSeven Fonts [https://fonts.zeoseven.com](https://fonts.zeoseven.com)\n- AI 漏洞挖掘自动化 [https://github.com/protectai/vulnhuntr](https://github.com/protectai/vulnhuntr)";

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(content, None), cx)
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            // 1. Cursor at line 0, column 0 (outside link): syntax markers are collapsed
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
            let layout1 = ed.layout_snapshot();
            let h0_collapsed = layout1.metrics.height(0).unwrap();
            let y1_collapsed = layout1.metrics.top(1).unwrap();

            // 2. Cursor moves into the link (col 45): syntax markers expand
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), 45));
            let layout2 = ed.layout_snapshot();
            let h0_expanded = layout2.metrics.height(0).unwrap();
            let y1_expanded = layout2.metrics.top(1).unwrap();

            assert!(
                h0_expanded > h0_collapsed,
                "Expanded line height ({:?}) must be greater than collapsed line height ({:?})",
                h0_expanded,
                h0_collapsed
            );
            assert!(
                y1_expanded > y1_collapsed,
                "Line 1 Y offset ({:?}) must shift down when Line 0 discloses link markers ({:?})",
                y1_expanded,
                y1_collapsed
            );

            // 3. Cursor moves back out of the link (col 0): line 0 collapses back to 1 line
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
            let layout3 = ed.layout_snapshot();
            assert_eq!(layout3.metrics.height(0).unwrap(), h0_collapsed);
            assert_eq!(layout3.metrics.top(1).unwrap(), y1_collapsed);
        });
    });
}

#[gpui::test]
fn test_text_system_native_line_wrapper_layout(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use crate::editor::RenderMode;
    use gpui::px;

    let content = "# Heading Line\nThis is a long paragraph that wraps across multiple visual lines when constrained to a narrow viewport width.\n- Short bullet item";
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(content, None), cx)
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert!(
                ed.text_system.is_some(),
                "Editor must hold native TextSystem handle"
            );

            let layout = ed.layout_snapshot();
            assert_eq!(layout.metrics.heights().len(), 3);
            assert!(layout.metrics.total_height() > px(0.0));

            ed.set_render_mode(RenderMode::Source, _cx);
            let src_layout = ed.layout_snapshot();
            assert_eq!(src_layout.render_mode, RenderMode::Source);
            assert_eq!(src_layout.metrics.heights().len(), 3);
        });
    });
}

#[gpui::test]
fn test_line_wrapper_matches_shape_text_across_widths(cx: &mut gpui::TestAppContext) {
    use crate::buffer::Position;
    use crate::buffer::TextBuffer;
    use gpui::px;

    let content = "## 2025.4\n- AI Logo generation [https://github.com/Nutlope/logocreator](https://github.com/Nutlope/logocreator)\n- 开源第三方 Youtube。没有广告，同时会阻止 Google 使用Cookie 和 JavaScript 跟踪 https://github.com/FreeTubeApp/FreeTube";

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(content, None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _cx| {
            let ts = ed.text_system.clone().unwrap();
            ed.viewport_bounds =
                gpui::Bounds::new(gpui::Point::default(), gpui::size(px(1200.0), px(800.0)));

            // 1. First layout snapshot when cursor is at (0, 0)
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
            let layout_initial = ed.layout_snapshot();
            assert_eq!(layout_initial.metrics.height(1).unwrap(), px(32.0));
            assert_eq!(layout_initial.metrics.top(2).unwrap(), px(106.0));

            // 2. Move cursor to "Nut|lope" in line 1
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(1), 26));
            let layout = ed.layout_snapshot();
            assert_eq!(layout.metrics.height(1).unwrap(), px(56.0));
            assert_eq!(layout.metrics.top(2).unwrap(), px(130.0));
            assert!(
                layout.metrics.top(2).unwrap()
                    >= layout.metrics.top(1).unwrap() + layout.metrics.height(1).unwrap()
            );

            let parsed_lines = &layout.parsed_lines;
            let line1 = &parsed_lines.row(1).unwrap();
            let vis_text = line1.visible_text(true, 26, false);
            let typo = crate::editor::layout::get_block_typography_with_metrics(
                &line1.kind,
                ed.font_size,
                ed.line_height,
            );

            let font = gpui::font(crate::platform::platform_ui_font());
            let theme = crate::theme::Theme::default();
            let scx =
                crate::editor::shaping::LineShapingContext::new(&theme, None, false, true, 26);
            let (line_str, runs) = crate::editor::shaping::build_line_runs(
                &line1.spans,
                scx,
                None,
                &window.text_style(),
            );

            // 3. Verify that line_wrapper wrap count and shape_text wrap count match across widths
            for w_val in (600..=950).step_by(5) {
                let test_w = px(w_val as f32);
                let mut w_seg = ts.line_wrapper(font.clone(), typo.font_size);
                let wrapper_count = w_seg
                    .wrap_line(
                        &[gpui::LineFragment::text(&vis_text)],
                        test_w,
                        gpui::IndentAdjustment::default(),
                    )
                    .count()
                    + 1;
                let shaped = window
                    .text_system()
                    .shape_text(
                        line_str.clone().into(),
                        typo.font_size,
                        &runs,
                        Some(test_w),
                        None,
                    )
                    .unwrap();
                let shape_count = shaped[0].wrap_boundaries.len() + 1;
                assert_eq!(
                    wrapper_count, shape_count,
                    "Mismatch at width {:?}: wrapper={} vs shape={}",
                    test_w, wrapper_count, shape_count
                );
            }
        });
    });
}

/// Verifies that IME composition keeps marker disclosure pinned to the composition anchor.
#[gpui::test]
fn test_ime_composition_pins_disclosure_to_composition_anchor(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use gpui::{Bounds, EntityInputHandler, point, px, size};

    let content = "已收集了 763+ 款免费可商用的字体网站：ZeoSeven Fonts [https://fonts.zeoseven.com](https://fonts.zeoseven.com)\n尾随行";

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(content, None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };

            let line_len = ed
                .buffer_mut()
                .line(crate::buffer::SourceLine::new(0))
                .unwrap()
                .chars()
                .count();
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), line_len));
            let before = ed.layout_snapshot();
            let before_height = before.metrics.height(0).unwrap();
            let before_total = before.metrics.total_height();
            let before_visible = before
                .parsed_lines
                .row(0)
                .unwrap()
                .visible_text(true, line_len, false)
                .chars()
                .count();
            assert!(before_total > before_height + before.metrics.height(1).unwrap());

            ed.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);

            assert_eq!(
                ed.disclosure_col(),
                line_len,
                "disclosure must stay pinned to the composition anchor, not follow the preedit tail"
            );
            let during = ed.layout_snapshot();
            let during_visible =
                during
                    .parsed_lines
                    .row(0)
                    .unwrap()
                    .visible_text(true, ed.disclosure_col(), false);
            assert!(
                during_visible.ends_with("ni"),
                "the preedit must be included in the shaped line after the visible content"
            );
            assert_eq!(during_visible.chars().count(), before_visible + 2);
            assert!(
                during.metrics.height(0).unwrap() >= before_height
                    && during.metrics.total_height() >= before_total,
                "composition may add wrapped rows but must not collapse document geometry"
            );

            ed.replace_text_in_range(None, "你", window, cx);
            let after = ed.layout_snapshot();
            assert_eq!(ed.disclosure_col(), line_len + 1);
            assert!(
                after.metrics.height(0).unwrap() < before_height,
                "markers hide once the committed caret leaves the construct"
            );
        });
    });
}

/// Verifies that composing on an empty line renders and measures the underlined preedit inline.
#[gpui::test]
fn test_ime_composition_on_empty_line_is_inline_and_underlined(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use gpui::{Bounds, EntityInputHandler, point, px, size};

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str("上一行\n", None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(1), 0));
            let before = ed.layout_snapshot();
            let before_height = before.metrics.height(1).unwrap();
            assert!(
                before
                    .parsed_lines
                    .row(1)
                    .unwrap()
                    .visible_text(true, 0, false)
                    .is_empty(),
                "the fixture line must start empty"
            );

            ed.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);

            let during = ed.layout_snapshot();
            assert_eq!(
                during
                    .parsed_lines
                    .row(1)
                    .unwrap()
                    .visible_text(true, 0, false),
                "ni",
                "an in-flight preedit must participate in line shaping"
            );
            assert_eq!(
                during.metrics.height(1).unwrap(),
                before_height,
                "an empty line must not grow while composing"
            );
            assert_eq!(during.metrics.total_height(), before.metrics.total_height());
            let (line, runs) = crate::editor::shaping::build_line_runs(
                &during.parsed_lines.row(1).unwrap().spans,
                crate::editor::shaping::LineShapingContext::new(
                    &crate::theme::Theme::default(),
                    None,
                    false,
                    true,
                    ed.disclosure_col(),
                )
                .with_ime_preedit(ed.ime_preedit_on_line(crate::buffer::SourceLine::new(1))),
                None,
                &window.text_style(),
            );
            assert_eq!(line, "ni");
            assert!(runs[0].underline.is_some());
        });
    });
}

/// Verifies that an active IME composition participates in width measurement and wrapping.
#[gpui::test]
fn test_ime_composition_reserves_width_and_wraps(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use gpui::{Bounds, EntityInputHandler, point, px, size};

    let long_cjk = "这是一段用于测试软换行行为的中文段落，组合输入时行内断行点是否会发生变化，直接决定整行会不会在输入字母时抖动。".repeat(3);
    let content = [long_cjk.as_str(), "尾随行"].join("\n");

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(&content, None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            let theme = crate::theme::Theme::default();
            let font_size = px(ed.font_size);
            let line_height = px((ed.font_size * ed.line_height).round());

            let probe = |ed: &super::Editor,
                         window: &mut gpui::Window,
                         caret_col: usize,
                         tracked_col: usize| {
                let layout = ed.layout_snapshot();
                let parsed = &layout.parsed_lines.row(0).unwrap();
                let disclosure = ed.disclosure_col();
                let available = crate::editor::geometry::resolve_inner_available_width_scaled(
                    crate::editor::shaping::compute_content_width(px(1000.0), ed.render_mode),
                    &parsed.kind,
                    ed.render_mode,
                    px(0.0),
                    ed.font_size,
                );
                let scx = crate::editor::shaping::LineShapingContext::new(
                    &theme, None, false, true, disclosure,
                );
                let (line_str, runs) = crate::editor::shaping::build_line_runs(
                    &parsed.spans,
                    scx,
                    None,
                    &window.text_style(),
                );
                let shaped = window
                    .text_system()
                    .shape_text(line_str.into(), font_size, &runs, Some(available), None)
                    .unwrap();
                let follow_x = shaped[0]
                    .position_for_index(
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            tracked_col,
                            &parsed.spans,
                            true,
                            disclosure,
                            false,
                            false,
                        ),
                        line_height,
                    )
                    .map(|p| p.x)
                    .unwrap_or(px(0.0));
                let caret_row = shaped[0]
                    .position_for_index(
                        crate::editor::shaping::raw_col_to_visible_byte_with_selection(
                            caret_col,
                            &parsed.spans,
                            true,
                            disclosure,
                            false,
                            false,
                        ),
                        line_height,
                    )
                    .map(|p| (f32::from(p.y) / f32::from(line_height)).round() as usize)
                    .unwrap_or(0);
                (
                    shaped[0].wrap_boundaries.len() + 1,
                    caret_row,
                    follow_x,
                    layout.metrics.height(0).unwrap(),
                    layout.metrics.total_height(),
                )
            };

            let line_len = ed
                .buffer_mut()
                .line(crate::buffer::SourceLine::new(0))
                .unwrap()
                .chars()
                .count();
            let preedit = "zhongguo";
            let u16_len = preedit.encode_utf16().count();
            for col in [20usize, 90] {
                assert!(col < line_len);
                ed.buffer_mut()
                    .set_cursor(Position::new(crate::buffer::SourceLine::new(0), col));
                let before = probe(ed, window, col, col);

                ed.replace_and_mark_text_in_range(
                    None,
                    preedit,
                    Some(u16_len..u16_len),
                    window,
                    cx,
                );
                let during = probe(ed, window, col + u16_len, col + u16_len);

                assert!(
                    during.2 != before.2 || during.0 > before.0 || during.1 > before.1,
                    "col {col}: the composition width must move the caret or create a wrapped row"
                );

                ed.replace_text_in_range(None, "你", window, cx);
                assert!(ed.marked_range.is_none());
                assert!(
                    ed.buffer_mut()
                        .line(crate::buffer::SourceLine::new(0))
                        .unwrap()
                        .contains('你'),
                    "col {col}: the committed character must land in the document"
                );
            }
        });
    });
}

#[gpui::test]
fn heading_enter_keeps_source_block_separators_across_modes(cx: &mut gpui::TestAppContext) {
    use super::{RenderMode, actions::Newline};
    use crate::buffer::{Position, TextBuffer};
    use gpui::EntityInputHandler;

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str("# 参考", None), cx)
    });
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_render_mode(super::RenderMode::LivePreview, cx);
            ed.buffer.set_cursor(Position::new(SourceLine::new(0), 2));
            window.focus(&ed.focus_handle, cx);
        });
    });
    cx.run_until_parked();
    for count in 1..=3 {
        cx.dispatch_action(Newline);
        cx.update(|_window, cx| {
            editor.update(cx, |ed, cx| {
                let expected = format!("{}# 参考", "\n".repeat(2 * count));
                assert_eq!(ed.buffer.to_string_normalized(), expected);
                assert_eq!(
                    ed.buffer.cursor_pos(),
                    Position::new(SourceLine::new(2 * count), 2)
                );
                let selection = ed.buffer.selection();
                ed.set_render_mode(RenderMode::Source, cx);
                assert_eq!(ed.buffer.to_string_normalized(), expected);
                let incremental = ed.layout_snapshot();
                ed.invalidate_layout_cache();
                let full = ed.layout_snapshot();
                assert_eq!(incremental.parsed_lines, full.parsed_lines);
                for index in 0..count {
                    assert!(
                        ed.buffer
                            .line_text(SourceLine::new(2 * index))
                            .unwrap()
                            .is_empty()
                    );
                    assert!(
                        ed.buffer
                            .line_text(SourceLine::new(2 * index + 1))
                            .unwrap()
                            .is_empty()
                    );
                }
                ed.set_render_mode(super::RenderMode::LivePreview, cx);
                assert_eq!(ed.buffer.to_string_normalized(), expected);
                assert_eq!(ed.buffer.selection(), selection);
                ed.undo(cx);
                let before = format!("{}# 参考", "\n".repeat(2 * (count - 1)));
                assert_eq!(ed.buffer.to_string_normalized(), before);
                ed.redo(cx);
                assert_eq!(ed.buffer.to_string_normalized(), expected);
            });
        });
    }
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer.set_cursor(Position::new(SourceLine::new(4), 0));
            // Input through the same boundary as committed IME/keyboard text.
            ed.replace_text_in_range(None, "前言", window, cx);
            assert_eq!(ed.buffer.to_string_normalized(), "\n\n\n\n前言\n\n# 参考");
            ed.set_render_mode(RenderMode::Source, cx);
            assert_eq!(ed.buffer.line_text(SourceLine::new(5)).as_deref(), Some(""));
            ed.set_render_mode(super::RenderMode::LivePreview, cx);
            assert_eq!(ed.buffer.to_string_normalized(), "\n\n\n\n前言\n\n# 参考");
        });
    });
}

#[gpui::test]
fn ime_cancel_does_not_swallow_next_independent_backspace(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use gpui::EntityInputHandler;

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str("# 参考", None), cx)
    });
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer.set_cursor(Position::new(SourceLine::new(0), 4));
            window.focus(&ed.focus_handle, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
            assert_eq!(ed.buffer.to_string_normalized(), "# 参考n");
            ed.replace_and_mark_text_in_range(None, "", None, window, cx);
            assert_eq!(ed.buffer.to_string_normalized(), "# 参考");
            assert!(ed.marked_range.is_none());
        });
    });
    // The platform owns the processed IME key. The next editor action is a new key,
    // even if it arrives immediately after cancellation.
    cx.dispatch_action(super::actions::Backspace);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(ed.buffer.to_string_normalized(), "# 参");
        });
    });
}

/// Platform callbacks may cancel via either replacement API, with explicit or marked ranges.
#[gpui::test]
fn ime_cancellation_only_replaces_marked_text(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use gpui::EntityInputHandler;

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str("", None), cx)
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            for mode in [super::RenderMode::Source, super::RenderMode::LivePreview] {
                for committed in ["# 参考", "# 🦀参考"] {
                    for explicit_range in [false, true] {
                        for cancel_with_mark in [false, true] {
                            ed.buffer = TextBuffer::from_str(committed, None);
                            ed.invalidate_layout_cache();
                            ed.set_render_mode(mode, cx);
                            ed.buffer.set_cursor(Position::new(
                                SourceLine::new(0),
                                committed.chars().count(),
                            ));
                            let start = committed.encode_utf16().count();
                            ed.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                            assert_eq!(ed.marked_range, Some(start..start + 1));
                            let range = explicit_range.then_some(start..start + 1);
                            if cancel_with_mark {
                                ed.replace_and_mark_text_in_range(range, "", None, window, cx);
                            } else {
                                ed.replace_text_in_range(range, "", window, cx);
                            }
                            assert_eq!(ed.buffer.to_string_normalized(), committed);
                            assert!(ed.marked_range.is_none());
                            assert_eq!(ed.buffer.cursor_pos().col, committed.chars().count());
                            ed.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                            ed.replace_text_in_range(None, "你", window, cx);
                            assert_eq!(ed.buffer.to_string_normalized(), format!("{committed}你"));
                            assert!(ed.marked_range.is_none());
                        }
                    }
                }
            }
        });
    });
}

#[test]
fn test_syntax_highlighting_runs_in_live_preview_and_source_modes() {
    use crate::editor::shaping::{LineShapingContext, build_line_runs};
    use crate::markdown::InlineSpan;
    use crate::syntax::token::SyntaxToken;
    use crate::theme::Theme;
    use gpui::{FontStyle, TextStyle};

    let theme = Theme::default();
    let base_style = TextStyle::default();

    let spans = vec![
        InlineSpan::syntax("fn", (0, 2), Some(SyntaxToken::Keyword)),
        InlineSpan::plain(" ", (2, 3)),
        InlineSpan::syntax("main", (3, 7), Some(SyntaxToken::Function)),
        InlineSpan::syntax("()", (7, 9), Some(SyntaxToken::Punctuation)),
        InlineSpan::plain(" ", (9, 10)),
        InlineSpan::syntax("// entry", (10, 18), Some(SyntaxToken::Comment)),
    ];

    let live_scx = LineShapingContext::new(&theme, Some(theme.code_block_text), false, false, 0);
    let (live_text, live_runs) = build_line_runs(&spans, live_scx, None, &base_style);
    assert_eq!(live_text, "fn main() // entry");
    assert_eq!(live_runs.len(), 6);
    assert_eq!(live_runs[0].color, theme.syntax_keyword);
    assert_eq!(live_runs[1].color, theme.code_block_text);
    assert_eq!(live_runs[2].color, theme.syntax_function);
    assert_eq!(live_runs[3].color, theme.syntax_punctuation);
    assert_eq!(live_runs[4].color, theme.code_block_text);
    assert_eq!(live_runs[5].color, theme.syntax_comment);
    assert_eq!(live_runs[5].font.style, FontStyle::Italic);

    let src_scx = LineShapingContext::new(&theme, None, true, false, 0);
    let (src_text, src_runs) = build_line_runs(&spans, src_scx, None, &base_style);
    assert_eq!(src_text, "fn main() // entry");
    assert_eq!(src_runs.len(), 6);
    assert_eq!(src_runs[0].color, theme.syntax_keyword);
    assert_eq!(src_runs[1].color, theme.text_primary);
    assert_eq!(src_runs[2].color, theme.syntax_function);
    assert_eq!(src_runs[3].color, theme.syntax_punctuation);
    assert_eq!(src_runs[4].color, theme.text_primary);
    assert_eq!(src_runs[5].color, theme.syntax_comment);
    assert_eq!(src_runs[5].font.style, FontStyle::Italic);
}

#[gpui::test]
fn test_code_block_incremental_edit_and_syntax_cache_invalidation(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::syntax::registry::register_global_wasm_grammar;
    use crate::syntax::token::SyntaxToken;

    let _syntax_lock = crate::syntax::registry::TEST_GLOBAL_SYNTAX_LOCK.write();
    let wasm_bytes = include_bytes!("../../tests/fixtures/tree-sitter-json.wasm");
    register_global_wasm_grammar("json", wasm_bytes, None)
        .expect("Failed to register JSON WASM grammar");

    let doc = "```json\n{\n\n  \"count\": 1\n}\n```";
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx)
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            let snap1 = ed.layout_snapshot();
            assert!(snap1.parsed_lines.row(3).unwrap().spans.iter().any(|s| {
                s.text == "\"count\"" && s.syntax_token == Some(SyntaxToken::Variable)
            }));
            assert!(
                snap1
                    .parsed_lines
                    .row(3)
                    .unwrap()
                    .spans
                    .iter()
                    .any(|s| { s.text == "1" && s.syntax_token == Some(SyntaxToken::Number) })
            );

            // Edit inside the code block across a blank line: change `1` (Number) to `"ok"` (String)
            ed.buffer_mut()
                .set_cursor(Position::new(crate::buffer::SourceLine::new(3), 11));
            ed.buffer_mut()
                .drag_selection_to(Position::new(crate::buffer::SourceLine::new(3), 12));
            ed.buffer_mut().insert_text("\"ok\"");

            let snap2 = ed.layout_snapshot();
            assert!(
                snap2
                    .parsed_lines
                    .row(3)
                    .unwrap()
                    .spans
                    .iter()
                    .any(|s| { s.text == "\"ok\"" && s.syntax_token == Some(SyntaxToken::String) })
            );
        });
    });
}

#[gpui::test]
fn test_quoted_code_block_incremental_edit_matches_full_rebuild(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::syntax::registry::register_global_wasm_grammar;
    use gpui::{AppContext, Bounds, point, px, size};

    let _syntax_lock = crate::syntax::registry::TEST_GLOBAL_SYNTAX_LOCK.write();
    let wasm_bytes = include_bytes!("../../tests/fixtures/tree-sitter-json.wasm");
    register_global_wasm_grammar("json", wasm_bytes, None)
        .expect("Failed to register JSON WASM grammar");

    let original = "> ```json\n> {\n>   \"count\": 1\n> }\n> ```\nafter";
    let edited = "> ```json\n> {\n>   \"count\": 2\n> }\n> ```\nafter";
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(original, None), cx)
    });
    let ground_truth = cx.update(|_window, cx| {
        cx.new(|cx| super::Editor::new_with_buffer(TextBuffer::from_str(edited, None), cx))
    });
    cx.run_until_parked();

    let viewport = Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    };
    let (incremental, full) = cx.update(|_window, cx| {
        let incremental = editor.update(cx, |ed, _cx| {
            ed.viewport_bounds = viewport;
            ed.ensure_layout_cache();
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(2), 14));
            ed.buffer_mut()
                .record_single_line_edit(SourceLine::new(2), |line, _| {
                    line.replace_range(13..14, "2");
                });
            ed.ensure_layout_cache();
            ed.layout_snapshot()
        });
        let full = ground_truth.update(cx, |ed, _cx| {
            ed.viewport_bounds = viewport;
            ed.ensure_layout_cache();
            ed.layout_snapshot()
        });
        (incremental, full)
    });

    assert_eq!(incremental.parsed_lines, full.parsed_lines);
    assert_eq!(incremental.metrics.heights(), full.metrics.heights());
    assert_eq!(incremental.metrics.offsets(), full.metrics.offsets());
}

#[gpui::test]
fn test_editor_save_preserves_line_ending_and_tracks_mtime(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("crlf_doc.md");
    let crlf_content = "# Title\r\n\r\nFirst paragraph\r\n";
    std::fs::write(&test_file, crlf_content).unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(ed.buffer().line_ending(), crate::buffer::LineEnding::CrLf);
            assert_eq!(
                ed.external_disk_hash,
                Some(crate::fs::read_file_hash(&test_file).unwrap())
            );
        });
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("Updated line\r\n");
            });
            let task = ed.save_file_async(cx).expect("save should succeed");
            cx.spawn(async move |_this, _cx| {
                task.await.unwrap();
            })
            .detach();
        });
    });
    cx.run_until_parked();

    let read_back = std::fs::read_to_string(&test_file).unwrap();
    assert!(read_back.contains("\r\n"));

    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert!(!ed.is_dirty());
            assert_eq!(
                ed.external_disk_hash,
                Some(crate::fs::read_file_hash(&test_file).unwrap())
            );
        });
    });
}

#[gpui::test]
fn test_external_change_reloads_clean_editor(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("external.md");
    std::fs::write(&test_file, "before").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();

    std::fs::write(&test_file, "after").unwrap();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.handle_external_file_change(cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.read_with(cx, |ed, _| {
            assert!(!ed.is_loading());
            assert_eq!(ed.buffer().to_string_content(), "after");
            assert!(!ed.external_change_pending());
        });
    });
}

#[gpui::test]
fn test_external_change_preserves_dirty_editor_until_reload(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("external_dirty.md");
    std::fs::write(&test_file, "before").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| ed.buffer_mut().insert_text(" local"));
        });
    });
    std::fs::write(&test_file, "on disk").unwrap();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.handle_external_file_change(cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.buffer().to_string_content(), " localbefore");
            assert!(ed.external_change_pending());
            assert!(ed.save_file_async(cx).is_err());

            ed.reload_file(cx).unwrap();
            assert!(ed.is_loading());
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.read_with(cx, |ed, _| {
            assert!(!ed.is_loading());
            assert_eq!(ed.buffer().to_string_content(), "on disk");
            assert!(!ed.external_change_pending());
        });
    });
}

#[gpui::test]
fn async_reload_keeps_background_worker_active_for_subsequent_edits(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("reload_edit.md");
    std::fs::write(&test_file, "initial").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();

    std::fs::write(&test_file, "# Reloaded\n$$E = mc^2$$\n").unwrap();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.reload_file(cx).unwrap();
            assert!(ed.is_loading());
            assert!(ed.load_task.is_some());
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            assert!(!ed.is_loading());
            assert!(ed.prepared_document.is_some());
            assert_eq!(
                ed.layout_snapshot().parsed_lines.row(0).unwrap().kind,
                crate::markdown::BlockKind::Heading { level: 1 }
            );
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut()
                    .set_cursor(super::Position::new(SourceLine::new(0), 2));
                ed.buffer_mut().insert_text("Updated ");
            });
            let _ = ed.layout_snapshot();
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.read_with(cx, |ed, _| {
            let prepared = ed.prepared_document.as_ref().expect("prepared snapshot");
            assert_eq!(prepared.revision, ed.buffer().revision());
            assert_eq!(prepared.windows[0].rows[0].raw_text, "# Updated Reloaded");
        });
    });
}

#[gpui::test]
fn test_keep_local_changes_allows_explicit_save(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("external_keep_local.md");
    std::fs::write(&test_file, "before").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| ed.buffer_mut().insert_text(" local"));
        });
    });
    std::fs::write(&test_file, "on disk").unwrap();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.handle_external_file_change(cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            assert!(ed.external_change_pending());
            ed.keep_local_changes(cx);
            assert!(!ed.external_change_pending());
            let task = ed
                .save_file_async(cx)
                .expect("explicit save should succeed");
            cx.spawn(async move |_this, _cx| task.await.unwrap())
                .detach();
        });
    });
    cx.run_until_parked();

    assert_eq!(std::fs::read_to_string(&test_file).unwrap(), " localbefore");
}

#[gpui::test]
fn test_deleted_file_can_be_kept_and_recreated(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("external_deleted.md");
    std::fs::write(&test_file, "before").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();
    std::fs::remove_file(&test_file).unwrap();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.handle_external_file_change(cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.external_change, super::ExternalChangeState::Deleted);
            assert!(ed.save_file_async(cx).is_err());
            ed.keep_local_changes(cx);
            let task = ed
                .save_file_async(cx)
                .expect("save should recreate the file");
            cx.spawn(async move |_this, _cx| task.await.unwrap())
                .detach();
        });
    });
    cx.run_until_parked();

    assert_eq!(std::fs::read_to_string(&test_file).unwrap(), "before");
}

#[gpui::test]
fn async_save_preserves_mid_save_edits_and_rejects_unnotified_disk_conflicts(
    cx: &mut gpui::TestAppContext,
) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("async_save_conflict.md");
    std::fs::write(&test_file, "initial").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();

    // 1. Editing during an in-flight async save writes the snapshot cleanly and keeps is_dirty().
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| ed.buffer_mut().insert_text("first "));
            let task = ed.save_file_async(cx).expect("save starts asynchronously");
            cx.spawn(async move |_this, _cx| task.await.unwrap())
                .detach();
            ed.perform_edit(cx, |ed| ed.buffer_mut().insert_text("second "));
        });
    });
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&test_file).unwrap(),
        "first initial"
    );
    editor.read_with(cx, |ed, _| {
        assert!(ed.is_dirty());
        assert_eq!(ed.buffer().to_string_content(), "first second initial");
    });

    // 2. Unnotified external disk modification aborts async save cleanly and sets Pending.
    std::fs::write(&test_file, "external change").unwrap();
    let result_slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = result_slot.clone();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            let task = ed
                .save_file_async(cx)
                .expect("conflict checked in background");
            cx.spawn(async move |_this, _cx| {
                *slot.lock().unwrap() = Some(task.await);
            })
            .detach();
        });
    });
    cx.run_until_parked();
    assert!(result_slot.lock().unwrap().take().unwrap().is_err());
    assert_eq!(
        std::fs::read_to_string(&test_file).unwrap(),
        "external change"
    );
    editor.read_with(cx, |ed, _| {
        assert!(ed.external_change_pending());
    });
}

#[gpui::test]
fn test_file_watcher_detects_atomic_external_replacement(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let test_file = temp_dir.path().join("watched.md");
    std::fs::write(&test_file, "before").unwrap();

    let (editor, cx) =
        cx.add_window_view(|_window, cx| super::Editor::new_with_path(test_file.clone(), cx));
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| ed.start_file_watcher_for_test(cx));
    });
    cx.run_until_parked();

    crate::fs::atomic_write(&test_file, "after").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut updated = false;
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        updated = cx.update(|_window, cx| editor.read(cx).buffer().to_string_content() == "after");
        if updated {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(
        updated,
        "the watcher should reload a clean editor after replacement"
    );
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| ed.file_watch_task = None);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn test_scrollbar_bottom_matches_wheel_max_scroll(cx: &mut gpui::TestAppContext) {
    use gpui::{Bounds, Point, ScrollDelta, ScrollEvent, point, px, size};

    let content = (0..100)
        .map(|i| format!("Line content number {}", i))
        .collect::<Vec<_>>()
        .join("\n");

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&content, None), cx)
    });
    cx.run_until_parked();

    let track_h = px(600.0);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), track_h),
            };

            let initial_total_h = ed.get_total_content_height();
            assert!(initial_total_h > track_h);
            let initial_max = ed.scrollbar_metrics(track_h, initial_total_h).max_scroll;
            ed.scroll.set_direct(initial_max, initial_max);

            // Settle lazy bottom-viewport measurement before checking bottom clamping.
            let mut settled_max = initial_max;
            for _ in 0..8 {
                ed.prepare_viewport_layout();
                let next_max = ed.get_max_scroll_top();
                ed.scroll.set_direct(next_max, next_max);
                if next_max == settled_max {
                    break;
                }
                settled_max = next_max;
            }

            let total_h = ed.get_total_content_height();
            assert!(total_h > track_h);

            let metrics = ed.scrollbar_metrics(track_h, total_h);
            let wheel_max_scroll = ed.get_max_scroll_top();

            assert_eq!(metrics.max_scroll, wheel_max_scroll);
            assert!(metrics.has_overflow);
            assert_eq!(ed.scroll.current_scroll_top, metrics.max_scroll);

            let wheel_event = ScrollEvent {
                delta: ScrollDelta::Lines(Point::new(0.0, -3.0)),
                ..Default::default()
            };
            ed.handle_scroll_wheel(&wheel_event, cx);

            assert_eq!(ed.scroll.target_scroll_top, metrics.max_scroll);
        });
    });

    let short_content = "Line 1\nLine 2\nLine 3\n";
    let (short_editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(short_content, None), cx)
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        short_editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), track_h),
            };
            let total_h = ed.get_total_content_height();
            assert!(total_h < track_h);
            assert_eq!(ed.get_max_scroll_top(), px(0.0));

            let wheel_event = ScrollEvent {
                delta: ScrollDelta::Lines(Point::new(0.0, -3.0)),
                ..Default::default()
            };
            ed.handle_scroll_wheel(&wheel_event, cx);
            assert_eq!(ed.scroll.target_scroll_top, px(0.0));
        });
    });
}

#[gpui::test]
fn test_paragraph_with_inline_code_layout_height_matches_shape_text(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use crate::editor::layout::{LineLayoutContext, get_line_layout_height};
    use crate::editor::shaping::{LineShapingContext, build_line_runs};
    use gpui::px;

    // Semantic fixture: a paragraph with mixed CJK text and inline code spans followed by a subsequent paragraph.
    let doc = "这是一个包含中文文本与 `inline_code()` 等宽代码片段的段落，用于验证排版高度计算与实际视觉折行严格对齐。\n这是紧随其后的第二个段落，用于验证段落之间具有严格正确的垂直定位，绝不重叠。";

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _cx| {
            let layout = ed.layout_snapshot();
            assert_eq!(layout.parsed_lines.len(), 2, "Fixture must have exactly 2 lines");

            let parsed_0 = &layout.parsed_lines.row(0).unwrap();
            let typo_0 = crate::editor::layout::get_block_typography_with_metrics(
                &parsed_0.kind,
                ed.font_size,
                ed.line_height,
            );
            let theme = crate::theme::Theme::default();
            let scx = LineShapingContext::new(&theme, None, false, false, 0);
            let (line_str, runs) = build_line_runs(
                &parsed_0.spans,
                scx,
                None,
                &window.text_style(),
            );

            let ts = ed.text_system.clone().unwrap();

            // Verify across diverse viewport widths (from narrow 400px to wide 1200px)
            for w_val in (400..=1200).step_by(20) {
                let test_w = px(w_val as f32);
                let shaped = window
                    .text_system()
                    .shape_text(
                        line_str.clone().into(),
                        typo_0.font_size,
                        &runs,
                        Some(test_w),
                        None,
                    )
                    .unwrap();
                let expected_lines = shaped[0].wrap_boundaries.len() + 1;

                let calculated_lines = crate::editor::shaping::calculate_visual_lines_with_runs(
                    &line_str,
                    &runs,
                    window.text_style().font(),
                    typo_0.font_size,
                    test_w,
                    true,
                    Some(&ts),
                    false,
                );

                assert_eq!(
                    calculated_lines,
                    expected_lines,
                    "Visual lines mismatch at width {}: calculated={}, shaped={}",
                    w_val, calculated_lines, expected_lines
                );

                let lcx = LineLayoutContext::new(
                    false,
                    None,
                    0,
                    crate::editor::RenderMode::LivePreview,
                    test_w,
                    None,
                )
                .with_metrics(ed.font_size, ed.line_height, true)
                .with_text_system(Some(ts.clone()));

                let line_height = get_line_layout_height(
                    &ed.buffer.lines(),
                    0,
                    parsed_0,
                    lcx,
                );
                let expected_height = typo_0.padding_vertical + typo_0.line_height * (expected_lines as f32);
                assert_eq!(
                    line_height,
                    expected_height,
                    "Line height mismatch at width {}: got {:?}, expected {:?}",
                    w_val, line_height, expected_height
                );
            }

            // Verify that subsequent line Y offset strictly starts after the first line's full height (no overlap)
            assert_eq!(
                layout.metrics.top(1).unwrap(),
                layout.metrics.top(0).unwrap() + layout.metrics.height(0).unwrap(),
                "Subsequent line offset must strictly equal previous line Y + height (no vertical overlap)"
            );
        });
    });
}

#[test]
fn test_line_visual_indent_chars() {
    use crate::editor::RenderMode;
    use crate::editor::layout::DocumentLayoutCache;
    use crate::markdown::{MarkdownScanner, line_visual_indent_chars};

    let lines = [
        "- top",
        "  - nested",
        "    1. deep",
        "plain text",
        "> quote",
        "  > indented quote",
        ">   - list inside quote",
    ];
    let parsed =
        MarkdownScanner::scan_source(&lines.iter().map(|s| s.to_string()).collect::<Vec<_>>());

    // Pure syntax prefix leading indent columns:
    assert_eq!(line_visual_indent_chars(&parsed[0]), 0);
    assert_eq!(line_visual_indent_chars(&parsed[1]), 2);
    assert_eq!(line_visual_indent_chars(&parsed[2]), 4);
    assert_eq!(line_visual_indent_chars(&parsed[3]), 0);
    assert_eq!(line_visual_indent_chars(&parsed[4]), 0);
    assert_eq!(line_visual_indent_chars(&parsed[5]), 2);
    // `>   - list inside quote` keeps the quote border at col 0;
    // the inner spaces before `-` contribute only to the list content indent.
    assert_eq!(line_visual_indent_chars(&parsed[6]), 0);

    // Source mode always resolves to 0px indent via compute_indent_px.
    assert_eq!(
        DocumentLayoutCache::compute_indent_px(&parsed[1], RenderMode::Source, px(8.0)),
        px(0.0)
    );
    assert_eq!(
        DocumentLayoutCache::compute_indent_px(&parsed[1], RenderMode::LivePreview, px(8.0)),
        px(16.0)
    );
}

#[test]
fn test_layout_cache_visual_indent_px() {
    use crate::buffer::TextBuffer;
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::RenderMode;
    use gpui::{TestAppContext, px};

    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        cx.set_global(AppConfig::default());
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let buf = TextBuffer::from_str("- a\n  - b\nplain", None);
        Editor::new_with_buffer(buf, cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.viewport_bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(1000.0), px(800.0)),
            };
            // Headless text systems report a deterministic fake advance;
            // inject a known space width so indent geometry is exercised.
            ed.space_width_memo.set(Some((ed.font_size, px(8.0))));
            ed.invalidate_layout_cache();
            ed.ensure_layout_cache();

            let layout = ed.layout_snapshot();
            assert_eq!(layout.space_width, px(8.0));
            assert_eq!(layout.indent_px(crate::buffer::SourceLine::new(0)), px(0.0));
            assert_eq!(
                layout.indent_px(crate::buffer::SourceLine::new(1)),
                px(16.0),
                "2-space nested bullet"
            );
            assert_eq!(
                layout.indent_px(crate::buffer::SourceLine::new(2)),
                px(0.0),
                "plain paragraph"
            );

            // Source mode never offsets.
            ed.render_mode = RenderMode::Source;
            ed.ensure_layout_cache();
            let layout = ed.layout_snapshot();
            assert_eq!(layout.indent_px(crate::buffer::SourceLine::new(1)), px(0.0));
        });
        let _ = window;
    });
}

#[test]
fn test_nested_list_coordinate_roundtrip() {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use gpui::{Bounds, TestAppContext, point, px, size};

    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        cx.set_global(AppConfig::default());
    });

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        let buf = TextBuffer::from_str("- a\n  - b", None);
        Editor::new_with_buffer(buf, cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            ed.space_width_memo.set(Some((ed.font_size, px(8.0))));
            ed.invalidate_layout_cache();
            ed.ensure_layout_cache();

            // Nested item content starts at 22px gutter + 16px indent.
            let content_x =
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(1), 4), window);
            assert_eq!(content_x, px(38.0));

            // Hit-testing the text start must land back on the content column.
            // (`line_screen_bounds` already includes the gutter + indent.)
            let line_bounds = ed.line_screen_bounds(SourceLine::new(1), ed.viewport_bounds);
            let click = point(
                line_bounds.origin.x + px(1.0),
                line_bounds.origin.y + px(10.0),
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click, window),
                Position::new(crate::buffer::SourceLine::new(1), 4)
            );

            // Pixel-goal navigation round-trips through the same geometry
            // (goal x is container-relative: 22px gutter + 16px indent).
            let col = ed.get_col_for_pixel_coords(SourceLine::new(1), px(38.0), 0, window);
            assert_eq!(col, 4);

            // Top-level item is unaffected by the nested indent.
            assert_eq!(
                ed.get_pixel_x_for_col(Position::new(crate::buffer::SourceLine::new(0), 2), window),
                px(22.0)
            );
        });
    });
}

#[test]
fn test_nested_list_render_live_content() {
    use crate::buffer::Selection;
    use crate::editor::LineRenderContext;
    use crate::editor::RenderMode;
    use crate::editor::render::render_live_line_content;
    use crate::markdown::MarkdownScanner;
    use crate::theme::DEFAULT_THEME;
    use gpui::px;

    let lines = vec![
        "- top bullet".to_string(),
        "  - nested bullet".to_string(),
        "  - [ ] nested task".to_string(),
        "  1. nested ordered".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);

    for (idx, _line) in lines.iter().enumerate() {
        let lrc = LineRenderContext {
            is_active_line: false,
            is_math_block_editing: false,
            is_mermaid_block_editing: false,
            mermaid_preview: None,
            is_disclosure_line: false,
            is_selection_disclosure: false,
            ime_preedit_cols: None,
            is_focused: false,
            cursor_col: 0,
            disclosure_col: 0,
            selection: Selection::cursor(crate::buffer::Position::new(
                crate::buffer::SourceLine::new(0),
                0,
            )),
            is_dragging: false,
            theme: &DEFAULT_THEME,
            catalog: &crate::i18n::DEFAULT_CATALOG,
            mode: RenderMode::LivePreview,
            cursor_opacity: 1.0,
            hovered_link: None,
            content_width: px(800.0),
            doc_path: None,
            font_size: 15.0,
            line_height: 24.0,
            soft_wrap: true,
            indent_px: if idx == 0 { px(0.0) } else { px(16.0) },
            quote_content_indent_px: px(0.0),
            is_syntactic_separator: false,
            text_system: None,
            highlights: &[],
            buffer_revision: 0,
            painted_lines: None,
            shaped_rows: None,
        };

        let element =
            render_live_line_content(SourceLine::new(idx), &parsed[idx], &lines, &lrc, None);
        let _ = element;
    }
}

#[gpui::test]
fn test_search_highlights_clip_multiline_matches_to_each_line(cx: &mut gpui::TestAppContext) {
    use super::{HighlightKind, LineHighlight};
    use crate::search::{SearchOptions, SearchQuery};

    let content = "one target\ntwo\nthree\nfour target";
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(content, None), cx)
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            let options = SearchOptions {
                use_regex: true,
                ..Default::default()
            };
            let query = SearchQuery::new(r"target\ntwo\nth", options).unwrap();
            ed.set_find_query(Some(query), cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _| {
            let continues = |cols| LineHighlight {
                cols,
                continues: true,
                kind: HighlightKind::ActiveSearchMatch,
            };
            assert_eq!(
                ed.search_highlights(SourceLine::new(0)),
                vec![continues(4..10)]
            );
            assert_eq!(
                ed.search_highlights(SourceLine::new(1)),
                vec![continues(0..3)]
            );
            assert_eq!(
                ed.search_highlights(SourceLine::new(2)),
                vec![LineHighlight {
                    cols: 0..2,
                    continues: false,
                    kind: HighlightKind::ActiveSearchMatch,
                }]
            );
            assert!(ed.search_highlights(SourceLine::new(3)).is_empty());
        });
    });
}

#[gpui::test]
fn test_search_highlights_mark_only_the_current_match_active(cx: &mut gpui::TestAppContext) {
    use super::HighlightKind;
    use crate::search::{SearchOptions, SearchQuery};

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str("ab ab\nab", None), cx)
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_find_query(
                Some(SearchQuery::new("ab", SearchOptions::default()).unwrap()),
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            let kinds = |ed: &super::Editor, line: SourceLine| {
                ed.search_highlights(line)
                    .into_iter()
                    .map(|h| h.kind)
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                kinds(ed, SourceLine::new(0)),
                vec![HighlightKind::ActiveSearchMatch, HighlightKind::SearchMatch]
            );

            ed.find_next(cx);
            ed.find_next(cx);
            assert_eq!(
                kinds(ed, SourceLine::new(0)),
                vec![HighlightKind::SearchMatch; 2]
            );
            assert_eq!(
                kinds(ed, SourceLine::new(1)),
                vec![HighlightKind::ActiveSearchMatch]
            );
        });
    });
}

#[gpui::test]
fn test_find_matches_follow_edits(cx: &mut gpui::TestAppContext) {
    use crate::buffer::Position;
    use crate::search::{SearchOptions, SearchQuery};

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str("xx foo", None), cx)
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_find_query(
                Some(SearchQuery::new("foo", SearchOptions::default()).unwrap()),
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            assert_eq!(ed.search_highlights(SourceLine::new(0))[0].cols, 3..6);

            ed.buffer
                .set_cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
            ed.perform_edit(cx, |ed| ed.buffer.insert_text("ab"));
            assert_eq!(ed.search_highlights(SourceLine::new(0))[0].cols, 5..8);

            ed.undo(cx);
            assert_eq!(ed.search_highlights(SourceLine::new(0))[0].cols, 3..6);
        });
    });
}

#[gpui::test]
fn find_updates_literal_matches_from_the_edited_lines(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, Selection};
    use crate::search::{SearchOptions, SearchQuery};

    let content = (0..5_000)
        .map(|line| format!("row {line} needle"))
        .collect::<Vec<_>>()
        .join("\n");
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&content, None), cx)
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_find_query(
                Some(SearchQuery::new("needle", SearchOptions::default()).unwrap()),
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            let materializations = ed.buffer.full_line_materializations();
            let changed_line = 2_500;
            ed.buffer
                .set_cursor(Position::new(SourceLine::new(changed_line), 0));
            ed.perform_edit(cx, |ed| {
                ed.buffer.replace_line_range(
                    SourceLine::new(changed_line),
                    1,
                    vec![
                        format!("row {changed_line} changed"),
                        format!("row {changed_line} needle"),
                    ],
                    Selection::cursor(Position::new(SourceLine::new(changed_line), 0)),
                );
            });

            assert_eq!(ed.buffer.full_line_materializations(), materializations);
            assert_eq!(ed.find_state().match_count(), 5_000);
            assert_eq!(ed.search_highlights(SourceLine::new(changed_line)).len(), 0);
            assert_eq!(
                ed.search_highlights(SourceLine::new(changed_line + 1))
                    .len(),
                1
            );
            assert_eq!(
                ed.search_highlights(SourceLine::new(changed_line + 2))
                    .len(),
                1
            );
        });
    });
}

#[gpui::test]
fn regex_find_refresh_searches_the_snapshot_in_background(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, Selection};
    use crate::search::{SearchOptions, SearchQuery};

    let content = (0..100)
        .map(|line| format!("row {line} needle"))
        .collect::<Vec<_>>()
        .join("\n");
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&content, None), cx)
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_find_query(
                Some(
                    SearchQuery::new(
                        "needle",
                        SearchOptions {
                            use_regex: true,
                            ..Default::default()
                        },
                    )
                    .unwrap(),
                ),
                cx,
            );
        });
    });
    cx.run_until_parked();
    let materializations = editor.read_with(cx, |ed, _| ed.buffer.full_line_materializations());
    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer.set_cursor(Position::new(SourceLine::new(50), 0));
            ed.perform_edit(cx, |ed| {
                ed.buffer.replace_line_range(
                    SourceLine::new(50),
                    1,
                    vec!["row 50 changed".to_string()],
                    Selection::cursor(Position::new(SourceLine::new(50), 0)),
                );
            });

            assert!(ed.find_state().is_stale(ed.buffer.revision()));
        });
    });
    cx.run_until_parked();
    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.buffer.full_line_materializations(), materializations);
        assert_eq!(ed.find_state().match_count(), 99);
    });
}

#[test]
fn layout_y_hit_testing_returns_source_lines_across_variable_heights() {
    use crate::editor::layout::DocumentLayoutCache;
    use gpui::px;

    let cache = DocumentLayoutCache {
        metrics: crate::editor::line_metrics::LineMetrics::from_heights(vec![
            px(6.0),
            px(40.0),
            px(5.0),
        ]),
        ..Default::default()
    };

    assert_eq!(cache.source_line_at_y(px(0.0)), Some(SourceLine::new(0)));
    assert_eq!(cache.source_line_at_y(px(29.9)), Some(SourceLine::new(0)));
    assert_eq!(cache.source_line_at_y(px(30.0)), Some(SourceLine::new(1)));
    assert_eq!(cache.source_line_at_y(px(69.9)), Some(SourceLine::new(1)));
    assert_eq!(cache.source_line_at_y(px(70.0)), Some(SourceLine::new(2)));
    assert_eq!(cache.source_line_at_y(px(75.0)), Some(SourceLine::new(2)));
    assert_eq!(
        cache.source_line_y_range(SourceLine::new(1)),
        Some((px(30.0), px(70.0)))
    );
    assert_eq!(cache.source_line_y_range(SourceLine::new(3)), None);

    let empty = DocumentLayoutCache::default();
    assert_eq!(empty.source_line_at_y(px(0.0)), None);
}

#[gpui::test]
fn mermaid_svg_generation_is_deferred_to_background_worker(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let diagram = "flowchart LR\nMermaidUiAsyncA --> MermaidUiAsyncB";
    let text = format!("```mermaid\n{diagram}\n```\nparagraph");
    let editor = cx.new(|cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });

    // Initial synchronous UI layout must not block to compile an uncached Mermaid SVG.
    editor.update(cx, |ed, _| {
        ed.ensure_layout_cache();
        let row0 = ed.layout_snapshot().parsed_lines.row(0).unwrap();
        assert!(
            matches!(row0.kind, crate::markdown::BlockKind::CodeBlock { .. }),
            "unexpected row0 before worker: kind={:?}, spans={:?}",
            row0.kind,
            row0.spans
                .iter()
                .map(|s| (&s.text, s.mermaid.is_some()))
                .collect::<Vec<_>>()
        );
        assert!(row0.spans.iter().all(|span| span.mermaid.is_none()));
        assert!(
            crate::mermaid::get_cached_mermaid_lines_for_theme(
                &[
                    "flowchart LR".to_string(),
                    "MermaidUiAsyncA --> MermaidUiAsyncB".to_string(),
                ],
                ed.is_dark_theme,
            )
            .is_none()
        );
    });

    // Once background DocumentSession runs, Mermaid SVG is published without another edit.
    cx.run_until_parked();
    editor.read_with(cx, |ed, _| {
        let row0 = ed.layout_snapshot().parsed_lines.row(0).unwrap();
        assert!(matches!(
            row0.kind,
            crate::markdown::BlockKind::MermaidBlock {
                is_fence_start: true
            }
        ));
        assert!(row0.spans.iter().any(|span| span.mermaid.is_some()));
    });
}

#[gpui::test]
fn edited_mermaid_block_upgrades_from_ui_deferred_to_full(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let editor = cx.new(|cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str("paragraph\n", None), cx)
    });
    cx.run_until_parked();

    editor.update(cx, |ed, cx| {
        ed.perform_edit(cx, |ed| {
            ed.buffer_mut()
                .insert_text("```mermaid\nflowchart LR\nEditUpgradeA --> EditUpgradeB\n```\n");
        });
        let row0 = ed.layout_snapshot().parsed_lines.row(0).unwrap();
        assert!(matches!(
            row0.kind,
            crate::markdown::BlockKind::CodeBlock { .. }
        ));
        assert!(
            ed.layout_snapshot()
                .parsed_lines
                .snapshot_windows()
                .iter()
                .any(|w| w.quality == crate::editor::window_cache::WindowQuality::UiDeferred)
        );
    });

    cx.run_until_parked();
    editor.read_with(cx, |ed, _| {
        let row0 = ed.layout_snapshot().parsed_lines.row(0).unwrap();
        assert!(matches!(
            row0.kind,
            crate::markdown::BlockKind::MermaidBlock {
                is_fence_start: true
            }
        ));
        assert!(row0.spans.iter().any(|span| span.mermaid.is_some()));
        assert!(
            ed.layout_snapshot()
                .parsed_lines
                .snapshot_windows()
                .iter()
                .all(|w| w.quality == crate::editor::window_cache::WindowQuality::Full)
        );
    });
}

#[gpui::test]
fn invalid_mermaid_block_negative_caches_and_stops_repreparing(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext;
    let bad_lines = vec!["not_a_valid_diagram_commit3_test_$$$".to_string()];
    let text = format!("```mermaid\n{}\n```\n\ntrailing\n", bad_lines[0]);
    let editor = cx.new(|cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });

    editor.update(cx, |ed, _| {
        ed.ensure_layout_cache();
        assert!(
            ed.layout_snapshot()
                .parsed_lines
                .snapshot_windows()
                .iter()
                .any(|w| w.quality == crate::editor::window_cache::WindowQuality::UiDeferred)
        );
    });

    cx.run_until_parked();
    editor.update(cx, |ed, cx| {
        assert!(crate::mermaid::is_mermaid_cached_for_theme(
            &bad_lines,
            ed.is_dark_theme
        ));
        assert!(
            ed.layout_snapshot()
                .parsed_lines
                .snapshot_windows()
                .iter()
                .all(|w| w.quality == crate::editor::window_cache::WindowQuality::Full)
        );

        // Editing an unrelated trailing line stays at Full without re-entering UiDeferred.
        ed.perform_edit(cx, |ed| {
            ed.buffer_mut()
                .set_cursor(crate::buffer::Position::new(SourceLine::new(4), 0));
            ed.buffer_mut().insert_text("more ");
        });
        ed.ensure_layout_cache();
        assert!(
            ed.layout_snapshot()
                .parsed_lines
                .snapshot_windows()
                .iter()
                .all(|w| w.quality == crate::editor::window_cache::WindowQuality::Full)
        );
    });
}

#[gpui::test]
fn switching_theme_polarity_rerenders_mermaid_for_new_theme(cx: &mut gpui::TestAppContext) {
    let diagram = "flowchart LR\nThemeSwitchA --> ThemeSwitchB";
    let text = format!("```mermaid\n{diagram}\n```\nparagraph");
    cx.update(|cx| {
        let dark_config = crate::config::AppConfig::default().with_theme("Catppuccin Mocha");
        cx.set_global(crate::theme::ThemeManager::from_config(&dark_config));
        cx.set_global(dark_config);
    });
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });
    cx.run_until_parked();

    let dark_asset = editor.read_with(cx, |ed, _| {
        assert!(ed.is_dark_theme);
        ed.layout_snapshot()
            .parsed_lines
            .row(0)
            .unwrap()
            .spans
            .iter()
            .find_map(|span| span.mermaid.as_ref())
            .expect("dark mermaid SVG should be rendered")
            .rendered
            .asset_path
            .clone()
    });

    cx.update(|window, cx| {
        let light_config = crate::config::AppConfig::default().with_theme("GitHub Light");
        cx.set_global(crate::theme::ThemeManager::from_config(&light_config));
        cx.set_global(light_config);
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert!(!ed.is_dark_theme);
        let light_asset = ed
            .layout_snapshot()
            .parsed_lines
            .row(0)
            .unwrap()
            .spans
            .iter()
            .find_map(|span| span.mermaid.as_ref())
            .expect("light mermaid SVG should be rendered")
            .rendered
            .asset_path
            .clone();
        assert_ne!(light_asset, dark_asset);
    });
}

#[gpui::test]
fn update_file_path_refreshes_baseline_asynchronously(cx: &mut gpui::TestAppContext) {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let file_a = temp_dir.path().join("a.md");
    let file_b = temp_dir.path().join("b.md");
    std::fs::write(&file_a, "content a").unwrap();
    std::fs::write(&file_b, "content b").unwrap();

    let (editor, cx) = cx.add_window_view(|_window, cx| super::Editor::new_with_path(file_a, cx));
    cx.run_until_parked();

    editor.update(cx, |ed, cx| {
        ed.update_file_path(file_b.clone(), cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.file_path(), Some(file_b.as_path()));
        assert_eq!(
            ed.external_disk_hash,
            Some(crate::fs::read_file_hash(&file_b).unwrap())
        );
    });
}

#[test]
fn math_block_content_spec_uses_raw_source_monospace_and_half_pane() {
    use crate::editor::RenderMode;
    use crate::editor::geometry::{
        MATH_EDITOR_PADDING_X, MATH_EDITOR_PADDING_Y, TextShapingMode, resolve_line_text_spec,
    };
    use crate::markdown::MarkdownScanner;
    use crate::theme::DEFAULT_THEME;

    let lines = vec![
        "$$".to_string(),
        r"\frac{1}{i+l}".to_string(),
        "$$".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let spec = resolve_line_text_spec(
        &parsed[1],
        RenderMode::LivePreview,
        px(800.0),
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &DEFAULT_THEME,
    );

    assert_eq!(spec.shaping_mode, TextShapingMode::RawSource);
    assert!(spec.shaping_mode.is_source());
    assert!(spec.shaping_mode.is_monospace());
    assert_eq!(spec.left_offset, MATH_EDITOR_PADDING_X);
    assert_eq!(spec.top_offset, MATH_EDITOR_PADDING_Y);
    assert_eq!(spec.padding_vertical, MATH_EDITOR_PADDING_Y * 2.0);
    assert_eq!(spec.available_width, px(800.0 / 2.0) - px(24.0));
}

#[test]
fn wide_math_preview_layout_height_matches_scaled_svg() {
    use crate::editor::geometry::{MATH_EDITOR_PADDING_Y, math_preview_display_size};
    use crate::editor::layout::{LineLayoutContext, get_line_layout_height};
    use crate::editor::shaping::math_render_size;
    use crate::markdown::MarkdownScanner;

    let wide_tex = r"\frac{a_1+b_1+c_1+d_1+e_1+f_1+g_1+h_1+i_1+j_1+k_1+l_1+m_1+n_1+o_1+p_1}{q_1+r_1+s_1+t_1+u_1+v_1+w_1+x_1+y_1+z_1}";
    let math = crate::math::prepare_latex(wide_tex, true).expect("valid latex");
    let content_width = px(480.0);
    let unscaled = math_render_size(&math, px(15.0));
    let scaled = math_preview_display_size(&math, px(15.0), content_width);
    assert!(
        unscaled.width > content_width / 2.0 - px(24.0),
        "test formula must exceed half-pane width to exercise scaling"
    );
    assert!(scaled.height < unscaled.height);

    let lines = vec!["$$".to_string(), "x".to_string(), "$$".to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    let tail_min_h = scaled.height + MATH_EDITOR_PADDING_Y * 2.0;
    let mut lcx = LineLayoutContext::live_preview(content_width).with_math_block_editing(true);
    lcx.math_block_tail_min_height = tail_min_h;

    let measured_h = get_line_layout_height(&lines, 1, &parsed[1], lcx);
    let single_source_h = px(24.0) + MATH_EDITOR_PADDING_Y * 2.0;
    let expected_h = single_source_h.max(tail_min_h);
    assert_eq!(measured_h, expected_h);
    assert!(measured_h < unscaled.height + MATH_EDITOR_PADDING_Y * 2.0);
}

#[test]
fn block_box_spec_and_layout_scale_consistently_at_non_default_font_size() {
    use crate::editor::RenderMode;
    use crate::editor::geometry::{resolve_line_text_spec, table_row_margin};
    use crate::editor::layout::{LineLayoutContext, get_line_layout_height};
    use crate::editor::shaping::{
        calculate_table_row_height_with_metrics, table_cell_font_metrics_for,
    };
    use crate::markdown::MarkdownScanner;
    use crate::theme::DEFAULT_THEME;

    let lines = vec![
        "# Heading".to_string(),
        "```rust".to_string(),
        "let x = 1;".to_string(),
        "```".to_string(),
        "---".to_string(),
        "- Bullet item".to_string(),
        "Paragraph text".to_string(),
        "| H | V |".to_string(),
        "| --- | --- |".to_string(),
        "| a | b |".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let font_size = 18.0;
    let line_height = 1.8;
    let width = px(800.0);
    let lcx = LineLayoutContext::live_preview(width).with_metrics(font_size, line_height, true);

    for (idx, row) in parsed.iter().enumerate() {
        let spec = resolve_line_text_spec(
            row,
            RenderMode::LivePreview,
            width,
            px(0.0),
            px(0.0),
            font_size,
            line_height,
            &DEFAULT_THEME,
        );
        let h = get_line_layout_height(&lines, idx, row, lcx.clone());
        match idx {
            0 | 1 | 2 | 5 | 6 => {
                assert_eq!(h, spec.padding_vertical + spec.line_height, "row {idx}");
            }
            3 => {
                assert_eq!(
                    h,
                    spec.fixed_height.unwrap() + spec.margin_bottom,
                    "closing fence"
                );
            }
            4 => {
                assert_eq!(h, spec.fixed_height.unwrap(), "thematic break");
            }
            7 => {
                let row_h = calculate_table_row_height_with_metrics(
                    match &row.kind {
                        crate::markdown::BlockKind::Table { cells, .. } => cells,
                        _ => unreachable!(),
                    },
                    true,
                    false,
                    0,
                    width,
                    None,
                    false,
                    None,
                    font_size,
                    line_height,
                );
                assert_eq!(h, table_row_margin(font_size) + row_h);
                let (cell_fs, cell_lh) = table_cell_font_metrics_for(true, font_size, line_height);
                assert!(cell_fs > px(14.0));
                assert!(cell_lh > px(22.0));
            }
            9 => {
                let row_h = calculate_table_row_height_with_metrics(
                    match &row.kind {
                        crate::markdown::BlockKind::Table { cells, .. } => cells,
                        _ => unreachable!(),
                    },
                    false,
                    false,
                    0,
                    width,
                    None,
                    false,
                    None,
                    font_size,
                    line_height,
                );
                assert_eq!(h, row_h + table_row_margin(font_size));
            }
            _ => {}
        }
    }
}

#[test]
fn wrapped_paragraph_with_inline_math_does_not_multiply_math_height_per_line() {
    use crate::editor::RenderMode;
    use crate::editor::geometry::resolve_line_text_spec;
    use crate::editor::layout::{LineLayoutContext, get_line_layout_height};
    use crate::editor::shaping::{
        LineShapingContext, calculate_visual_lines_for_spans, math_render_size,
    };
    use crate::markdown::MarkdownScanner;
    use crate::theme::DEFAULT_THEME;
    use gpui::font;

    let text = r"This paragraph wraps across multiple lines with $\frac{\sum_{i=1}^n x_i^2}{\prod_{j=1}^m y_j}$ trailing words for wrapping check.";
    let lines = vec![text.to_string()];
    let parsed = MarkdownScanner::scan_source(&lines);
    let width = px(220.0);
    let spec = resolve_line_text_spec(
        &parsed[0],
        RenderMode::LivePreview,
        width,
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &DEFAULT_THEME,
    );
    let scx = LineShapingContext::new(&DEFAULT_THEME, None, false, false, 0);
    let visual_lines = calculate_visual_lines_for_spans(
        &parsed[0].spans,
        scx,
        None,
        font(crate::platform::platform_ui_font()),
        spec.font_size,
        spec.available_width,
        true,
        None,
        false,
    );
    assert!(visual_lines >= 2);

    let max_math_h = parsed[0]
        .spans
        .iter()
        .filter_map(|s| s.math.as_ref())
        .map(|m| math_render_size(&m.rendered, spec.font_size).height)
        .fold(px(0.0), gpui::Pixels::max);
    assert!(max_math_h > spec.line_height);

    let h = get_line_layout_height(
        &lines,
        0,
        &parsed[0],
        LineLayoutContext::live_preview(width),
    );
    assert_eq!(
        h,
        spec.padding_vertical + spec.text_block_content_height(visual_lines, max_math_h)
    );
    assert!(h < spec.padding_vertical + max_math_h * (visual_lines as f32));
}

#[gpui::test]
fn selecting_image_line_dirties_and_expands_image_row_height(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, Selection, TextBuffer};
    use crate::editor::geometry::IMAGE_SOURCE_GAP;
    use gpui::AppContext;

    let text = "before\n![alt](https://example.invalid/commit4-selected-img.png)\nafter\n";
    let editor = cx.new(|cx| {
        let mut ed = super::Editor::new_with_buffer(TextBuffer::from_str(text, None), cx);
        ed.viewport_bounds = gpui::Bounds::new(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(800.0), px(600.0)),
        );
        ed
    });
    editor.update(cx, |ed, _| {
        ed.ensure_layout_cache();
        let initial_rebuilds = ed.layout_stats.get().full_rebuilds;
        let collapsed_h = ed.layout_snapshot().metrics.height(1).unwrap();

        ed.buffer_mut().set_selection(Selection {
            anchor: Position::new(SourceLine::new(0), 0),
            head: Position::new(SourceLine::new(1), 5),
        });
        ed.ensure_layout_cache();
        assert_eq!(ed.layout_stats.get().full_rebuilds, initial_rebuilds);
        let expanded_h = ed.layout_snapshot().metrics.height(1).unwrap();
        let expected_line_h = px((ed.font_size * ed.line_height).round());
        assert_eq!(expanded_h, collapsed_h + expected_line_h + IMAGE_SOURCE_GAP);

        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 0));
        ed.ensure_layout_cache();
        assert_eq!(ed.layout_snapshot().metrics.height(1).unwrap(), collapsed_h);
    });
}

#[gpui::test]
fn test_expanded_math_block_hit_testing_and_ime_roundtrip(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Bounds, EntityInputHandler, point, px, size};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let formula = r"\frac{1}{i+l} + \int_{0}^{1} \sum_{k=1}^{n} \frac{1}{i_k + l_k + 1} \, dx + \frac{a_1+b_1}{c_1+d_1} + \sqrt{i^2 + l^2}";
    let doc = format!("Before\n$$\n{formula}\n$$\n{}", "After\n".repeat(60));
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(70.0)),
                size: size(px(1000.0), px(800.0)),
            };
            let target_line = SourceLine::new(2);
            ed.buffer_mut().set_cursor(Position::new(target_line, 0));
            ed.ensure_layout_cache();

            let (_, visual_lines) = ed.get_visual_line_info(Position::new(target_line, 0), window);
            assert!(
                visual_lines >= 2,
                "expected long formula to wrap onto >= 2 lines in half-pane width, got {visual_lines}"
            );

            let line_start_utf16 = ed
                .buffer()
                .pos_to_utf16_offset(crate::buffer::SourcePosition::new(target_line, 0));
            let formula_len = formula.chars().count();

            // Probe columns across both the first visual line and wrapped visual lines.
            for col in [0usize, 5, 13, 30, 55, 80, formula_len] {
                let col = col.min(formula_len);
                let char_bounds = if col < formula_len {
                    ed.bounds_for_range(
                        (line_start_utf16 + col)..(line_start_utf16 + col + 1),
                        ed.viewport_bounds,
                        window,
                        cx,
                    )
                    .expect("bounds for math column")
                } else {
                    ed.buffer_mut().set_cursor(Position::new(target_line, col));
                    ed.bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                        .expect("bounds for math line end")
                };
                let click = point(
                    char_bounds.origin.x + px(0.5),
                    char_bounds.origin.y + char_bounds.size.height * 0.5,
                );
                let hit = ed.find_pos_for_mouse_point(click, window);
                assert_eq!(
                    hit,
                    Position::new(target_line, col),
                    "click round-trip failed at col={col}"
                );
                let hit_mut = ed.find_pos_for_mouse_point_mut(click, window);
                assert_eq!(
                    hit_mut,
                    Position::new(target_line, col),
                    "mut click round-trip failed at col={col}"
                );
            }

            // Monospace check: 'i' and 'l' must advance identically to '+' or '1'.
            let b_i = ed
                .bounds_for_range(
                    (line_start_utf16 + 9)..(line_start_utf16 + 10),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            let b_plus = ed
                .bounds_for_range(
                    (line_start_utf16 + 10)..(line_start_utf16 + 11),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            assert!((f32::from(b_i.size.width) - f32::from(b_plus.size.width)).abs() < 0.5);

            // Visual line 1 (2nd wrapped line) navigation matches pixel click.
            let mid_wrapped_col = ed.get_col_for_pixel_coords(target_line, px(120.0), 1, window);
            assert!(mid_wrapped_col > 20);
            let wrapped_bounds = ed
                .bounds_for_range(
                    (line_start_utf16 + mid_wrapped_col)..(line_start_utf16 + mid_wrapped_col + 1),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            assert_eq!(
                ed.find_pos_for_mouse_point(
                    point(
                        wrapped_bounds.origin.x + px(0.5),
                        wrapped_bounds.origin.y + wrapped_bounds.size.height * 0.5,
                    ),
                    window,
                ),
                Position::new(target_line, mid_wrapped_col)
            );
            assert_eq!(
                ed.find_pos_for_mouse_point_mut(
                    point(
                        wrapped_bounds.origin.x + px(0.5),
                        wrapped_bounds.origin.y + wrapped_bounds.size.height * 0.5,
                    ),
                    window,
                ),
                Position::new(target_line, mid_wrapped_col)
            );
        });
    });
}

#[test]
fn test_painted_line_geometry_cache_ignores_zero_height_and_checks_disclosure() {
    use crate::editor::RenderMode;
    use crate::editor::geometry::{PaintedFrameKey, PaintedLineGeometry, PaintedLineGeometryCache};
    use gpui::{Bounds, point, px, size};

    let key = PaintedFrameKey {
        buffer_revision: 1,
        render_mode: RenderMode::LivePreview,
        viewport_bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0))),
        scroll_anchor_line: None,
        scroll_top: px(0.0),
        fold_version: 0,
        font_size: 15.0,
        line_height: 1.6,
        soft_wrap: true,
        active_math_block: None,
        active_mermaid_block: None,
        marked_range: None,
    };

    let mut cache = PaintedLineGeometryCache::default();
    cache.begin_frame(key);

    // Zero-height canvases (e.g. collapsed image source lines) must not be cached.
    cache.record(
        SourceLine::new(0),
        PaintedLineGeometry {
            text_bounds: Bounds::new(point(px(10.0), px(10.0)), size(px(200.0), px(0.0))),
            line_height: px(24.0),
            wrapped_line: None,
            row_metrics: crate::editor::shaping::WrappedRowMetrics::empty(px(24.0)),
            is_source: false,
            is_active_caret: false,
            disclosure_col: 0,
            is_selection_disclosure: false,
        },
    );
    assert_eq!(cache.len(), 0);

    // Non-source line enforces disclosure match.
    cache.record(
        SourceLine::new(1),
        PaintedLineGeometry {
            text_bounds: Bounds::new(point(px(10.0), px(34.0)), size(px(200.0), px(24.0))),
            line_height: px(24.0),
            wrapped_line: None,
            row_metrics: crate::editor::shaping::WrappedRowMetrics::empty(px(24.0)),
            is_source: false,
            is_active_caret: true,
            disclosure_col: 5,
            is_selection_disclosure: false,
        },
    );
    assert!(cache.get(SourceLine::new(1), key, true, 5, false).is_some());
    assert!(cache.get(SourceLine::new(1), key, true, 6, false).is_none());
    assert!(
        cache
            .get(SourceLine::new(1), key, false, 5, false)
            .is_none()
    );

    // Raw source lines (e.g. MathBlockContent) do not depend on disclosure_col.
    cache.record(
        SourceLine::new(2),
        PaintedLineGeometry {
            text_bounds: Bounds::new(point(px(10.0), px(60.0)), size(px(200.0), px(24.0))),
            line_height: px(24.0),
            wrapped_line: None,
            row_metrics: crate::editor::shaping::WrappedRowMetrics::empty(px(24.0)),
            is_source: true,
            is_active_caret: true,
            disclosure_col: 2,
            is_selection_disclosure: false,
        },
    );
    assert!(cache.get(SourceLine::new(2), key, true, 9, false).is_some());

    // Frame key change invalidates cached entries.
    let mut scrolled_key = key;
    scrolled_key.scroll_top = px(12.0);
    assert!(
        cache
            .get(SourceLine::new(2), scrolled_key, true, 9, false)
            .is_none()
    );
}

#[gpui::test]
fn test_painted_line_geometry_cache_math_hits_and_invalidation(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{EntityInputHandler, point, px};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let formula = r"\frac{1}{i+l} + \int_{0}^{1} \sum_{k=1}^{n} \frac{1}{i_k + l_k + 1} \, dx + \frac{a_1+b_1}{c_1+d_1} + \sqrt{i^2 + l^2}";
    let doc = format!("Before\n$$\n{formula}\n$$\n{}", "After\n".repeat(60));
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(2), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            let target_line = SourceLine::new(2);
            let painted = ed
                .painted_line_geometry(target_line, true)
                .expect("prepainted math line geometry should be cached");
            let wrapped = painted
                .wrapped_line
                .as_ref()
                .expect("non-empty math line has wrapped_line");
            assert!(painted.is_source);
            assert!(painted.text_bounds.size.height > px(0.0));
            assert!(
                !wrapped.wrap_boundaries.is_empty(),
                "expected wrapped math formula after prepaint"
            );

            let line_start_utf16 = ed
                .buffer()
                .pos_to_utf16_offset(crate::buffer::SourcePosition::new(target_line, 0));
            let formula_len = formula.chars().count();

            // 1. Clicking painted glyph positions across visual lines 1 and 2 hits exact columns,
            //    and IME bounds_for_range matches the painted coordinates.
            for col in [0usize, 8, 20, 45, 75, formula_len] {
                let col = col.min(formula_len);
                let byte_ix: usize = formula.chars().take(col).map(char::len_utf8).sum();
                let glyph_pos = wrapped
                    .position_for_index(byte_ix, painted.line_height)
                    .expect("position for visible index");
                let click = point(
                    painted.text_bounds.origin.x + glyph_pos.x + px(0.5),
                    painted.text_bounds.origin.y + glyph_pos.y + painted.line_height * 0.5,
                );
                assert_eq!(
                    ed.find_pos_for_mouse_point(click, window),
                    Position::new(target_line, col),
                    "cached click failed at col={col}"
                );

                let ime_bounds = if col < formula_len {
                    ed.bounds_for_range(
                        (line_start_utf16 + col)..(line_start_utf16 + col + 1),
                        ed.viewport_bounds,
                        window,
                        cx,
                    )
                    .unwrap()
                } else {
                    ed.buffer_mut().set_cursor(Position::new(target_line, col));
                    ed.bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                        .unwrap()
                };
                assert_eq!(
                    ime_bounds.origin.x,
                    painted.text_bounds.origin.x + glyph_pos.x
                );
                assert_eq!(
                    ime_bounds.origin.y,
                    painted.text_bounds.origin.y + glyph_pos.y
                );
            }

            // 2. Clicking in the right preview pane reuses standard editor hit-testing
            //    and lands on the end of the clicked visual/source line.
            let right_pane_x = ed.viewport_bounds.right() - px(40.0);
            let last_visual_y = painted.text_bounds.origin.y
                + painted.line_height * (wrapped.wrap_boundaries.len() as f32 + 0.5);
            assert_eq!(
                ed.find_pos_for_mouse_point(point(right_pane_x, last_visual_y), window),
                Position::new(target_line, formula_len)
            );

            // 3. Scrolling or editing invalidates the frame key and falls back cleanly.
            ed.set_scroll_document_y(20.0);
            assert!(ed.scroll.current_scroll_top > px(0.0));
            assert!(ed.painted_line_geometry(target_line, true).is_none());
            let fallback_bounds = ed
                .bounds_for_range(
                    (line_start_utf16 + 4)..(line_start_utf16 + 5),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            assert_eq!(
                ed.find_pos_for_mouse_point(fallback_bounds.center(), window),
                Position::new(target_line, 4)
            );

            ed.buffer_mut().set_cursor(Position::new(target_line, 0));
            ed.buffer_mut().insert_text("y = ");
            assert!(ed.painted_line_geometry(target_line, true).is_none());
            let edited_bounds = ed
                .bounds_for_range(
                    (line_start_utf16 + 2)..(line_start_utf16 + 3),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            assert_eq!(
                ed.find_pos_for_mouse_point(edited_bounds.center(), window),
                Position::new(target_line, 2)
            );
        });
    });
}

#[gpui::test]
fn test_multiline_math_block_split_pane_layout_and_hit_testing(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::geometry::{MATH_EDITOR_PADDING_Y, math_preview_display_size};
    use crate::theme::ThemeManager;
    use gpui::{point, px};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    // Multi-line formula whose rendered SVG is taller than 3 compact source lines.
    let line1 = r"\begin{pmatrix} a \\ b \\";
    let line2 = r"c \\ d \\";
    let line3 = r"\frac{e}{f} \\ \frac{g}{h} \end{pmatrix}";
    let doc = format!("Before\n$$\n{line1}\n{line2}\n{line3}\n$$\nAfter");
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(2), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            let layout = ed.layout_snapshot();
            let eager = ed.eager_metrics_for_test();
            for row in 0..eager.len() {
                assert_eq!(layout.metrics.height(row), eager.height(row), "row {row}");
                assert_eq!(layout.metrics.top(row), eager.top(row), "row {row}");
            }

            // Delimiters collapse to 0; lines 2 and 3 keep compact single-line height;
            // line 4 (end - 1) absorbs any excess preview height.
            assert_eq!(layout.metrics.height(1).unwrap(), px(0.0));
            assert_eq!(layout.metrics.height(5).unwrap(), px(0.0));
            let compact_h = px(24.0) + MATH_EDITOR_PADDING_Y * 2.0;
            let h2 = layout.metrics.height(2).unwrap();
            let h3 = layout.metrics.height(3).unwrap();
            let h4 = layout.metrics.height(4).unwrap();
            assert_eq!(h2, compact_h, "first math line must stay compact");
            assert_eq!(h3, compact_h, "middle math line must stay compact");

            let math = layout
                .parsed_lines
                .row(1)
                .unwrap()
                .spans
                .iter()
                .find_map(|s| s.math.as_ref().map(|m| m.rendered.clone()))
                .expect("math svg on delimiter row");
            let scaled_preview_h =
                math_preview_display_size(&math, px(ed.font_size), layout.content_width).height
                    + MATH_EDITOR_PADDING_Y * 2.0;
            assert!(
                scaled_preview_h > compact_h * 3.0,
                "fixture preview ({scaled_preview_h:?}) should exceed 3 compact rows ({:?})",
                compact_h * 3.0
            );
            assert!(
                h4 > compact_h,
                "tail math line should absorb excess preview height"
            );
            assert!(
                (f32::from(h2 + h3 + h4) - f32::from(scaled_preview_h)).abs() < 0.01,
                "total block height ({:?}) should equal scaled_preview_h ({scaled_preview_h:?})",
                h2 + h3 + h4
            );

            // Clicking each source row hits that exact row and column.
            for (line_idx, text) in [(2, line1), (3, line2), (4, line3)] {
                let source_line = SourceLine::new(line_idx);
                let painted = ed
                    .painted_line_geometry(source_line, line_idx == 2)
                    .expect("painted math content line");
                let wrapped = painted.wrapped_line.as_ref().unwrap();
                let target_col = 3.min(text.chars().count());
                let byte_ix: usize = text.chars().take(target_col).map(char::len_utf8).sum();
                let glyph_pos = wrapped
                    .position_for_index(byte_ix, painted.line_height)
                    .unwrap();
                let click = point(
                    painted.text_bounds.origin.x + glyph_pos.x + px(0.5),
                    painted.text_bounds.origin.y + glyph_pos.y + painted.line_height * 0.5,
                );
                assert_eq!(
                    ed.find_pos_for_mouse_point(click, window),
                    Position::new(source_line, target_col),
                    "source line {line_idx} click mismatch"
                );
            }

            // Clicking the right preview pane (alongside lines 2/3 and in the bottom
            // overflow area of line 4) reuses standard editor hit-testing -> end of row.
            let right_pane_x = ed.viewport_bounds.right() - px(40.0);
            for (line_idx, text) in [(2, line1), (3, line2)] {
                let source_line = SourceLine::new(line_idx);
                let (top, bottom) = layout.source_line_y_range(source_line).unwrap();
                let screen_y = ed.viewport_bounds.origin.y + (top + bottom) * 0.5
                    - ed.scroll.current_scroll_top;
                assert_eq!(
                    ed.find_pos_for_mouse_point(point(right_pane_x, screen_y), window),
                    Position::new(source_line, text.chars().count()),
                    "right-pane click alongside line {line_idx}"
                );
            }
            let (top4, bottom4) = layout.source_line_y_range(SourceLine::new(4)).unwrap();
            let overflow_y =
                ed.viewport_bounds.origin.y + bottom4 - px(4.0) - ed.scroll.current_scroll_top;
            assert!(overflow_y > ed.viewport_bounds.origin.y + top4 + compact_h);
            assert_eq!(
                ed.find_pos_for_mouse_point(point(right_pane_x, overflow_y), window),
                Position::new(SourceLine::new(4), line3.chars().count()),
                "right-pane click in bottom overflow area of tail line"
            );
        });
    });
}

#[gpui::test]
fn test_single_click_in_expanded_math_block_preserves_column_via_mouse_down(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point, px};

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let line1 = r"\frac{a}{b} + c_1 + d_2";
    let line2 = r"\sum_{i=1}^{n} x_i";
    let doc = format!("Before\n$$\n{line1}\n{line2}\n$$\nAfter");
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(2), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    let click_targets = cx.update(|_window, cx| {
        editor.read_with(cx, |ed, _| {
            let mut targets = Vec::new();
            for (line_idx, col) in [
                (2usize, 10usize),
                (2usize, line1.chars().count()),
                (3usize, 8usize),
            ] {
                let source_line = SourceLine::new(line_idx);
                let painted = ed
                    .painted_line_geometry(source_line, line_idx == 2)
                    .expect("painted math content line");
                let wrapped = painted.wrapped_line.as_ref().unwrap();
                let line_text = ed.buffer().line(source_line).unwrap();
                let byte_ix: usize = line_text.chars().take(col).map(char::len_utf8).sum();
                let glyph_pos = wrapped
                    .position_for_index(byte_ix, painted.line_height)
                    .unwrap();
                targets.push((
                    source_line,
                    col,
                    point(
                        painted.text_bounds.origin.x + glyph_pos.x + px(0.5),
                        painted.text_bounds.origin.y + glyph_pos.y + painted.line_height * 0.5,
                    ),
                ));
            }
            let painted2 = ed
                .painted_line_geometry(SourceLine::new(2), true)
                .expect("painted first math line");
            targets.push((
                SourceLine::new(2),
                line1.chars().count(),
                point(
                    ed.viewport_bounds.right() - px(40.0),
                    painted2.text_bounds.origin.y + painted2.line_height * 0.5,
                ),
            ));
            targets
        })
    });

    for (expected_line, expected_col, click) in click_targets {
        assert!(expected_col > 0);
        cx.simulate_event(MouseDownEvent {
            position: click,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: click,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        cx.run_until_parked();

        cx.update(|_window, cx| {
            assert_eq!(
                editor.read(cx).buffer().cursor_pos(),
                Position::new(expected_line, expected_col),
                "real left-click at ({expected_line:?}, {expected_col}) jumped unexpectedly"
            );
        });
    }
}

#[gpui::test]
fn steady_and_blink_redraws_perform_zero_reshapes(cx: &mut gpui::TestAppContext) {
    use super::shaping::preparation_metrics;
    use crate::buffer::{Position, Selection, TextBuffer};
    use gpui::size;

    let doc = concat!(
        "# Heading\n\n",
        "Plain paragraph with **bold**, *italic*, `code`, and trailing words.\n\n",
        "| col1 | col2 |\n",
        "| --- | --- |\n",
        "| one | two |\n",
    );
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx)
    });
    cx.simulate_resize(size(px(800.0), px(500.0)));

    cx.update(|window, cx| {
        let focus_handle = editor.update(cx, |ed, _| {
            ed.render_mode = super::RenderMode::LivePreview;
            ed.has_explicit_render_mode = true;
            ed.buffer_mut().set_selection(Selection {
                anchor: Position::new(SourceLine::new(2), 0),
                head: Position::new(SourceLine::new(2), 6),
            });
            ed.cursor_opacity = 1.0;
            ed.focus_handle.clone()
        });
        window.focus(&focus_handle, cx);
        window.refresh();
        window.draw(cx).clear(cx);
    });

    cx.read(|cx| {
        assert!(editor.read(cx).shaped_rows.borrow().len() > 0);
    });

    // 1. Steady redraw must hit ShapedRowCache without building new text runs.
    cx.update(|window, cx| {
        preparation_metrics::reset();
        window.refresh();
        window.draw(cx).clear(cx);
        assert_eq!(
            preparation_metrics::calls(),
            0,
            "steady redraw must perform zero reshapes"
        );
    });

    // 2. Cursor blink toggles must hit ShapedRowCache.
    for opacity in [0.0f32, 1.0f32] {
        cx.update(|window, cx| {
            editor.update(cx, |ed, _| {
                ed.cursor_opacity = opacity;
            });
            preparation_metrics::reset();
            window.refresh();
            window.draw(cx).clear(cx);
            assert_eq!(
                preparation_metrics::calls(),
                0,
                "cursor blink redraw (opacity={opacity}) must perform zero reshapes"
            );
        });
    }

    // 3. Advancing selection head while keeping disclosure anchor fixed must hit ShapedRowCache.
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer_mut().set_selection(Selection {
                anchor: Position::new(SourceLine::new(2), 0),
                head: Position::new(SourceLine::new(2), 10),
            });
        });
        preparation_metrics::reset();
        window.refresh();
        window.draw(cx).clear(cx);
        assert_eq!(
            preparation_metrics::calls(),
            0,
            "selection quad redraw with unchanged disclosure must perform zero reshapes"
        );
    });

    // 4. Changing disclosure column on line 2 must reshape only line 2, not other lines or table cells.
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer_mut().set_selection(Selection {
                anchor: Position::new(SourceLine::new(2), 2),
                head: Position::new(SourceLine::new(2), 10),
            });
        });
        preparation_metrics::reset();
        window.refresh();
        window.draw(cx).clear(cx);
        let calls = preparation_metrics::calls();
        assert!(
            calls <= 2,
            "horizontal disclosure change on line 2 reshaped {calls} times instead of <= 2"
        );
    });
}

#[gpui::test]
fn single_line_edit_evicts_only_edited_line_from_shaped_row_cache(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use gpui::size;

    let doc = "Line 0\nLine 1\nLine 2\nLine 3\nLine 4\nLine 5\n";
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx)
    });
    cx.simulate_resize(size(px(800.0), px(400.0)));

    let rev0 = cx.update(|window, cx| {
        let focus_handle = editor.update(cx, |ed, _| {
            ed.render_mode = super::RenderMode::LivePreview;
            ed.has_explicit_render_mode = true;
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(2), 4));
            ed.focus_handle.clone()
        });
        window.focus(&focus_handle, cx);
        window.refresh();
        window.draw(cx).clear(cx);
        let ed = editor.read(cx);
        let rev0 = ed.buffer().revision();
        for line in 0..6 {
            assert!(
                ed.shaped_rows.borrow().contains_line(line, rev0),
                "line {line} must be cached after initial draw"
            );
        }
        rev0
    });

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.perform_edit(cx, |ed| {
                ed.buffer_mut().insert_text("!");
            });
            ed.ensure_layout_cache();
            let rev1 = ed.buffer().revision();
            assert_ne!(rev1, rev0);
            assert!(
                !ed.shaped_rows.borrow().contains_line(2, rev1),
                "edited line 2 must be evicted from ShapedRowCache"
            );
            for preserved in [0usize, 1, 3, 4, 5] {
                assert!(
                    ed.shaped_rows.borrow().contains_line(preserved, rev1),
                    "unaffected line {preserved} must stay cached across revision bump"
                );
            }
        });
    });
}

#[gpui::test]
fn table_cell_selection_and_highlight_quads_clip_to_cell_col_range(cx: &mut gpui::TestAppContext) {
    use super::shaping::{
        LineShapingContext, build_line_runs, compute_highlight_quads, compute_selection_quads,
    };
    use super::{HighlightKind, LineHighlight};
    use crate::buffer::{Position, Selection, TextBuffer};
    use crate::markdown::{BlockKind, MarkdownScanner};
    use crate::theme::DEFAULT_THEME;
    use gpui::{TextAlign, TextStyle, point};

    let lines = vec![
        "| alpha | beta gamma | omega |".to_string(),
        "| --- | --- | --- |".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let cells = match &parsed[0].kind {
        BlockKind::Table { cells, .. } => cells.clone(),
        other => panic!("expected table row, got {other:?}"),
    };
    assert_eq!(cells.len(), 3);

    let (_editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str("", None), cx)
    });

    cx.update(|window, _| {
        let font_size = px(15.0);
        let line_height = px(24.0);
        let align_bounds_width = px(240.0);
        let origin = point(px(20.0), px(10.0));
        let style = TextStyle::default();
        let scx = LineShapingContext::new(&DEFAULT_THEME, None, false, false, 0);

        let wrapped_cells: Vec<_> = cells
            .iter()
            .map(|cell| {
                let (line_str, runs) = build_line_runs(&cell.spans, scx, None, &style);
                window
                    .text_system()
                    .shape_text(
                        line_str.into(),
                        font_size,
                        &runs,
                        Some(align_bounds_width),
                        None,
                    )
                    .unwrap()
                    .into_iter()
                    .next()
                    .unwrap()
            })
            .collect();

        let metrics: Vec<_> = wrapped_cells
            .iter()
            .map(|wl| {
                super::shaping::WrappedRowMetrics::compute(wl, line_height, &[], font_size, false)
            })
            .collect();

        // Selection spanning from inside cell 0 ("pha") into cell 1 ("beta"), skipping cell 2.
        let sel = Selection {
            anchor: Position::new(SourceLine::new(0), cells[0].col_range.0 + 2),
            head: Position::new(SourceLine::new(0), cells[1].col_range.0 + 4),
        };

        let q0 = compute_selection_quads(
            sel,
            SourceLine::new(0),
            cells[0].col_range.1,
            cells[0].col_range,
            true,
            &cells[0].spans,
            false,
            0,
            false,
            false,
            &wrapped_cells[0],
            &metrics[0],
            origin,
            TextAlign::Left,
            align_bounds_width,
        );
        assert_eq!(q0.len(), 1);
        assert!(q0[0].origin.x > origin.x);
        assert!(q0[0].right() <= origin.x + wrapped_cells[0].width() + px(0.5));

        let q1 = compute_selection_quads(
            sel,
            SourceLine::new(0),
            cells[1].col_range.1,
            cells[1].col_range,
            true,
            &cells[1].spans,
            false,
            0,
            false,
            false,
            &wrapped_cells[1],
            &metrics[1],
            origin,
            TextAlign::Left,
            align_bounds_width,
        );
        assert_eq!(q1.len(), 1);
        assert!((f32::from(q1[0].origin.x) - f32::from(origin.x)).abs() < 0.5);
        assert!(q1[0].right() < origin.x + wrapped_cells[1].width() - px(1.0));

        let q2 = compute_selection_quads(
            sel,
            SourceLine::new(0),
            cells[2].col_range.1,
            cells[2].col_range,
            true,
            &cells[2].spans,
            false,
            0,
            false,
            false,
            &wrapped_cells[2],
            &metrics[2],
            origin,
            TextAlign::Left,
            align_bounds_width,
        );
        assert!(q2.is_empty());

        let highlights = vec![
            LineHighlight {
                cols: (cells[0].col_range.0 + 1)..(cells[1].col_range.0 + 2),
                continues: false,
                kind: HighlightKind::ActiveSearchMatch,
            },
            LineHighlight {
                cols: (cells[1].col_range.0 + 5)..cells[1].col_range.1,
                continues: false,
                kind: HighlightKind::SearchMatch,
            },
        ];

        let h0 = compute_highlight_quads(
            &highlights,
            cells[0].col_range,
            true,
            &cells[0].spans,
            false,
            0,
            false,
            false,
            &wrapped_cells[0],
            &metrics[0],
            origin,
            TextAlign::Left,
            align_bounds_width,
            &DEFAULT_THEME,
        );
        assert_eq!(h0.len(), 1);
        assert_eq!(h0[0].1, DEFAULT_THEME.search_match_active);
        assert!(h0[0].0.origin.x > origin.x);

        let h1 = compute_highlight_quads(
            &highlights,
            cells[1].col_range,
            true,
            &cells[1].spans,
            false,
            0,
            false,
            false,
            &wrapped_cells[1],
            &metrics[1],
            origin,
            TextAlign::Left,
            align_bounds_width,
            &DEFAULT_THEME,
        );
        assert_eq!(h1.len(), 2);
        assert_eq!(h1[0].1, DEFAULT_THEME.search_match_active);
        assert_eq!(h1[1].1, DEFAULT_THEME.search_match);
        assert!((f32::from(h1[0].0.origin.x) - f32::from(origin.x)).abs() < 0.5);
        assert!(h1[1].0.origin.x > h1[0].0.right());

        let h2 = compute_highlight_quads(
            &highlights,
            cells[2].col_range,
            true,
            &cells[2].spans,
            false,
            0,
            false,
            false,
            &wrapped_cells[2],
            &metrics[2],
            origin,
            TextAlign::Left,
            align_bounds_width,
            &DEFAULT_THEME,
        );
        assert!(h2.is_empty());
    });
}

#[gpui::test]
fn test_external_image_drag_drop_indicator_and_insertion(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{ExternalPaths, FileDropEvent, Image, ImageFormat, point};

    let dir = tempfile::tempdir().unwrap();
    let doc_path = dir.path().join("note.md");
    let src_dir = tempfile::tempdir().unwrap();
    let img_path = src_dir.path().join("diagram.png");
    let non_img_path = src_dir.path().join("readme.txt");

    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgba8(6, 4)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    std::fs::write(&img_path, &png_bytes).unwrap();
    std::fs::write(&non_img_path, b"hello").unwrap();

    cx.update(|cx| {
        let cfg = AppConfig::default();
        cx.set_global(ThemeManager::from_config(&cfg));
        cx.set_global(cfg);
    });

    let (editor, cx) = cx.add_window_view(|window, cx| {
        let content = "Paragraph one\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\nParagraph two";
        let buf = TextBuffer::from_str(content, Some(doc_path.clone()));
        let ed = Editor::new_with_buffer(buf, cx);
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    let (vp, code_mid_y, top_y, bottom_y) = editor.read_with(cx, |ed, _| {
        let vp = ed.viewport_bounds_val();
        let top_y = ed.drop_indicator_screen_y(0, vp);
        let code_start_y = ed.drop_indicator_screen_y(2, vp);
        let code_end_y = ed.drop_indicator_screen_y(6, vp);
        let bottom_y = ed.drop_indicator_screen_y(ed.buffer().line_count(), vp);
        (vp, (code_start_y + code_end_y) / 2.0, top_y, bottom_y)
    });
    let center_x = vp.origin.x + vp.size.width / 2.0;

    // 1. Non-image external drag should NOT show drop indicator
    editor.update(cx, |ed, cx| {
        ed.handle_external_drag_paths_move(
            std::slice::from_ref(&non_img_path),
            point(center_x, top_y),
            vp,
            cx,
        );
        assert_eq!(ed.external_drop_target, None);
    });

    // 2. Image external drag shows indicator and snaps to atomic code block boundaries
    editor.update(cx, |ed, cx| {
        ed.handle_external_drag_paths_move(
            std::slice::from_ref(&img_path),
            point(center_x, code_mid_y - px(10.0)),
            vp,
            cx,
        );
        assert_eq!(ed.external_drop_target, Some(2));

        ed.handle_external_drag_paths_move(
            std::slice::from_ref(&img_path),
            point(center_x, code_mid_y + px(10.0)),
            vp,
            cx,
        );
        assert_eq!(ed.external_drop_target, Some(6));

        // Moving outside editor bounds clears the drop indicator
        ed.handle_external_drag_paths_move(
            std::slice::from_ref(&img_path),
            point(vp.origin.x - px(20.0), code_mid_y),
            vp,
            cx,
        );
        assert_eq!(ed.external_drop_target, None);
    });

    // GPUI FileDropEvent::Exited also clears any pending drop indicator without modifying buffer
    editor.update(cx, |ed, cx| {
        ed.handle_external_drag_paths_move(
            std::slice::from_ref(&img_path),
            point(center_x, bottom_y + px(20.0)),
            vp,
            cx,
        );
        assert_eq!(ed.external_drop_target, Some(8));
    });
    cx.simulate_event(FileDropEvent::Entered {
        position: point(center_x, bottom_y + px(20.0)),
        paths: ExternalPaths::default(),
    });
    cx.simulate_event(FileDropEvent::Exited);
    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.external_drop_target, None);
    });

    // 3. Hover at bottom and drop image
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.handle_external_drag_paths_move(
                std::slice::from_ref(&img_path),
                point(center_x, bottom_y + px(20.0)),
                vp,
                cx,
            );
            ed.handle_external_drop_paths(std::slice::from_ref(&img_path), window, cx);
        });
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.external_drop_target, None);
        let text = ed.buffer().to_string_normalized();
        assert!(
            text.ends_with("Paragraph two\n\n![diagram](assets/diagram.png)"),
            "unexpected buffer after drop: {text}"
        );
        assert!(dir.path().join("assets").join("diagram.png").is_file());
    });

    // 4. Paste image bytes while cursor is mid-paragraph inserts independent block below without splitting
    cx.update(|_window, cx| {
        let item =
            gpui::ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png_bytes.clone()));
        cx.write_to_clipboard(item);
    });
    editor.update(cx, |ed, cx| {
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 4));
        ed.paste(cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        let lines: Vec<String> = (0..ed.buffer().line_count())
            .map(|i| ed.buffer().line_text(SourceLine::new(i)).unwrap())
            .collect();
        assert_eq!(lines[0], "Paragraph one");
        assert!(lines[2].starts_with("![image-") && lines[2].ends_with(".png)"));
    });

    // 5. Plain text paste still works normally
    cx.update(|_window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("!!".to_string()));
    });
    editor.update(cx, |ed, cx| {
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 0));
        ed.paste(cx);
    });
    cx.run_until_parked();
    editor.read_with(cx, |ed, _| {
        assert_eq!(
            ed.buffer().line_text(SourceLine::new(0)).as_deref(),
            Some("!!Paragraph one")
        );
    });
}

#[gpui::test]
fn test_unsaved_doc_blocks_relative_asset_dir_and_allows_absolute(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::{Image, ImageFormat};

    let abs_dir = tempfile::tempdir().unwrap();
    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgba8(2, 2)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();

    cx.update(|cx| {
        let cfg = AppConfig::default();
        cx.set_global(ThemeManager::from_config(&cfg));
        cx.set_global(cfg);
    });

    let (editor, cx) = cx.add_window_view(|window, cx| {
        let buf = TextBuffer::from_str("Draft text", None);
        let ed = Editor::new_with_buffer(buf, cx);
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    // Relative "assets" on unsaved document triggers error notice and leaves buffer unchanged
    cx.update(|_window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            png_bytes.clone(),
        )));
    });
    editor.update(cx, |ed, cx| ed.paste(cx));
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.buffer().to_string_normalized(), "Draft text");
        assert!(ed.notice.as_ref().is_some_and(|n| n.is_error));
    });

    // Absolute asset_dir works even on unsaved document
    cx.update(|_window, cx| {
        let mut cfg = cx.global::<AppConfig>().clone();
        cfg.asset_dir = abs_dir.path().to_string_lossy().into_owned();
        cx.set_global(cfg);
    });
    editor.update(cx, |ed, cx| ed.paste(cx));
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        let text = ed.buffer().to_string_normalized();
        let expected_prefix = abs_dir.path().to_string_lossy().replace('\\', "/");
        assert!(
            text.contains(&expected_prefix),
            "expected absolute forward-slash path in {text}"
        );
    });
}

#[gpui::test]
fn test_editor_context_menu_preserves_selection_and_executes_actions(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::MouseButton;

    cx.update(|cx| {
        let cfg = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&cfg));
        cx.set_global(cfg);
    });

    let (editor, cx) = cx.add_window_view(|window, cx| {
        window.activate_window();
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str("hello world", None), cx)
    });
    cx.run_until_parked();

    // Select "hello" (cols 0..5).
    editor.update(cx, |ed, cx| {
        ed.buffer.set_selection(crate::buffer::Selection {
            anchor: crate::buffer::Position::new(SourceLine::new(0), 0),
            head: crate::buffer::Position::new(SourceLine::new(0), 5),
        });
        cx.notify();
    });
    cx.run_until_parked();

    let click_pos = editor.read_with(cx, |ed, _| ed.viewport_bounds_val().center());

    // Right-click preserves existing selection and opens context menu.
    cx.simulate_mouse_down(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("editor_context_menu").is_some());
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().selected_text()),
        Some("hello".to_string())
    );

    // Copy via context menu.
    let copy_pos = cx
        .debug_bounds("editor_context_menu_copy")
        .expect("copy item")
        .center();
    cx.simulate_click(copy_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(editor.read_with(cx, |ed, _| ed.context_menu.is_none()));
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some("hello".to_string())
    );

    // Cut via context menu.
    cx.simulate_mouse_down(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    let cut_pos = cx
        .debug_bounds("editor_context_menu_cut")
        .expect("cut item")
        .center();
    cx.simulate_click(cut_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().to_string_normalized()),
        " world"
    );

    // Paste via context menu.
    cx.simulate_mouse_down(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    let paste_pos = cx
        .debug_bounds("editor_context_menu_paste")
        .expect("paste item")
        .center();
    cx.simulate_click(paste_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().to_string_normalized()),
        "hello world"
    );

    // Select All via context menu.
    cx.simulate_mouse_down(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    let select_all_pos = cx
        .debug_bounds("editor_context_menu_select_all")
        .expect("select all item")
        .center();
    cx.simulate_click(select_all_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().selected_text()),
        Some("hello world".to_string())
    );

    // Read-only mode: Cut and Paste are disabled, while Copy still works.
    editor.update(cx, |ed, cx| {
        ed.is_read_only = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_mouse_down(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(click_pos, MouseButton::Right, gpui::Modifiers::default());
    cx.run_until_parked();
    let cut_pos = cx
        .debug_bounds("editor_context_menu_cut")
        .expect("cut item")
        .center();
    cx.simulate_click(cut_pos, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().to_string_normalized()),
        "hello world",
        "disabled Cut must not modify read-only buffer"
    );
    assert!(
        editor.read_with(cx, |ed, _| ed.context_menu.is_some()),
        "clicking disabled item leaves menu open"
    );

    // Escape closes context menu.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(editor.read_with(cx, |ed, _| ed.context_menu.is_none()));
}

#[gpui::test]
fn test_read_only_editor_allows_cursor_navigation_and_selection_without_mutating_buffer(
    cx: &mut gpui::TestAppContext,
) {
    use super::actions::*;
    use gpui::Focusable;

    cx.update(|cx| {
        let cfg = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&cfg));
        cx.set_global(cfg);
        crate::app::actions::bind_default_bindings(cx);
    });

    let initial = "alpha beta\ngamma\n```rust\nlet x = 1;\n```";
    let (editor, cx) = cx.add_window_view(|window, cx| {
        window.activate_window();
        let mut ed =
            super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(initial, None), cx);
        ed.is_read_only = true;
        ed
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        let handle = editor.focus_handle(cx);
        window.focus(&handle, cx);
    });
    cx.run_until_parked();

    // Start at line 0, col 0.
    cx.dispatch_action(MoveToBeginningOfDocument);
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.cursor_pos()),
        crate::buffer::Position::new(SourceLine::new(0), 0)
    );

    // MoveRight and SelectRight work in read-only mode.
    cx.dispatch_action(MoveRight);
    cx.dispatch_action(SelectRight);
    cx.dispatch_action(SelectRight);
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.cursor_pos()),
        crate::buffer::Position::new(SourceLine::new(0), 3)
    );
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().selected_text()),
        Some("lp".to_string())
    );

    // Word and line navigation/selection work in read-only mode.
    cx.dispatch_action(MoveLeft);
    cx.dispatch_action(SelectToEndOfLine);
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().selected_text()),
        Some("lpha beta".to_string())
    );

    cx.dispatch_action(MoveToBeginningOfLine);
    cx.dispatch_action(MoveToNextWord);
    cx.dispatch_action(SelectToPreviousWord);
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().selected_text()),
        Some("alpha ".to_string())
    );

    // Moving right or down on a trailing code fence in read-only LivePreview must NOT insert lines.
    cx.dispatch_action(MoveToEndOfDocument);
    cx.dispatch_action(MoveRight);
    cx.dispatch_action(MoveDown);
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().to_string_normalized()),
        initial
    );
    assert!(!editor.read_with(cx, |ed, _| ed.is_dirty()));

    // Editing actions remain blocked in read-only mode.
    cx.dispatch_action(SelectToBeginningOfDocument);
    cx.dispatch_action(Backspace);
    cx.dispatch_action(Newline);
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |ed, _| ed.buffer().to_string_normalized()),
        initial
    );
    assert!(!editor.read_with(cx, |ed, _| ed.is_dirty()));
}

#[test]
fn escape_backslash_uses_escape_marker_color_without_background_and_discloses_near_cursor() {
    use super::shaping::runs::{
        raw_col_to_visible_byte_with_selection, visible_byte_to_raw_col_with_selection,
    };
    use super::shaping::{LineShapingContext, build_line_runs};

    let raw = r"图谱\[16,46]";
    let spans = crate::markdown::parse_inline_spans(raw, 0);
    let theme = &crate::theme::DEFAULT_THEME;
    let base_style = gpui::TextStyle::default();

    // Inactive line hides backslash and renders `[` in normal text color with no background.
    let inactive_scx = LineShapingContext::new(theme, None, false, false, 0);
    let (inactive_text, inactive_runs) = build_line_runs(&spans, inactive_scx, None, &base_style);
    assert_eq!(inactive_text, "图谱[16,46]");
    assert!(inactive_runs.iter().all(|r| r.color == theme.text_primary));
    assert!(inactive_runs.iter().all(|r| r.background_color.is_none()));

    // Cursor adjacent to `\[` (cols 2, 3, 4) discloses `\` with `escape_marker` color and no background.
    for cursor_col in [2, 3, 4] {
        let active_scx = LineShapingContext::new(theme, None, false, true, cursor_col);
        let (active_text, active_runs) = build_line_runs(&spans, active_scx, None, &base_style);
        assert_eq!(active_text, raw);

        let mut byte_offset = 0;
        let mut slash_run = None;
        let mut bracket_run = None;
        for run in &active_runs {
            let slice = &active_text[byte_offset..byte_offset + run.len];
            if slice == "\\" {
                slash_run = Some(run);
            } else if slice == "[" {
                bracket_run = Some(run);
            }
            byte_offset += run.len;
        }
        let slash_run = slash_run.expect("disclosed backslash run must exist");
        let bracket_run = bracket_run.expect("escaped bracket run must exist");
        assert_eq!(slash_run.color, theme.escape_marker);
        assert_eq!(slash_run.background_color, None);
        assert_eq!(bracket_run.color, theme.text_primary);
        assert_eq!(bracket_run.background_color, None);
    }

    // Source mode always shows `\` colored with `escape_marker` and no background.
    let source_scx = LineShapingContext::new(theme, None, true, false, 0);
    let (source_text, source_runs) = build_line_runs(&spans, source_scx, None, &base_style);
    assert_eq!(source_text, raw);
    let mut byte_offset = 0;
    let mut saw_slash = false;
    for run in &source_runs {
        let slice = &source_text[byte_offset..byte_offset + run.len];
        if slice == "\\" {
            assert_eq!(run.color, theme.escape_marker);
            assert_eq!(run.background_color, None);
            saw_slash = true;
        }
        byte_offset += run.len;
    }
    assert!(saw_slash);

    // Round-trip raw_col <-> visible_byte when cursor is disclosed at col 3.
    let total_chars = raw.chars().count();
    for col in 0..=total_chars {
        let byte = raw_col_to_visible_byte_with_selection(col, &spans, true, 3, false, false);
        let mapped = visible_byte_to_raw_col_with_selection(
            byte,
            &spans,
            true,
            3,
            false,
            total_chars,
            false,
        );
        assert_eq!(mapped, col, "round-trip failed for col {col}");
    }
}

#[test]
fn nested_link_hover_underlines_entire_link_but_keeps_escape_marker_unstyled() {
    use super::shaping::{LineShapingContext, build_line_runs};

    let raw = r"[foo **bar** \[1\]](https://example.com)";
    let spans = crate::markdown::parse_inline_spans(raw, 0);
    let theme = &crate::theme::DEFAULT_THEME;
    let link_range = (0, raw.chars().count());

    // Active cursor inside `\[` so both link markers and first escape `\` are visible.
    let scx = LineShapingContext::new(theme, None, false, true, 14);
    let (text, runs) = build_line_runs(&spans, scx, Some(link_range), &gpui::TextStyle::default());
    assert_eq!(text, r"[foo bar \[1]](https://example.com)");

    let mut byte_offset = 0;
    let mut saw_slash = false;
    for run in &runs {
        let slice = &text[byte_offset..byte_offset + run.len];
        if slice == "\\" {
            assert_eq!(run.color, theme.escape_marker);
            assert_eq!(run.background_color, None);
            assert!(
                run.underline.is_none(),
                "escape backslash should not inherit link underline"
            );
            saw_slash = true;
        } else {
            assert_eq!(
                run.color, theme.link_fg,
                "slice {slice:?} should use link color"
            );
            assert!(
                run.underline.is_some(),
                "slice {slice:?} should be underlined when any part of nested link is hovered"
            );
        }
        byte_offset += run.len;
    }
    assert!(saw_slash);
}

#[gpui::test]
fn editor_restarts_cursor_blink_when_regaining_focus(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut config = crate::config::AppConfig::default();
        config.cursor_blink = true;
        config.cursor_breathing = false;
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str("hello\n", None), cx)
    });
    cx.run_until_parked();

    // Unfocused initial render pauses blink and hides the caret.
    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.cursor_opacity(), 0.0);
        assert!(!ed.has_blink_task());
    });

    // Regaining focus without clicking or typing restarts cursor visibility and blink.
    cx.update(|window, cx| {
        let handle = editor.read(cx).focus_handle.clone();
        window.focus(&handle, cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.cursor_opacity(), 1.0);
        assert!(ed.has_blink_task());
    });

    // Losing focus stops blink again.
    cx.update(|window, cx| {
        window.blur(cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.cursor_opacity(), 0.0);
        assert!(!ed.has_blink_task());
    });

    // With cursor_blink disabled, regaining focus still restores solid caret opacity.
    cx.update(|window, cx| {
        let mut config = cx.global::<crate::config::AppConfig>().clone();
        config.cursor_blink = false;
        cx.set_global(config);
        let handle = editor.read(cx).focus_handle.clone();
        window.focus(&handle, cx);
    });
    cx.run_until_parked();

    editor.read_with(cx, |ed, _| {
        assert_eq!(ed.cursor_opacity(), 1.0);
        assert!(!ed.has_blink_task());
    });
}

#[gpui::test]
fn table_cell_ime_bounds_match_painted_cell_geometry_and_preedit(cx: &mut gpui::TestAppContext) {
    use crate::buffer::Position;
    use gpui::{EntityInputHandler as _, size};

    cx.update(|cx| {
        let config = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    let long_cell = "这是一段比较长的表格单元格内容用来触发多行自动换行以验证输入法候选框定位";
    let doc = format!(
        "| 左列 | 中列 | 右列 |\n| :--- | :---: | ---: |\n| alpha | {long_cell} | right |\n|  | mid | end |\n"
    );
    let (editor, cx) = cx.add_window_view(|_, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&doc, None), cx)
    });
    cx.simulate_resize(size(px(720.0), px(500.0)));

    let row2 = SourceLine::new(2);
    let row3 = SourceLine::new(3);

    // 1. Focus row 2 cell 1 (multi-line wrapped center-aligned cell) at the end of the text.
    let (cell1_end_col, cell2_end_col, empty_cell0_col) = editor.read_with(cx, |ed, _| {
        let layout = ed.layout_snapshot();
        let r2 = layout.parsed_lines.row(row2.index()).unwrap();
        let crate::markdown::BlockKind::Table { cells, .. } = &r2.kind else {
            panic!("row 2 must be a table row");
        };
        let c1_end = cells[1].col_range.1;
        let c2_end = cells[2].col_range.1;
        let r3 = layout.parsed_lines.row(row3.index()).unwrap();
        let crate::markdown::BlockKind::Table {
            cells: r3_cells, ..
        } = &r3.kind
        else {
            panic!("row 3 must be a table row");
        };
        (c1_end, c2_end, r3_cells[0].col_range.0)
    });

    cx.update(|window, cx| {
        let focus_handle = editor.update(cx, |ed, _| {
            ed.render_mode = super::RenderMode::LivePreview;
            ed.has_explicit_render_mode = true;
            ed.buffer_mut()
                .set_cursor(Position::new(row2, cell1_end_col));
            ed.focus_handle.clone()
        });
        window.focus(&focus_handle, cx);
        window.refresh();
        window.draw(cx).clear(cx);
    });

    // Verify painted cell geometry is recorded for every cell (including wrapped & empty cells)
    // and that bounds_for_range lands inside cell 1 on a lower wrapped visual line.
    let (cell0_bounds, cell1_painted, cell2_painted, row2_bounds) = cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            let vp = ed.viewport_bounds_val();
            let c0 = ed
                .painted_cell_geometry(row2, 0, false)
                .expect("cell 0 painted");
            let c1 = ed
                .painted_cell_geometry(row2, 1, true)
                .expect("cell 1 painted");
            let c2 = ed
                .painted_cell_geometry(row2, 2, false)
                .expect("cell 2 painted");
            let utf16 = ed
                .buffer()
                .pos_to_utf16_offset(crate::buffer::SourcePosition::new(row2, cell1_end_col));
            let ime_bounds = ed
                .bounds_for_range(utf16..utf16, vp, window, cx)
                .expect("bounds_for_range must resolve for table cell");
            assert!(
                ime_bounds.origin.x >= c1.text_bounds.origin.x - px(1.0)
                    && ime_bounds.origin.x <= c1.text_bounds.right() + px(1.0),
                "cell 1 IME x ({:?}) must stay within cell 1 bounds ({:?})",
                ime_bounds.origin.x,
                c1.text_bounds
            );
            assert!(
                ime_bounds.origin.y >= c1.origin.y + c1.line_height * 0.5,
                "wrapped cell 1 end IME y ({:?}) must be below the first visual line ({:?})",
                ime_bounds.origin.y,
                c1.origin.y
            );
            (c0.text_bounds, c1, c2, ime_bounds)
        })
    });

    assert!(cell1_painted.text_bounds.origin.x > cell0_bounds.right());
    assert!(cell2_painted.text_bounds.origin.x > cell1_painted.text_bounds.right());

    // 2. Synchronous IME preedit before next paint must stay inside cell 1 (no jump to left/top!).
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            let vp = ed.viewport_bounds_val();
            ed.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            let marked = ed
                .marked_range
                .clone()
                .expect("marked_range must be active");
            let preedit_bounds = ed
                .bounds_for_range(marked, vp, window, cx)
                .expect("bounds_for_range must resolve synchronously during IME preedit");
            assert!(
                preedit_bounds.origin.x >= cell1_painted.text_bounds.origin.x - px(1.0)
                    && preedit_bounds.origin.x <= cell1_painted.text_bounds.right() + px(1.0),
                "preedit IME x ({:?}) jumped outside cell 1 ({:?})",
                preedit_bounds.origin.x,
                cell1_painted.text_bounds
            );
            assert!(
                (preedit_bounds.origin.y - row2_bounds.origin.y).abs()
                    <= cell1_painted.line_height * 1.5,
                "preedit IME y ({:?}) jumped away from wrapped line ({:?})",
                preedit_bounds.origin.y,
                row2_bounds.origin.y
            );
            // Cancel preedit cleanly before testing other cells.
            ed.replace_text_in_range(None, "", window, cx);
        });
    });

    // 3. Right-aligned cell 2 places IME bounds near the right edge of cell 2.
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer_mut()
                .set_cursor(Position::new(row2, cell2_end_col));
        });
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |ed, cx| {
            let vp = ed.viewport_bounds_val();
            let c2 = ed
                .painted_cell_geometry(row2, 2, true)
                .expect("cell 2 painted");
            let utf16 = ed
                .buffer()
                .pos_to_utf16_offset(crate::buffer::SourcePosition::new(row2, cell2_end_col));
            let ime_bounds = ed
                .bounds_for_range(utf16..utf16, vp, window, cx)
                .expect("cell 2 bounds");
            assert!(
                ime_bounds.origin.x > c2.text_bounds.origin.x + c2.text_bounds.size.width * 0.5,
                "right-aligned cell 2 IME x ({:?}) must be near right side of {:?}",
                ime_bounds.origin.x,
                c2.text_bounds
            );
        });
    });

    // 4. Empty cell on row 3 records geometry and anchors IME bounds inside that empty cell.
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer_mut()
                .set_cursor(Position::new(row3, empty_cell0_col));
        });
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |ed, cx| {
            let vp = ed.viewport_bounds_val();
            let c0 = ed
                .painted_cell_geometry(row3, 0, true)
                .expect("empty cell 0 must record painted geometry");
            let utf16 = ed
                .buffer()
                .pos_to_utf16_offset(crate::buffer::SourcePosition::new(row3, empty_cell0_col));
            let ime_bounds = ed
                .bounds_for_range(utf16..utf16, vp, window, cx)
                .expect("empty cell bounds");
            assert_eq!(ime_bounds.origin, c0.origin);
            assert_eq!(ime_bounds.size.height, c0.line_height);
        });
    });
}

#[gpui::test]
fn typing_and_ime_on_contextual_bare_quote_auto_insert_separator_space(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, Selection, SourceLine, TextBuffer};
    use gpui::EntityInputHandler as _;

    cx.update(|cx| {
        let config = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut ed =
            super::Editor::new_with_buffer(TextBuffer::from_str("> first\n>\n> second", None), cx);
        ed.render_mode = super::RenderMode::LivePreview;
        ed.has_explicit_render_mode = true;
        ed
    });

    // 1. Regular typing on contextual bare `>` auto-inserts a space -> `> hello`.
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(1), 1));
            ed.replace_text_in_range(None, "hello", window, cx);
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(1)).as_deref(),
                Some("> hello")
            );
            assert_eq!(
                ed.buffer().cursor_pos(),
                Position::new(SourceLine::new(1), 7)
            );
        });
    });

    // 2. Typing space on contextual bare `>` inserts only a single space -> `> `.
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer_mut().undo();
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(1)).as_deref(),
                Some(">")
            );
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(1), 1));
            ed.replace_text_in_range(None, " ", window, cx);
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(1)).as_deref(),
                Some("> ")
            );
        });
    });

    // 3. IME preedit on contextual bare `>` auto-inserts space OUTSIDE marked_range,
    //    so committing replaces only the preedit and keeps `> 你好`.
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer_mut().undo();
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(1), 1));
            let line1_start_u16 = ed
                .buffer()
                .pos_to_utf16_offset(crate::buffer::SourcePosition::new(SourceLine::new(1), 0));
            ed.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(1)).as_deref(),
                Some("> ni")
            );
            assert_eq!(
                ed.marked_text_range(window, cx),
                Some((line1_start_u16 + 2)..(line1_start_u16 + 4))
            );
            ed.replace_text_in_range(None, "你好", window, cx);
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(1)).as_deref(),
                Some("> 你好")
            );
            assert_eq!(ed.marked_text_range(window, cx), None);
        });
    });

    // 4. Standalone bare `>` does NOT auto-insert space, and Source mode stays literal.
    let (solo_editor, solo_cx) = cx.add_window_view(|_, cx| {
        let mut ed = super::Editor::new_with_buffer(TextBuffer::from_str(">", None), cx);
        ed.render_mode = super::RenderMode::LivePreview;
        ed.has_explicit_render_mode = true;
        ed
    });
    solo_cx.update(|window, cx| {
        solo_editor.update(cx, |ed, cx| {
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(0), 1));
            ed.replace_text_in_range(None, "a", window, cx);
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(0)).as_deref(),
                Some(">a")
            );
        });
    });

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.render_mode = super::RenderMode::Source;
            ed.buffer_mut().replace_line_range(
                SourceLine::new(1),
                1,
                vec![">".into()],
                Selection::cursor(Position::new(SourceLine::new(1), 1)),
            );
            ed.replace_text_in_range(None, "x", window, cx);
            assert_eq!(
                ed.buffer().line_text(SourceLine::new(1)).as_deref(),
                Some(">x")
            );
        });
    });
}

#[gpui::test]
fn clicking_tall_table_and_wrapped_paragraph_keeps_scroll_stable_without_flash_or_jump(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use gpui::{MouseButton, MouseDownEvent, point, px, size};

    cx.update(|cx| {
        let config = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    let long_cell = format!("b{}", "a".repeat(3800));
    let doc = format!(
        "# Title\n\nIntro paragraph\n\n| 列 1 | 列 2 |\n| --- | --- |\n| a \\|| {long_cell} |\n\n> quote 1\n>\n> quote 2\n"
    );
    let table_row = SourceLine::new(6);
    let outside_line = SourceLine::new(10);

    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut ed = super::Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.render_mode = super::RenderMode::LivePreview;
        ed.has_explicit_render_mode = true;
        ed
    });
    cx.simulate_resize(size(px(800.0), px(600.0)));

    // 1. Place cursor outside the tall table and scroll all the way to the bottom.
    let (scroll_before, max_scroll_before, click_point) = cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.buffer_mut().set_cursor(Position::new(outside_line, 0));
            window.focus(&ed.focus_handle, cx);
        });
        window.refresh();
        window.draw(cx).clear(cx);

        let (scroll_before, max_scroll_before, click_point) = editor.update(cx, |ed, _| {
            ed.prepare_viewport_layout();
            let (row_top, row_bottom) = ed.line_scroll_y_range(table_row);
            assert!(
                row_bottom - row_top > ed.viewport_height() * 1.5,
                "table row must be taller than viewport to exercise tall-row scroll bug: {:?}",
                row_bottom - row_top
            );
            let max_scroll = ed.get_max_scroll_top();
            ed.scroll.set_direct(max_scroll, max_scroll);
            ed.prepare_viewport_layout();
            let vp = ed.viewport_bounds_val();
            // Click in the visible lower portion of column 2 (well inside viewport).
            let click_pt = point(
                vp.origin.x + vp.size.width * 0.72,
                vp.origin.y + vp.size.height * 0.45,
            );
            (ed.scroll.current_scroll_top, max_scroll, click_pt)
        });
        window.refresh();
        window.draw(cx).clear(cx);
        (scroll_before, max_scroll_before, click_point)
    });

    // 2. Click inside the tall table row while cursor was outside:
    //    - Must NOT collapse height or overshoot `max_scroll` (no 1-frame blank flash)
    //    - Must NOT yank viewport back to `line_top - 56px`
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            let event = MouseDownEvent {
                button: MouseButton::Left,
                position: click_point,
                modifiers: gpui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            };
            ed.handle_mouse_down(&event, window, cx);
            assert_eq!(ed.buffer().cursor_pos().line, table_row);
            assert!(
                ed.scroll.current_scroll_top <= max_scroll_before + px(1.0),
                "current_scroll_top overshot max_scroll (would flash blank frame): {:?} vs {:?}",
                ed.scroll.current_scroll_top,
                max_scroll_before
            );
            assert!(
                (ed.scroll.current_scroll_top - scroll_before).abs() <= px(1.0),
                "clicking visible lower half of tall table jumped current_scroll_top: {:?} -> {:?}",
                scroll_before,
                ed.scroll.current_scroll_top
            );
            assert!(
                (ed.scroll.target_scroll_top - scroll_before).abs() <= px(1.0),
                "clicking visible lower half of tall table scheduled jump to {:?} (from {:?})",
                ed.scroll.target_scroll_top,
                scroll_before
            );
            assert!(
                !ed.scroll.is_animating(),
                "clicking already-visible cell text must not start scroll animation"
            );

            // 3. Typing / keyboard scroll_to_cursor (56px margin) near the bottom of the tall row
            //    must track the caret's visual line instead of jumping back to `line_top`.
            let (row_top, _) = ed.line_scroll_y_range(table_row);
            let (caret_top, caret_bottom) = ed.caret_scroll_y_range();
            assert!(
                caret_top > row_top + px(400.0),
                "caret_scroll_y_range must reflect lower visual line ({:?}), not row top ({:?})",
                caret_top,
                row_top
            );
            assert!(caret_bottom - caret_top <= px(40.0));
            ed.scroll_to_cursor();
            assert!(
                (ed.scroll.target_scroll_top - scroll_before).abs() <= px(1.0),
                "scroll_to_cursor while caret is visible in lower cell must stay put, got {:?}",
                ed.scroll.target_scroll_top
            );
        });
    });

    // 4. Tall soft-wrapped prose paragraph: scroll_to_cursor at EOF keeps bottom visible.
    let long_para = "word ".repeat(900);
    let (para_ed, para_cx) = cx.add_window_view(|_, cx| {
        let mut ed = super::Editor::new_with_buffer(TextBuffer::from_str(&long_para, None), cx);
        ed.render_mode = super::RenderMode::LivePreview;
        ed.has_explicit_render_mode = true;
        ed
    });
    para_cx.simulate_resize(size(px(600.0), px(400.0)));
    para_cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        para_ed.update(cx, |ed, _| {
            let end_col = ed.buffer().line_len(SourceLine::new(0));
            ed.buffer_mut()
                .set_cursor(Position::new(SourceLine::new(0), end_col));
            ed.scroll_to_cursor();
            let (caret_top, caret_bottom) = ed.caret_scroll_y_range();
            let target = ed.scroll.target_scroll_top;
            let vp_h = ed.viewport_height();
            assert!(
                caret_top >= target && caret_bottom <= target + vp_h + px(1.0),
                "EOF caret ({:?}..{:?}) must stay inside target viewport ({:?}..{:?})",
                caret_top,
                caret_bottom,
                target,
                target + vp_h
            );
        });
    });
}

#[gpui::test]
fn ime_typing_and_backspace_in_tall_table_cell_do_not_jump_viewport(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use gpui::{EntityInputHandler as _, px, size};

    cx.update(|cx| {
        let config = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    let long_cell = format!("b{}", "a".repeat(3800));
    let doc = format!(
        "# Title\n\nIntro\n\n| 列 1 | 列 2 |\n| --- | --- |\n| a \\|| {long_cell} |\n\n> quote 1\n>\n> quote 2\n"
    );
    let table_row = SourceLine::new(6);

    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut ed = super::Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.render_mode = super::RenderMode::LivePreview;
        ed.has_explicit_render_mode = true;
        ed
    });
    cx.simulate_resize(size(px(800.0), px(600.0)));

    // Position caret at the end of column 1 (`a \|`) and scroll so column 1 sits near
    // the top of the viewport (comfortably visible, > 60px below top edge, with plenty
    // of tall table row below and before max_scroll).
    let scroll_before = cx.update(|window, cx| {
        let col1_end = editor.update(cx, |ed, cx| {
            let layout = ed.layout_snapshot();
            let row = layout.parsed_lines.row(table_row.index()).unwrap();
            let crate::markdown::BlockKind::Table { cells, .. } = &row.kind else {
                panic!("expected table row");
            };
            let end_col = cells[0].col_range.1;
            ed.buffer_mut().set_cursor(Position::new(table_row, end_col));
            window.focus(&ed.focus_handle, cx);
            end_col
        });
        assert!(col1_end > 0);
        window.refresh();
        window.draw(cx).clear(cx);

        let scroll_before = editor.update(cx, |ed, _| {
            ed.prepare_viewport_layout();
            let (caret_top, _) = ed.caret_scroll_y_range();
            let max_scroll = ed.get_max_scroll_top();
            let start_scroll = (caret_top - px(80.0)).clamp(px(0.0), max_scroll);
            assert!(
                max_scroll - start_scroll > px(50.0),
                "start_scroll ({start_scroll:?}) must sit above max_scroll ({max_scroll:?}) to detect bottom-jump"
            );
            ed.scroll.set_direct(start_scroll, max_scroll);
            ed.prepare_viewport_layout();
            ed.scroll.current_scroll_top
        });
        window.refresh();
        window.draw(cx).clear(cx);
        scroll_before
    });

    // 1. IME preedit inside column 1 -> paint -> scroll must NOT jump to bottom.
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "ba", Some(2..2), window, cx);
        });
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |ed, _| {
            assert!(
                (ed.scroll.current_scroll_top - scroll_before).abs() <= px(1.0),
                "IME preedit jumped scroll from {:?} to {:?}",
                scroll_before,
                ed.scroll.current_scroll_top
            );
            assert!(
                (ed.scroll.target_scroll_top - scroll_before).abs() <= px(1.0),
                "IME preedit jumped target scroll from {:?} to {:?}",
                scroll_before,
                ed.scroll.target_scroll_top
            );
        });
    });

    // 2. Commit 2 characters -> paint -> scroll must stay put.
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.replace_text_in_range(None, "哈哈", window, cx);
        });
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |ed, _| {
            assert!(
                (ed.scroll.current_scroll_top - scroll_before).abs() <= px(1.0),
                "IME commit jumped scroll from {:?} to {:?}",
                scroll_before,
                ed.scroll.current_scroll_top
            );
        });
    });

    // 3. Delete both characters with Backspace -> paint -> scroll must stay put.
    for step in 1..=2 {
        cx.update(|window, cx| {
            editor.update(cx, |ed, cx| {
                ed.perform_edit(cx, |this| {
                    let mut live = crate::markdown::LiveBuffer::new(&mut this.buffer);
                    if !live.table_backspace() {
                        live.backspace();
                    }
                });
            });
            window.refresh();
            window.draw(cx).clear(cx);
            editor.update(cx, |ed, _| {
                assert!(
                    (ed.scroll.current_scroll_top - scroll_before).abs() <= px(1.0),
                    "Backspace #{step} jumped scroll from {:?} to {:?}",
                    scroll_before,
                    ed.scroll.current_scroll_top
                );
                assert!(
                    (ed.scroll.target_scroll_top - scroll_before).abs() <= px(1.0),
                    "Backspace #{step} jumped target scroll from {:?} to {:?}",
                    scroll_before,
                    ed.scroll.target_scroll_top
                );
            });
        });
    }
}

#[gpui::test]
fn test_blockquote_up_arrow_skips_collapsed_separator_without_phantom_line(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use gpui::{Bounds, point, px, size};

    for doc in ["> aa\n>\n> bb", "> aa\n> \n> bb"] {
        let (editor, cx) = cx.add_window_view(|_window, cx| {
            super::Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx)
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            editor.update(cx, |ed, cx| {
                ed.viewport_bounds = Bounds {
                    origin: point(px(0.0), px(0.0)),
                    size: size(px(800.0), px(600.0)),
                };
                window.focus(&ed.focus_handle, cx);
                ed.buffer_mut()
                    .set_cursor(Position::new(SourceLine::new(2), 4));
                ed.invalidate_layout_cache();

                let before = ed.layout_snapshot();
                assert_eq!(
                    before.metrics.height(1).unwrap(),
                    px(0.0),
                    "separator line must be collapsed before Up Arrow ({doc:?})"
                );
                let total_before = before.metrics.total_height();

                ed.navigate_vertical(true, false, window, cx);

                assert_eq!(
                    ed.buffer().cursor_pos().line,
                    SourceLine::new(0),
                    "Up Arrow from `> bb` must land directly on `> aa`, skipping separator ({doc:?})"
                );
                let after = ed.layout_snapshot();
                assert_eq!(
                    after.metrics.height(1).unwrap(),
                    px(0.0),
                    "separator line must remain 0px with no phantom expansion ({doc:?})"
                );
                assert_eq!(
                    after.metrics.total_height(),
                    total_before,
                    "total height must not jump when navigating across quote paragraphs ({doc:?})"
                );

                ed.navigate_vertical(false, false, window, cx);
                assert_eq!(
                    ed.buffer().cursor_pos().line,
                    SourceLine::new(2),
                    "Down Arrow from `> aa` must land directly on `> bb`, skipping separator ({doc:?})"
                );
                assert_eq!(
                    ed.layout_snapshot().metrics.height(1).unwrap(),
                    px(0.0),
                    "separator line must remain 0px after Down Arrow ({doc:?})"
                );
            });
        });
    }
}

#[gpui::test]
fn inline_math_atoms_wrap_atomically_and_render_at_consistent_scale(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::shaping::{collect_math_runs, math_paints_for_row, math_render_size};
    use crate::markdown::MarkdownScanner;
    use crate::theme::ThemeManager;
    use gpui::{point, px};

    let config = AppConfig::default();
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let paragraph = "例如，若浮点乘法占某程序总耗时的 40% （$p = 0.4$），即便投入大量芯片面积把乘法器加速 10 倍，整体加速比也仅为 $1/(0.6 + 0.04) \\approx 1.56$ 倍；哪怕把乘法耗时彻底压缩为 0，整体最多只能提速 $1/0.6 \\approx 1.67$ 倍。";
    let doc = format!("{paragraph}\n\nNext line\n");
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(2), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            let line = SourceLine::new(0);
            let painted = ed
                .painted_line_geometry(line, false)
                .expect("painted geometry for inline math paragraph");
            let wrapped = painted
                .wrapped_line
                .as_ref()
                .expect("wrapped line for inline math paragraph");

            let parsed = MarkdownScanner::scan_source(&[paragraph.to_string()]);
            let spans = &parsed[0].spans;
            let math_runs = collect_math_runs(spans, false, 0, false, false);
            assert_eq!(math_runs.len(), 3);

            let font_size = px(ed.font_size);
            let line_height = painted.line_height;
            let row_metrics = crate::editor::shaping::WrappedRowMetrics::compute(
                wrapped,
                line_height,
                &math_runs,
                font_size,
                false,
            );
            let paints = math_paints_for_row(
                &math_runs,
                wrapped,
                &row_metrics,
                painted.text_bounds.origin,
                painted.text_bounds.size.width,
                gpui::TextAlign::Left,
                font_size,
                gpui::black(),
                false,
            );
            assert_eq!(paints.len(), 3);

            // 1. Every inline formula reserves its exact scaled width and paints unshrunk,
            //    never splitting across visual rows.
            for ((math, range), paint) in math_runs.iter().zip(paints.iter()) {
                let expected = math_render_size(&math.rendered, font_size);
                let start_x = wrapped.unwrapped_layout.x_for_index(range.start);
                let end_x = wrapped.unwrapped_layout.x_for_index(range.end);
                assert!(
                    (f32::from(end_x - start_x) - f32::from(expected.width)).abs() < 0.05,
                    "reserved width mismatch for {}: got {:?}, expected {:?}",
                    math.tex,
                    end_x - start_x,
                    expected.width
                );
                assert_eq!(paint.bounds.size, expected);

                let start_pos = wrapped
                    .span_start_position_for_index(range.start, line_height)
                    .expect("start pos");
                let end_pos = wrapped
                    .position_for_index(range.end, line_height)
                    .expect("end pos");
                assert_eq!(
                    start_pos.y, end_pos.y,
                    "inline formula `{}` must never split across wrapped rows",
                    math.tex
                );
            }

            // 2. Narrow the wrap width right before the 2nd formula (`1/(0.6 + 0.04) \approx 1.56`)
            //    so it must wrap as an atomic block to row 1 at x = 0 with no leading blank gap.
            let second_range = &math_runs[1].1;
            let second_start_x = wrapped.unwrapped_layout.x_for_index(second_range.start);
            let second_end_x = wrapped.unwrapped_layout.x_for_index(second_range.end);
            let tight_wrap = second_start_x + (second_end_x - second_start_x) * 0.5;
            let scx = crate::editor::shaping::LineShapingContext::new(
                &crate::theme::DEFAULT_THEME,
                None,
                false,
                false,
                0,
            );
            let tight_lines = crate::editor::shaping::shape_spans_with_atoms(
                spans,
                scx,
                None,
                font_size,
                Some(tight_wrap),
                window.text_system(),
                &window.text_style(),
            )
            .expect("tight shaping");
            let tight_wrapped = &tight_lines[0];

            let wrapped_start = tight_wrapped
                .span_start_position_for_index(second_range.start, line_height)
                .unwrap();
            let wrapped_end = tight_wrapped
                .position_for_index(second_range.end, line_height)
                .unwrap();
            assert_eq!(wrapped_start.y, line_height);
            assert_eq!(wrapped_end.y, line_height);
            assert_eq!(
                wrapped_start.x,
                px(0.0),
                "wrapped inline formula must start flush-left without leading gap"
            );
            assert!(
                (f32::from(wrapped_end.x)
                    - f32::from(math_render_size(&math_runs[1].0.rendered, font_size).width))
                .abs()
                    < 0.05
            );

            let tight_metrics = crate::editor::shaping::WrappedRowMetrics::compute(
                tight_wrapped,
                line_height,
                &math_runs,
                font_size,
                false,
            );
            let tight_paints = math_paints_for_row(
                &math_runs,
                tight_wrapped,
                &tight_metrics,
                point(px(0.0), px(0.0)),
                tight_wrap,
                gpui::TextAlign::Left,
                font_size,
                gpui::black(),
                false,
            );
            assert_eq!(tight_paints[1].bounds.origin.x, px(0.0));
            assert!(tight_paints[1].bounds.origin.y >= line_height);
            assert_eq!(
                tight_paints[1].bounds.size,
                math_render_size(&math_runs[1].0.rendered, font_size)
            );
        });
    });
}

#[gpui::test]
fn table_inline_styles_click_and_link_hit_testing_match_painted_geometry(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::shaping::{
        TableLayoutInfo, calculate_table_cell_col_from_point,
        raw_col_to_visible_byte_with_selection,
    };
    use crate::markdown::BlockKind;
    use crate::theme::{DEFAULT_THEME, ThemeManager};
    use gpui::{point, px, size};

    let config = AppConfig::default();
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let doc = concat!(
        "Intro\n",
        "| 左列 | 中列 | 右列 |\n",
        "| :--- | :---: | ---: |\n",
        "| **bold** plain | 前缀 **加粗内容** 与 *斜体内容* 和 `code` 以及 [链接文字](https://example.org) 用来触发多行换行对齐验证 | **right** end |\n",
    );
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.simulate_resize(size(px(720.0), px(500.0)));
    cx.run_until_parked();

    let row3 = SourceLine::new(3);
    let cells = editor.read_with(cx, |ed, _| {
        let layout = ed.layout_snapshot();
        let parsed = layout.parsed_lines.row(row3.index()).unwrap();
        match &parsed.kind {
            BlockKind::Table { cells, .. } => cells.clone(),
            other => panic!("expected table row, got {other:?}"),
        }
    });

    // Helper: click screen coordinate of a known raw column inside a painted cell and assert exact round-trip.
    let assert_click_col = |ed: &Editor,
                            window: &mut gpui::Window,
                            cell_idx: usize,
                            is_disclosure_cell: bool,
                            raw_col: usize| {
        let cell = &cells[cell_idx];
        let painted = ed
            .painted_cell_geometry(row3, cell_idx, is_disclosure_cell)
            .expect("painted cell geometry");
        let wl = painted.wrapped_line.as_deref().expect("wrapped cell line");
        let vis_byte = raw_col_to_visible_byte_with_selection(
            raw_col,
            &cell.spans,
            painted.is_disclosure_cell,
            painted.disclosure_col,
            false,
            painted.is_selection_disclosure,
        );
        let (pt, row_h) = painted
            .row_metrics
            .aligned_position_for_index(
                wl,
                vis_byte,
                painted.origin,
                painted.text_bounds.size.width,
                painted.text_align,
            )
            .expect("aligned position for byte");
        let click = point(pt.x + px(0.5), pt.y + row_h * 0.5);
        let hit = ed.find_pos_for_mouse_point(click, window);
        assert_eq!(
            hit,
            Position::new(row3, raw_col),
            "cell {cell_idx} (disclosure={is_disclosure_cell}) click at {click:?} missed col {raw_col}"
        );
    };

    // 1. Inactive row: markers (`**`, `*`, `` ` ``, `[...]`) are collapsed on screen.
    //    Clicking glyphs in cell 0 (`plain`), wrapped centered cell 1, and right-aligned cell 2
    //    must match the collapsed painted layout instead of expanding `col_range.0`.
    let c0_plain_o = cells[0].col_range.0 + "**bold** pl".chars().count();
    let c1_after_bold = cells[1].col_range.0 + "前缀 **加粗内容** 与 *斜".chars().count();
    let c1_link_mid = cells[1].col_range.0
        + "前缀 **加粗内容** 与 *斜体内容* 和 `code` 以及 [链"
            .chars()
            .count();
    let c2_end_n = cells[2].col_range.0 + "**right** en".chars().count();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            assert_click_col(ed, window, 0, false, c0_plain_o);
            assert_click_col(ed, window, 1, false, c1_after_bold);
            assert_click_col(ed, window, 1, false, c1_link_mid);
            assert_click_col(ed, window, 2, false, c2_end_n);

            // Hovering the centered wrapped link hits; hovering flush-left empty margin does not.
            let c1 = ed
                .painted_cell_geometry(row3, 1, false)
                .expect("cell 1 painted");
            let wl1 = c1.wrapped_line.as_deref().unwrap();
            assert!(
                c1.row_metrics.row_count() >= 2,
                "cell 1 must wrap across multiple rows to test per-row alignment"
            );
            let link_byte = raw_col_to_visible_byte_with_selection(
                c1_link_mid,
                &cells[1].spans,
                false,
                0,
                false,
                false,
            );
            let (link_pt, link_row_h) = c1
                .row_metrics
                .aligned_position_for_index(
                    wl1,
                    link_byte,
                    c1.origin,
                    c1.text_bounds.size.width,
                    c1.text_align,
                )
                .unwrap();
            let hovered = ed
                .get_link_at_point(
                    point(link_pt.x + px(2.0), link_pt.y + link_row_h * 0.5),
                    window,
                )
                .expect("link in wrapped centered table cell must hover");
            assert_eq!(hovered.url, "https://example.org");
            let link_row = c1.row_metrics.row_for_byte(link_byte).unwrap();
            let link_row_ox = c1.row_metrics.row_origin_x(
                c1.origin.x,
                c1.text_bounds.size.width,
                link_row,
                c1.text_align,
            );
            if link_row_ox > c1.origin.x + px(6.0) {
                assert!(
                    ed.get_link_at_point(
                        point(c1.origin.x + px(1.0), link_pt.y + link_row_h * 0.5),
                        window
                    )
                    .is_none(),
                    "empty left gutter of centered wrapped row must not trigger link hover"
                );
            }

            // Fallback helper honors `is_disclosure_line = false` (does not expand `**bold**`).
            let vp = ed.viewport_bounds_val();
            let row_bounds = ed.line_screen_bounds(row3, vp);
            let c0 = ed.painted_cell_geometry(row3, 0, false).unwrap();
            let wl0 = c0.wrapped_line.as_deref().unwrap();
            let vis_plain_o = raw_col_to_visible_byte_with_selection(
                c0_plain_o,
                &cells[0].spans,
                false,
                0,
                false,
                false,
            );
            let (plain_pt, plain_row_h) = c0
                .row_metrics
                .aligned_position_for_index(
                    wl0,
                    vis_plain_o,
                    c0.origin,
                    c0.text_bounds.size.width,
                    c0.text_align,
                )
                .unwrap();
            let table_info = TableLayoutInfo {
                row_w: row_bounds.size.width,
                row_h: row_bounds.size.height,
                cells: &cells,
                alignments: &[
                    crate::markdown::TableAlignment::Left,
                    crate::markdown::TableAlignment::Center,
                    crate::markdown::TableAlignment::Right,
                ],
                is_header: false,
                is_last_row: true,
                quote_top_padding: px(0.0),
                quote_bottom_padding: px(0.0),
                base_font_size: ed.font_size,
                line_height: ed.line_height,
                is_disclosure_line: false,
                disclosure_col: 0,
                is_selection_disclosure: false,
                ime_preedit_cols: None,
                hovered_link_range: None,
            };
            let rel_click = point(
                plain_pt.x + px(0.5) - row_bounds.origin.x,
                plain_pt.y + plain_row_h * 0.5 - row_bounds.origin.y,
            );
            assert_eq!(
                calculate_table_cell_col_from_point(rel_click, table_info, &DEFAULT_THEME, window),
                c0_plain_o
            );
        });
    });

    // 2. Active row with cursor inside cell 0's `plain` (so `**bold**` stays collapsed)
    //    AND cursor inside cell 1's `**加粗内容**` (so only that group is disclosed).
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer_mut().set_cursor(Position::new(row3, c0_plain_o));
        });
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |ed, _| {
            let c0_bold_l = cells[0].col_range.0 + "**bo".chars().count();
            assert_click_col(ed, window, 0, true, c0_bold_l);
            // Keyboard nav X matches painted cell X.
            let c0 = ed.painted_cell_geometry(row3, 0, true).unwrap();
            let vp = ed.viewport_bounds_val();
            let container_x =
                vp.origin.x + (vp.size.width - ed.content_width(vp.size.width)).max(px(0.0)) / 2.0;
            let expected_x = c0
                .row_metrics
                .aligned_position_for_index(
                    c0.wrapped_line.as_deref().unwrap(),
                    raw_col_to_visible_byte_with_selection(
                        c0_plain_o,
                        &cells[0].spans,
                        true,
                        c0_plain_o,
                        false,
                        false,
                    ),
                    c0.origin,
                    c0.text_bounds.size.width,
                    c0.text_align,
                )
                .unwrap()
                .0
                .x
                - container_x;
            assert!(
                (f32::from(ed.get_pixel_x_for_col(Position::new(row3, c0_plain_o), window))
                    - f32::from(expected_x))
                .abs()
                    < 0.5
            );
        });
    });

    let c1_in_bold = cells[1].col_range.0 + "前缀 **加".chars().count();
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            ed.buffer_mut().set_cursor(Position::new(row3, c1_in_bold));
        });
        window.refresh();
        window.draw(cx).clear(cx);
        editor.update(cx, |ed, _| {
            assert_click_col(ed, window, 1, true, c1_after_bold);
            assert_click_col(ed, window, 1, true, c1_link_mid);
        });
    });
}

#[gpui::test]
fn html_breaks_preserve_table_rows_and_source_offsets(cx: &mut gpui::TestAppContext) {
    use crate::buffer::TextBuffer;
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::shaping::runs::{
        raw_col_to_visible_byte_with_selection, visible_byte_to_raw_col_with_selection,
    };
    use crate::markdown::BlockKind;
    use crate::theme::ThemeManager;

    let config = AppConfig::default();
    cx.update(|cx| {
        cx.set_global(ThemeManager::from_config(&config));
        cx.set_global(config);
    });
    let doc = "Top\n| A | B |\n| --- | ---: |\n| 甲<br>乙<br />丙 | one<br><br>two |\n";
    let (editor, cx) =
        cx.add_window_view(|_, cx| Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx));
    cx.run_until_parked();
    editor.read_with(cx, |ed, _| {
        let line = SourceLine::new(3);
        let layout = ed.layout_snapshot();
        let parsed = layout.parsed_lines.row(line.index()).unwrap();
        let BlockKind::Table { cells, .. } = &parsed.kind else {
            panic!("expected table");
        };
        for (idx, last) in ["丙", "two"].into_iter().enumerate() {
            let painted = ed.painted_cell_geometry(line, idx, false).unwrap();
            let wrapped = painted.wrapped_line.as_deref().unwrap();
            let rows = painted.row_metrics.rows();
            assert_eq!(rows.len(), 3);
            assert_eq!(&wrapped.text[rows[2].byte_start..], last);
            let (prefix, _) = parsed.raw_text.split_once(last).unwrap();
            let raw_col = prefix.chars().count();
            let total = parsed.raw_text.chars().count();
            let spans = &cells[idx].spans;
            let byte =
                raw_col_to_visible_byte_with_selection(raw_col, spans, false, 0, false, false);
            assert_eq!(byte, rows[2].byte_start);
            assert_eq!(
                visible_byte_to_raw_col_with_selection(byte, spans, false, 0, false, total, false),
                raw_col
            );
        }
    });

    // Disabling soft wrap must not disable explicit breaks in prose.
    cx.update(|window, _| {
        use crate::editor::shaping::{LineShapingContext, shape_spans_with_atoms};
        let spans = crate::markdown::parse_inline_spans("first<br>second", 0);
        let scx = LineShapingContext::new(&crate::theme::DEFAULT_THEME, None, false, false, 0);
        let lines = shape_spans_with_atoms(
            &spans,
            scx,
            None,
            px(15.0),
            None,
            window.text_system(),
            &window.text_style(),
        )
        .unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].wrap_boundaries().len(), 1);
    });
}

#[gpui::test]
fn table_inline_math_aligns_per_row_and_matches_baseline_without_overlap(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::shaping::{
        collect_math_runs, math_paints_for_row, table_cell_font_metrics_for,
    };
    use crate::markdown::BlockKind;
    use crate::theme::ThemeManager;
    use gpui::{px, size};

    let config = AppConfig::default();
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let doc = concat!(
        "Top\n",
        "| 左列 | 中列 | 右列 |\n",
        "| :--- | :---: | ---: |\n",
        "| 值 $x^2$ 与 $x_i$ 及 $\\frac{1}{2}$ | 这里有一段比较长的居中文本用来触发自动换行并在后续行展示公式 $\\frac{a+b}{c+d}$ 与 $p = 0.4$ 结尾。 | 结果 $\\frac{\\sum_{i=1}^n x_i^2}{\\prod_{j=1}^m y_j}$ |\n",
    );
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.simulate_resize(size(px(720.0), px(500.0)));
    cx.run_until_parked();

    let row3 = SourceLine::new(3);
    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            let layout = ed.layout_snapshot();
            let parsed = layout.parsed_lines.row(row3.index()).unwrap();
            let BlockKind::Table { cells, .. } = &parsed.kind else {
                panic!("expected table row");
            };
            let (cell_font_size, base_cell_lh) =
                table_cell_font_metrics_for(false, ed.font_size, ed.line_height);

            for (c_idx, cell) in cells.iter().enumerate() {
                let painted = ed
                    .painted_cell_geometry(row3, c_idx, false)
                    .expect("painted table cell");
                let wl = painted.wrapped_line.as_deref().unwrap();
                let math_runs = collect_math_runs(&cell.spans, false, 0, false, false);
                assert!(!math_runs.is_empty());

                // Visual rows never overlap vertically.
                let rows = painted.row_metrics.rows();
                for pair in rows.windows(2) {
                    assert!(
                        f32::from(pair[0].y_offset + pair[0].height - pair[1].y_offset).abs() < 0.01
                    );
                }

                let paints = math_paints_for_row(
                    &math_runs,
                    wl,
                    &painted.row_metrics,
                    painted.origin,
                    painted.text_bounds.size.width,
                    painted.text_align,
                    cell_font_size,
                    gpui::black(),
                    false,
                );
                assert_eq!(paints.len(), math_runs.len());

                for ((math, range), paint) in math_runs.iter().zip(paints.iter()) {
                    let row = painted.row_metrics.row_for_byte(range.start).unwrap();
                    let scale = f32::from(cell_font_size) * crate::math::MATH_SCALE / 1000.0;
                    let math_ascent = px(math.rendered.ascent_milli_em as f32 * scale)
                        .min(paint.bounds.size.height);
                    let expected_baseline =
                        painted.origin.y + row.y_offset + row.baseline_offset_y;
                    let actual_baseline = paint.bounds.origin.y + math_ascent;
                    assert!(
                        (f32::from(actual_baseline) - f32::from(expected_baseline)).abs() < 0.05,
                        "cell {c_idx} formula `{}` baseline mismatch: got {actual_baseline:?}, expected {expected_baseline:?}",
                        math.tex
                    );
                    assert!(
                        paint.bounds.origin.y >= painted.origin.y + row.y_offset - px(0.05)
                            && paint.bounds.bottom()
                                <= painted.origin.y + row.y_offset + row.height + px(0.05),
                        "cell {c_idx} formula `{}` overflows its visual row",
                        math.tex
                    );

                    // Verify per-row horizontal alignment matches the visual row, not unwrapped width.
                    let expected_row_ox = painted.row_metrics.row_origin_x(
                        painted.origin.x,
                        painted.text_bounds.size.width,
                        row,
                        painted.text_align,
                    );
                    let expected_x =
                        expected_row_ox + wl.unwrapped_layout.x_for_index(range.start) - row.x_start;
                    assert!(
                        (f32::from(paint.bounds.origin.x) - f32::from(expected_x)).abs() < 0.05,
                        "cell {c_idx} formula `{}` x mismatch: got {:?}, expected {expected_x:?}",
                        math.tex,
                        paint.bounds.origin.x
                    );
                }

                if c_idx == 1 {
                    assert!(rows.len() >= 2, "centered formula cell must wrap");
                    let formula_rows: Vec<_> = math_runs
                        .iter()
                        .map(|(_, r)| painted.row_metrics.row_for_byte(r.start).unwrap().row_idx)
                        .collect();
                    // Any wrapped row without math must keep base_cell_lh (no bloated uniform expansion).
                    for row in rows {
                        if !formula_rows.contains(&row.row_idx) {
                            assert_eq!(row.height, base_cell_lh);
                        }
                    }
                    // Centered wrapped row starts strictly right of cell left edge when narrower than cell.
                    let wrapped_formula_row = painted
                        .row_metrics
                        .row_for_byte(math_runs[0].1.start)
                        .unwrap();
                    if wrapped_formula_row.width < painted.text_bounds.size.width - px(4.0) {
                        assert!(
                            paints[0].bounds.origin.x
                                > painted.origin.x
                                    + wl.unwrapped_layout.x_for_index(math_runs[0].1.start)
                                    - wrapped_formula_row.x_start
                        );
                    }
                    // Clicking right half of a formula returns `group_range.1`.
                    let first_paint = &paints[0];
                    let right_half = gpui::point(
                        first_paint.bounds.right() - px(1.0),
                        first_paint.bounds.origin.y + first_paint.bounds.size.height * 0.5,
                    );
                    let hit = ed.find_pos_for_mouse_point(right_half, window);
                    let math_span = cell
                        .spans
                        .iter()
                        .find(|s| s.math.as_ref().is_some_and(|m| m.tex == math_runs[0].0.tex))
                        .unwrap();
                    assert_eq!(hit, Position::new(row3, math_span.group_range.1));
                }
            }

            // Unpainted fallback navigation on the centered wrapped formula cell must match
            // painted results (same `math_runs`, `WrappedRowMetrics`, and per-row alignment).
            let c1_pos = Position::new(row3, cells[1].col_range.1);
            let painted_goal_x = ed.get_pixel_x_for_col(c1_pos, window);
            let painted_v_info = ed.get_visual_line_info(c1_pos, window);
            let painted_col = ed.get_col_for_pixel_coords(row3, painted_goal_x, painted_v_info.0, window);
            ed.painted_lines.borrow_mut().clear();
            let fallback_goal_x = ed.get_pixel_x_for_col(c1_pos, window);
            let fallback_v_info = ed.get_visual_line_info(c1_pos, window);
            let fallback_col = ed.get_col_for_pixel_coords(row3, fallback_goal_x, fallback_v_info.0, window);
            assert_eq!(fallback_v_info, painted_v_info);
            assert!(
                (f32::from(fallback_goal_x) - f32::from(painted_goal_x)).abs() < 1.5,
                "fallback goal_x {fallback_goal_x:?} drifted from painted {painted_goal_x:?}"
            );
            assert_eq!(fallback_col, painted_col);
        });
    });
}

#[gpui::test]
fn wrapped_paragraph_tall_inline_math_expands_only_formula_row(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::shaping::{collect_math_runs, math_paints_for_row};
    use crate::markdown::MarkdownScanner;
    use crate::theme::ThemeManager;
    use gpui::{px, size};

    let config = AppConfig::default();
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let paragraph = r"Prefix text that wraps across several lines before showing the tall formula $\frac{\sum_{i=1}^n x_i^2}{\prod_{j=1}^m y_j}$ followed by more plain trailing words to keep wrapping on subsequent visual rows.";
    let doc = format!("{paragraph}\n\nAfter\n");
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(2), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.simulate_resize(size(px(360.0), px(500.0)));
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            let line = SourceLine::new(0);
            let painted = ed
                .painted_line_geometry(line, false)
                .expect("painted paragraph geometry");
            let wl = painted.wrapped_line.as_deref().unwrap();
            let parsed = MarkdownScanner::scan_source(&[paragraph.to_string()]);
            let math_runs = collect_math_runs(&parsed[0].spans, false, 0, false, false);
            assert_eq!(math_runs.len(), 1);
            let rows = painted.row_metrics.rows();
            assert!(rows.len() >= 3, "expected at least 3 wrapped rows");
            let formula_row_idx = painted
                .row_metrics
                .row_for_byte(math_runs[0].1.start)
                .unwrap()
                .row_idx;
            assert!(rows[formula_row_idx].height > painted.line_height);
            for row in rows {
                if row.row_idx != formula_row_idx {
                    assert_eq!(
                        row.height, painted.line_height,
                        "non-formula row {} must not inherit tall formula height",
                        row.row_idx
                    );
                }
            }
            let paints = math_paints_for_row(
                &math_runs,
                wl,
                &painted.row_metrics,
                painted.text_bounds.origin,
                painted.text_bounds.size.width,
                gpui::TextAlign::Left,
                px(ed.font_size),
                gpui::black(),
                false,
            );
            let row = &rows[formula_row_idx];
            assert!(
                paints[0].bounds.origin.y >= painted.text_bounds.origin.y + row.y_offset - px(0.05)
                    && paints[0].bounds.bottom()
                        <= painted.text_bounds.origin.y + row.y_offset + row.height + px(0.05)
            );

            // Unpainted fallback navigation on the row below the tall formula must still hit
            // that visual row rather than using uniform `line_height * visual_line_idx`.
            let after_row_idx = (formula_row_idx + 1).min(rows.len() - 1);
            let after_row = &rows[after_row_idx];
            let target_x = painted.text_bounds.origin.x + px(24.0);
            let expected_col = ed.find_pos_for_mouse_point(
                gpui::point(
                    target_x,
                    painted.text_bounds.origin.y + after_row.y_offset + after_row.height * 0.5,
                ),
                window,
            );
            ed.painted_lines.borrow_mut().clear();
            let fallback_col = ed.get_col_for_pixel_coords(line, px(24.0), after_row_idx, window);
            assert_eq!(fallback_col, expected_col.col);
        });
    });
}

#[test]
fn test_inline_and_list_image_layout_heights_and_resources() {
    use crate::editor::RenderMode;
    use crate::editor::geometry::{IMAGE_CARD_MARGIN_Y, IMAGE_SOURCE_GAP, resolve_line_text_spec};
    use crate::editor::layout::{LineLayoutContext, get_line_layout_height};
    use crate::editor::parsed_line_store::resources::Resource;
    use crate::editor::render::image::unique_image_element_id;

    let url_wide = "https://example.com/inline_wide_1600x800.png";
    let url_small = "https://example.com/inline_small_200x100.png";
    crate::http::mark_url_loaded_with_size(url_wide, Some((1600, 800)));
    crate::http::mark_url_loaded_with_size(url_small, Some((200, 100)));

    let lines = vec![
        format!("- ![alt2]({url_wide})"),
        format!("  - ![alt3]({url_wide})"),
        format!("- [ ] ![alt4]({url_small})"),
        format!("1. ![alt5]({url_small})"),
        format!("> ![alt6]({url_wide})"),
        format!("Inline ![alt7]({url_small}) in a sentence."),
        format!("- ![a]({url_small}) and ![b]({url_wide})"),
        format!("![alt10]({url_small})111"),
        format!("| cell ![t1]({url_small}) | ![t2]({url_wide}) |"),
        "| --- | --- |".to_string(),
    ];
    let parsed = MarkdownScanner::scan_source(&lines);
    let content_width = px(800.0);
    let card_margin = IMAGE_CARD_MARGIN_Y * 2.0;

    // Bullet list single image: marker_width = 22px -> available_w = 778px -> card_h = 389px
    let bullet_spec = resolve_line_text_spec(
        &parsed[0],
        RenderMode::LivePreview,
        content_width,
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &crate::theme::DEFAULT_THEME,
    );
    let expected_bullet_h = bullet_spec.padding_vertical
        + px(800.0 * f32::from(bullet_spec.available_width) / 1600.0)
        + card_margin;
    assert_eq!(
        get_line_layout_height(
            &lines,
            0,
            &parsed[0],
            LineLayoutContext::live_preview(content_width),
        ),
        expected_bullet_h
    );

    // Small image (200x100) stays at natural 100px height instead of stretching to 800px wide.
    let task_spec = resolve_line_text_spec(
        &parsed[2],
        RenderMode::LivePreview,
        content_width,
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &crate::theme::DEFAULT_THEME,
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            2,
            &parsed[2],
            LineLayoutContext::live_preview(content_width),
        ),
        task_spec.padding_vertical + px(100.0) + card_margin
    );

    // Blockquote standalone image uses effective_content_width (800 - 18 = 782 -> 391px height).
    let quote_spec = resolve_line_text_spec(
        &parsed[4],
        RenderMode::LivePreview,
        content_width,
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &crate::theme::DEFAULT_THEME,
    );
    assert_eq!(
        get_line_layout_height(
            &lines,
            4,
            &parsed[4],
            LineLayoutContext::live_preview(content_width),
        ),
        quote_spec.padding_vertical
            + quote_spec.quote_top_padding
            + quote_spec.quote_bottom_padding
            + px(800.0 * f32::from(quote_spec.available_width) / 1600.0)
            + card_margin
    );

    // Paragraph mixed flow: "Inline " (24px) + 100px image + 12px margin + " in a sentence." (24px) + 8px padding
    let h_para_collapsed = get_line_layout_height(
        &lines,
        5,
        &parsed[5],
        LineLayoutContext::live_preview(content_width),
    );
    assert_eq!(
        h_para_collapsed,
        px(8.0) + px(24.0) + px(100.0) + card_margin + px(24.0)
    );

    // Active paragraph expands to 1 source line + IMAGE_SOURCE_GAP + card
    let h_para_active = get_line_layout_height(
        &lines,
        5,
        &parsed[5],
        LineLayoutContext {
            is_active: true,
            ..LineLayoutContext::live_preview(content_width)
        },
    );
    assert_eq!(
        h_para_active,
        px(8.0) + px(24.0) + IMAGE_SOURCE_GAP + px(100.0) + card_margin
    );

    let imgs = crate::markdown::collect_inline_images(&parsed[6].spans);
    let two_image_height = get_line_layout_height(
        &lines,
        6,
        &parsed[6],
        LineLayoutContext {
            is_active: true,
            ..LineLayoutContext::live_preview(content_width)
        },
    );
    let two_image_spec = resolve_line_text_spec(
        &parsed[6],
        RenderMode::LivePreview,
        content_width,
        px(0.0),
        px(0.0),
        15.0,
        1.6,
        &crate::theme::DEFAULT_THEME,
    );
    let expanded_images = crate::editor::render::image::inline_image_cards_total_height(
        &imgs,
        None,
        two_image_spec.available_width,
        15.0,
    );
    let (text_lines, _) = crate::editor::shaping::measure_spans_block_height(
        &parsed[6].spans,
        crate::editor::shaping::LineShapingContext::new(
            &crate::theme::DEFAULT_THEME,
            None,
            false,
            true,
            0,
        ),
        None,
        gpui::font(crate::platform::platform_ui_font()),
        two_image_spec.font_size,
        two_image_spec.line_height,
        two_image_spec.available_width,
        true,
        None,
        false,
        None,
        None,
        None,
        0,
        &crate::theme::DEFAULT_THEME,
        None,
        None,
    );
    assert_eq!(text_lines, 2);
    assert_eq!(
        two_image_height,
        two_image_spec.padding_vertical
            + two_image_spec.line_height * (text_lines as f32)
            + expanded_images
    );

    // Two images on the same line must have distinct GPUI ElementIds.
    assert_eq!(imgs.len(), 2);
    assert_ne!(
        unique_image_element_id(6, imgs[0].group_range.0),
        unique_image_element_id(6, imgs[1].group_range.0)
    );

    // Trailing text after image: image card + 1 text line ("111").
    assert_eq!(
        get_line_layout_height(
            &lines,
            7,
            &parsed[7],
            LineLayoutContext::live_preview(content_width),
        ),
        px(8.0) + px(100.0) + card_margin + px(24.0)
    );

    // Table row with image in cell: collapsed vs disclosed tallest cell expands row height.
    let table_h_collapsed = get_line_layout_height(
        &lines,
        8,
        &parsed[8],
        LineLayoutContext::live_preview(content_width),
    );
    let cell1_col = lines[8].find("t2").unwrap();
    let table_h_disclosed = get_line_layout_height(
        &lines,
        8,
        &parsed[8],
        LineLayoutContext {
            is_active: true,
            cursor_col: cell1_col,
            ..LineLayoutContext::live_preview(content_width)
        },
    );
    assert!(table_h_collapsed > px(150.0));
    assert!(table_h_disclosed > table_h_collapsed);

    // Resource preloading/tracking collects image resources from list, paragraph, and table rows.
    let resources = Resource::collect(0, &parsed, None, None);
    assert!(resources.iter().any(|r| r.range == (0..1)));
    assert!(resources.iter().any(|r| r.range == (5..6)));
    assert!(resources.iter().any(|r| r.range == (6..7)));
    assert!(resources.iter().any(|r| r.range == (8..9)));
}

#[gpui::test]
fn test_mixed_flow_render_live_and_click_to_edit_gpui(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::theme::ThemeManager;
    use gpui::px;

    let config = AppConfig::default().with_theme("Dracula");
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    let url_a = "https://example.com/gpui_flow_a.png";
    let url_b = "https://example.com/gpui_flow_b.png";
    crate::http::mark_url_loaded_with_size(url_a, Some((200, 100)));
    crate::http::mark_url_loaded_with_size(url_b, Some((200, 80)));

    let doc = format!(
        "Start\n- ![alt2]({url_a})\nInline ![alt7]({url_a}) and ![alt9b]({url_b}) [link](https://example.org)\n| cell ![t1]({url_a}) | right |\n| --- | --- |"
    );
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, _| {
            // Line 1: `- ![alt2](url_a)` (inactive) -> painted_flow_segments has 1 Image segment.
            let line1_segs = ed
                .painted_flow_segments(SourceLine::new(1), None, false)
                .expect("bullet list image flow segments");
            assert_eq!(line1_segs.len(), 1);
            let crate::editor::geometry::PaintedFlowSegment::Image {
                bounds: card1_bounds,
                group_range: card1_group,
            } = &line1_segs[0]
            else {
                panic!("expected Image flow segment on bullet list line");
            };
            let click_card1 = gpui::point(
                card1_bounds.origin.x + px(20.0),
                card1_bounds.origin.y + card1_bounds.size.height * 0.5,
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_card1, window),
                Position::new(SourceLine::new(1), card1_group.1)
            );

            // Line 2: `Inline ![alt7](url_a) and ![alt9b](url_b) [link](https://example.org)`
            // Segments: Text("Inline "), Image(alt7), Text(" and "), Image(alt9b), Text(" [link](...)")
            let line2_segs = ed
                .painted_flow_segments(SourceLine::new(2), None, false)
                .expect("mixed paragraph flow segments");
            assert_eq!(line2_segs.len(), 5);

            // Clicking Image(alt9b) hits end of that image's group_range.
            let crate::editor::geometry::PaintedFlowSegment::Image {
                bounds: img_b_bounds,
                group_range: img_b_group,
            } = &line2_segs[3]
            else {
                panic!("expected 2nd image segment");
            };
            let click_img_b = gpui::point(
                img_b_bounds.origin.x + px(15.0),
                img_b_bounds.origin.y + img_b_bounds.size.height * 0.5,
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_img_b, window),
                Position::new(SourceLine::new(2), img_b_group.1)
            );

            // Clicking middle Text(" and ") lands inside " and ".
            let crate::editor::geometry::PaintedFlowSegment::Text {
                text_bounds: mid_bounds,
                ..
            } = &line2_segs[2]
            else {
                panic!("expected middle text segment");
            };
            let click_mid = gpui::point(
                mid_bounds.origin.x + px(8.0),
                mid_bounds.origin.y + mid_bounds.size.height * 0.5,
            );
            let mid_pos = ed.find_pos_for_mouse_point(click_mid, window);
            assert_eq!(mid_pos.line, SourceLine::new(2));
            assert!(
                mid_pos.col > 7 && mid_pos.col < img_b_group.0,
                "expected column inside ' and ', got {mid_pos:?}"
            );

            // Hovering link in trailing Text segment resolves HoveredLink.
            let crate::editor::geometry::PaintedFlowSegment::Text {
                text_bounds: tail_bounds,
                ..
            } = &line2_segs[4]
            else {
                panic!("expected trailing text segment");
            };
            let hover_link = gpui::point(
                tail_bounds.origin.x + px(10.0),
                tail_bounds.origin.y + tail_bounds.size.height * 0.5,
            );
            let hovered = ed
                .get_link_at_point(hover_link, window)
                .expect("link in trailing mixed-flow text segment should hover");
            assert_eq!(hovered.url, "https://example.org");

            // Line 3: Table cell 0 (`cell ![t1](url_a)`) -> painted_flow_segments has Text + Image.
            let cell_segs = ed
                .painted_flow_segments(SourceLine::new(3), Some(0), false)
                .expect("table cell 0 flow segments");
            assert_eq!(cell_segs.len(), 2);
            let crate::editor::geometry::PaintedFlowSegment::Image {
                bounds: cell_img_bounds,
                group_range: cell_img_group,
            } = &cell_segs[1]
            else {
                panic!("expected Image segment in table cell 0");
            };
            let click_cell_img = gpui::point(
                cell_img_bounds.origin.x + px(12.0),
                cell_img_bounds.origin.y + cell_img_bounds.size.height * 0.5,
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_cell_img, window),
                Position::new(SourceLine::new(3), cell_img_group.1)
            );
        });
    });
}

#[test]
fn test_compute_content_width_for_presets() {
    use crate::config::EditorWidth;
    use crate::editor::RenderMode;
    use crate::editor::shaping::compute_content_width_for;

    let vp = px(1920.0);
    let pad = crate::editor::layout::CONTENT_HORIZONTAL_PADDING;

    assert_eq!(
        compute_content_width_for(vp, RenderMode::LivePreview, EditorWidth::Narrow, 15.0),
        px(720.0) - pad
    );
    assert_eq!(
        compute_content_width_for(vp, RenderMode::LivePreview, EditorWidth::Standard, 15.0),
        px(860.0) - pad
    );
    assert_eq!(
        compute_content_width_for(vp, RenderMode::Source, EditorWidth::Standard, 15.0),
        px(960.0) - pad
    );
    assert_eq!(
        compute_content_width_for(vp, RenderMode::LivePreview, EditorWidth::Wide, 15.0),
        px(1160.0) - pad
    );
    assert_eq!(
        compute_content_width_for(vp, RenderMode::LivePreview, EditorWidth::Full, 15.0),
        vp - pad
    );

    // Zooming scales the centered container width proportionally with font_size / 15.0,
    // clamped by the available viewport width.
    assert_eq!(
        compute_content_width_for(vp, RenderMode::LivePreview, EditorWidth::Standard, 12.0),
        px((f32::from(px(860.0) - pad) * (12.0 / 15.0)).round())
    );
    assert_eq!(
        compute_content_width_for(vp, RenderMode::LivePreview, EditorWidth::Standard, 24.0),
        px((f32::from(px(860.0) - pad) * (24.0 / 15.0)).round())
    );
    assert_eq!(
        compute_content_width_for(
            px(1000.0),
            RenderMode::LivePreview,
            EditorWidth::Standard,
            24.0
        ),
        px(1000.0) - pad
    );
}

#[gpui::test]
fn test_ctrl_wheel_zooms_editor_font_size_without_scrolling(cx: &mut gpui::TestAppContext) {
    use gpui::{Bounds, Modifiers, Point, ScrollDelta, ScrollEvent, TouchPhase, point, px, size};

    cx.update(|cx| {
        cx.set_global(crate::config::AppConfig::default());
    });

    let content = (0..80)
        .map(|i| format!("Line {}", i))
        .collect::<Vec<_>>()
        .join("\n");

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&content, None), cx)
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.update(cx, |ed, cx| {
            ed.viewport_bounds = Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(800.0), px(400.0)),
            };
            assert_eq!(ed.font_size, 15.0);
            let initial_scroll = ed.scroll.target_scroll_top;

            // Ctrl + wheel up (Lines > 0) zooms in once without scrolling.
            let handled = ed.handle_scroll_wheel(
                &ScrollEvent {
                    delta: ScrollDelta::Lines(Point::new(0.0, 3.0)),
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                },
                cx,
            );
            assert!(handled);
            assert_eq!(ed.font_size, 16.0);
            assert_eq!(
                cx.global::<crate::config::AppConfig>().editor_font_size,
                16.0
            );
            assert_eq!(ed.scroll.target_scroll_top, initial_scroll);

            // Ctrl + wheel down (Lines < 0) zooms out once.
            let handled_down = ed.handle_scroll_wheel(
                &ScrollEvent {
                    delta: ScrollDelta::Lines(Point::new(0.0, -3.0)),
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                },
                cx,
            );
            assert!(handled_down);
            assert_eq!(ed.font_size, 15.0);

            // Sub-threshold pixel wheel deltas accumulate until crossing 24px.
            ed.handle_scroll_wheel(
                &ScrollEvent {
                    delta: ScrollDelta::Pixels(Point::new(px(0.0), px(12.0))),
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(ed.font_size, 15.0);
            ed.handle_scroll_wheel(
                &ScrollEvent {
                    delta: ScrollDelta::Pixels(Point::new(px(0.0), px(14.0))),
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(ed.font_size, 16.0);

            // Regular wheel without Ctrl scrolls normally and does not zoom.
            let handled_plain = ed.handle_scroll_wheel(
                &ScrollEvent {
                    delta: ScrollDelta::Lines(Point::new(0.0, -3.0)),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                },
                cx,
            );
            assert!(!handled_plain);
            assert_eq!(ed.font_size, 16.0);
            assert!(ed.scroll.target_scroll_top > initial_scroll);
        });
    });
}

#[gpui::test]
fn live_preview_pending_fence_and_empty_block_backspace_e2e(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use crate::editor::actions::*;
    use crate::markdown::BlockKind;
    use gpui::EntityInputHandler;

    cx.update(|cx| {
        let config = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    // 1. Mid-document typing ```rust -> Enter -> Undo -> Cursor leave (Down & Up) -> Mouse click.
    let initial = "before\n\n\n\nmiddle\n\n```python\nprint(1)\n```";
    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(TextBuffer::from_str(initial, None), cx)
    });
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_render_mode(super::RenderMode::LivePreview, cx);
            ed.buffer.set_cursor(Position::new(SourceLine::new(2), 0));
            window.focus(&ed.focus_handle, cx);
            for ch in ["`", "`", "`", "r", "u", "s", "t"] {
                ed.replace_text_in_range(None, ch, window, cx);
            }
            let layout = ed.layout_snapshot();
            assert_eq!(
                layout.parsed_lines.row(2).unwrap().kind,
                BlockKind::Paragraph
            );
            assert_eq!(
                layout.parsed_lines.row(4).unwrap().kind,
                BlockKind::Paragraph
            );
            assert!(matches!(
                layout.parsed_lines.row(6).unwrap().kind,
                BlockKind::CodeBlock {
                    is_fence_start: true
                }
            ));
        });
    });
    cx.run_until_parked();

    cx.dispatch_action(Newline);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(
                ed.buffer.to_string_normalized(),
                "before\n\n```rust\n\n```\n\nmiddle\n\n```python\nprint(1)\n```"
            );
            assert_eq!(ed.buffer.cursor_pos(), Position::new(SourceLine::new(3), 0));
        });
    });

    cx.dispatch_action(UndoAction);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(
                ed.buffer.to_string_normalized(),
                "before\n\n```rust\n\nmiddle\n\n```python\nprint(1)\n```"
            );
            assert_eq!(ed.buffer.pending_block_trigger(), Some(SourceLine::new(2)));
            let layout = ed.layout_snapshot();
            assert_eq!(
                layout.parsed_lines.row(4).unwrap().kind,
                BlockKind::Paragraph
            );
        });
    });

    // Cursor leaving downward auto-commits and remaps cursor onto `middle`.
    cx.dispatch_action(MoveDown);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(ed.buffer.pending_block_trigger(), None);
            assert_eq!(
                ed.buffer.to_string_normalized(),
                "before\n\n```rust\n\n```\n\nmiddle\n\n```python\nprint(1)\n```"
            );
            assert_eq!(ed.buffer.cursor_pos().line, SourceLine::new(6));
        });
    });

    // Empty code block Backspace preserves both BlankSeparators.
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            ed.buffer.set_cursor(Position::new(SourceLine::new(3), 0));
        });
    });
    cx.dispatch_action(Backspace);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(
                ed.buffer.to_string_normalized(),
                "before\n\n\n\nmiddle\n\n```python\nprint(1)\n```"
            );
            assert_eq!(ed.buffer.cursor_pos(), Position::new(SourceLine::new(2), 0));
        });
    });

    // Cursor leaving upward auto-commits and lands on `before`.
    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            for ch in ["`", "`", "`", "g", "o"] {
                ed.replace_text_in_range(None, ch, window, cx);
            }
            assert_eq!(ed.buffer.pending_block_trigger(), Some(SourceLine::new(2)));
        });
    });
    cx.dispatch_action(MoveUp);
    cx.update(|_window, cx| {
        editor.update(cx, |ed, _cx| {
            assert_eq!(ed.buffer.pending_block_trigger(), None);
            assert_eq!(
                ed.buffer.to_string_normalized(),
                "before\n\n```go\n\n```\n\nmiddle\n\n```python\nprint(1)\n```"
            );
            assert_eq!(ed.buffer.cursor_pos().line, SourceLine::new(0));
        });
    });
}

#[gpui::test]
fn live_preview_save_auto_commits_pending_fence_trigger(cx: &mut gpui::TestAppContext) {
    use crate::buffer::{Position, SourceLine, TextBuffer};
    use gpui::EntityInputHandler;

    cx.update(|cx| {
        let config = crate::config::AppConfig::default();
        cx.set_global(crate::theme::ThemeManager::from_config(&config));
        cx.set_global(config);
    });

    let temp_dir = std::env::temp_dir().join(format!(
        "inviscid_pending_fence_save_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let file_path = temp_dir.join("doc.md");
    std::fs::write(&file_path, "before\n\n\n\nafter").unwrap();

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(
            TextBuffer::from_str("before\n\n\n\nafter", Some(file_path.clone())),
            cx,
        )
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            ed.set_render_mode(super::RenderMode::LivePreview, cx);
            ed.buffer.set_cursor(Position::new(SourceLine::new(2), 0));
            window.focus(&ed.focus_handle, cx);
            for ch in ["`", "`", "`", "r", "u", "s", "t"] {
                ed.replace_text_in_range(None, ch, window, cx);
            }
            assert_eq!(ed.buffer.pending_block_trigger(), Some(SourceLine::new(2)));
            let save_task = ed.save_file_async(cx).expect("save should succeed");
            cx.spawn(async move |_this, _cx| {
                save_task.await.unwrap();
            })
            .detach();
        })
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        editor.read_with(cx, |ed, _| {
            assert_eq!(ed.buffer.pending_block_trigger(), None);
            assert_eq!(
                ed.buffer.to_string_normalized(),
                "before\n\n```rust\n\n```\n\nafter"
            );
            assert_eq!(ed.buffer.cursor_pos(), Position::new(SourceLine::new(2), 7));
        });
    });
    let on_disk = std::fs::read_to_string(&file_path).unwrap();
    assert_eq!(on_disk, "before\n\n```rust\n\n```\n\nafter");
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[gpui::test]
fn test_scroll_to_line_top_converges_across_unmeasured_lazy_lines(cx: &mut gpui::TestAppContext) {
    // Build a long document with tall intermediate blocks between top and target heading so
    // initial estimated layout differs significantly from measured heights along the flight path.
    let mut lines = vec!["# Top".to_string(), "intro".to_string()];
    for i in 0..300 {
        if i % 10 == 0 {
            lines.push("word ".repeat(60));
        } else {
            lines.push(format!("line {i}"));
        }
    }
    let target_line = SourceLine::new(lines.len());
    lines.push("## Target Heading".to_string());
    for i in 0..60 {
        lines.push(format!("after target {i}"));
    }
    let text = lines.join("\n");

    let (editor, cx) = cx.add_window_view(|_window, cx| {
        super::Editor::new_with_buffer(crate::buffer::TextBuffer::from_str(&text, None), cx)
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let initial_cursor = editor.read_with(cx, |ed, _| ed.cursor_pos());
    editor.update(cx, |ed, cx| {
        assert!(ed.layout_snapshot().metrics.unmeasured_count() > 100);
        ed.scroll_to_line_top(target_line, cx);
        assert!(ed.scroll.is_animating());
        assert!(ed.is_programmatic_viewport_scroll());
    });

    // Step through intermediate points of the animation while drawing so lazy lines in view
    // get measured mid-flight and `sync_pending_scroll_target` keeps the target locked.
    for frac in [0.25_f32, 0.5, 0.75, 1.0] {
        let elapsed = editor.read_with(cx, |ed, _| ed.scroll.anim_duration.mul_f32(frac));
        editor.update(cx, |ed, cx| {
            ed.scroll.step_interpolation_with_elapsed(elapsed);
            ed.prepare_viewport_layout();
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    // Settle any final micro-retarget if a late measurement occurred on arrival.
    for _ in 0..3 {
        let animating = editor.read_with(cx, |ed, _| ed.scroll.is_animating());
        if !animating {
            break;
        }
        let dur = editor.read_with(cx, |ed, _| ed.scroll.anim_duration);
        editor.update(cx, |ed, cx| {
            ed.scroll.step_interpolation_with_elapsed(dur);
            ed.prepare_viewport_layout();
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    editor.read_with(cx, |ed, _| {
        assert!(!ed.scroll.is_animating());
        assert_eq!(ed.cursor_pos(), initial_cursor);
        let (line_top, _) = ed.line_scroll_y_range(target_line);
        let expected = line_top - super::line_metrics::DOCUMENT_TOP_PADDING;
        assert!(
            (ed.scroll.current_scroll_top - expected).abs() <= px(0.5),
            "expected scroll_top {:?} aligned to target line top {:?}, got {:?}",
            expected,
            line_top,
            ed.scroll.current_scroll_top
        );
    });
}

#[gpui::test]
fn soft_wrap_boundary_positions_caret_ime_and_navigation_on_next_row(
    cx: &mut gpui::TestAppContext,
) {
    use crate::buffer::{Position, TextBuffer};
    use crate::config::AppConfig;
    use crate::editor::Editor;
    use crate::editor::shaping::collect_math_runs;
    use crate::markdown::{BlockKind, MarkdownScanner};
    use crate::theme::ThemeManager;
    use gpui::{EntityInputHandler, TextAlign, point, px, size};

    let config = AppConfig::default();
    let theme_manager = ThemeManager::from_config(&config);
    cx.update(|cx| {
        cx.set_global(theme_manager);
        cx.set_global(config);
    });

    // Case A: plain soft-wrapped prose — caret, IME (cached & unpainted), click, and
    // ArrowDown/ArrowUp at goal_x = 0 must all attribute the wrap boundary to row 1.
    let prose = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
    let doc = format!("{prose}\nAfter\n");
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(0), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx.simulate_resize(size(px(300.0), px(500.0)));
    cx.run_until_parked();

    cx.update(|window, cx| {
        editor.update(cx, |ed, cx| {
            let line = SourceLine::new(0);
            let painted = ed
                .painted_line_geometry(line, true)
                .expect("painted prose geometry");
            let wl = painted.wrapped_line.as_deref().unwrap();
            assert!(
                wl.wrap_boundaries.len() >= 2,
                "expected at least 3 visual rows, got {}",
                wl.wrap_boundaries.len() + 1
            );
            let b0 = wl.wrap_boundaries[0];
            let boundary_byte = wl.unwrapped_layout.runs[b0.run_ix].glyphs[b0.glyph_ix].index;
            let boundary_col = prose[..boundary_byte].chars().count();
            let boundary_pos = Position::new(line, boundary_col);
            let rows = painted.row_metrics.rows();
            assert_eq!(rows[1].byte_start, boundary_byte);
            assert_eq!(
                painted
                    .row_metrics
                    .row_for_byte(boundary_byte)
                    .unwrap()
                    .row_idx,
                1
            );

            let (caret_pt, caret_h) = painted
                .row_metrics
                .aligned_position_for_index(
                    wl,
                    boundary_byte,
                    painted.text_bounds.origin,
                    painted.text_bounds.size.width,
                    TextAlign::Left,
                )
                .unwrap();
            assert_eq!(caret_pt.x, painted.text_bounds.origin.x);
            assert_eq!(caret_pt.y, painted.text_bounds.origin.y + rows[1].y_offset);
            assert_eq!(caret_h, rows[1].height);

            // Clicking the start of row 1 hits boundary_col and stays on row 1.
            let click_row1_start = point(
                painted.text_bounds.origin.x + px(0.5),
                painted.text_bounds.origin.y + rows[1].y_offset + rows[1].height * 0.5,
            );
            assert_eq!(
                ed.find_pos_for_mouse_point(click_row1_start, window),
                boundary_pos
            );

            // Cached navigation and IME bounds at the exact soft-wrap boundary.
            ed.buffer_mut().set_cursor(boundary_pos);
            let cached_v_info = ed.get_visual_line_info(boundary_pos, window);
            assert_eq!(cached_v_info, (1, rows.len()));
            let cached_x = ed.get_pixel_x_for_col(boundary_pos, window);
            let expected_row1_x = ed.get_pixel_x_for_col(Position::new(line, 0), window);
            assert!(
                (f32::from(cached_x) - f32::from(expected_row1_x)).abs() < 0.5,
                "boundary x {cached_x:?} should match row start {expected_row1_x:?}"
            );
            let cached_ime = ed
                .bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                .unwrap();
            assert_eq!(cached_ime.origin.x, caret_pt.x);
            assert_eq!(cached_ime.origin.y, caret_pt.y);
            assert_eq!(cached_ime.size.height, rows[1].height);

            // Cross-row IME width guard on cached prose (spanning row 0 -> row 1).
            let cross_row_cached = ed
                .bounds_for_range(
                    (boundary_col - 2)..(boundary_col + 2),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            assert_eq!(cross_row_cached.size.width, px(1.5));
            assert_eq!(cross_row_cached.size.height, rows[0].height);

            // Unpainted fallback matches cached row ownership and cross-row width guard.
            ed.painted_lines.borrow_mut().clear();
            let fallback_v_info = ed.get_visual_line_info(boundary_pos, window);
            assert_eq!(fallback_v_info, cached_v_info);
            let fallback_ime = ed
                .bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                .unwrap();
            assert!((f32::from(fallback_ime.origin.y) - f32::from(caret_pt.y)).abs() < 0.5);
            assert_eq!(fallback_ime.size.height, rows[1].height);
            let cross_row_fallback = ed
                .bounds_for_range(
                    (boundary_col - 2)..(boundary_col + 2),
                    ed.viewport_bounds,
                    window,
                    cx,
                )
                .unwrap();
            assert_eq!(cross_row_fallback.size.width, px(1.5));
            assert_eq!(cross_row_fallback.size.height, rows[0].height);

            // ArrowDown from col 0 must advance to row 1 (boundary_col) and then to row 2
            // instead of getting trapped on row 0; ArrowUp from boundary_col returns to row 0.
            ed.buffer_mut().set_cursor(Position::new(line, 0));
            ed.pixel_column_goal = None;
            ed.move_down(false, window);
            let after_down1 = ed.cursor_pos();
            assert_eq!(after_down1, boundary_pos);
            assert_eq!(ed.get_visual_line_info(after_down1, window).0, 1);
            ed.move_down(false, window);
            let after_down2 = ed.cursor_pos();
            assert_eq!(ed.get_visual_line_info(after_down2, window).0, 2);

            ed.buffer_mut().set_cursor(boundary_pos);
            ed.pixel_column_goal = None;
            ed.move_up(false, window);
            assert_eq!(ed.get_visual_line_info(ed.cursor_pos(), window).0, 0);
        });
    });

    // Case B: prose where a tall inline formula sits right at a soft-wrap boundary.
    // Caret placed right before the formula must land on the formula's taller row (row 1),
    // and unpainted prose IME bounds on a taller non-disclosed formula row must use that row's height.
    let math_line =
        r"Prefix words before inline formula $\frac{\sum_{i=1}^n x_i^2}{\prod_{j=1}^m y_j}$ tail";
    let math_doc = format!("{math_line}\n\nAfter\n");
    let (math_ed, cx_math) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&math_doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(2), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx_math.simulate_resize(size(px(900.0), px(500.0)));
    cx_math.run_until_parked();

    let (formula_start_x, formula_end_x) = cx_math.update(|_, cx| {
        math_ed.read_with(cx, |ed, _| {
            let painted = ed
                .painted_line_geometry(SourceLine::new(0), false)
                .expect("unwrapped math line");
            let wl = painted.wrapped_line.as_deref().unwrap();
            let parsed = MarkdownScanner::scan_source(&[math_line.to_string()]);
            let math_runs = collect_math_runs(&parsed[0].spans, false, 0, false, false);
            assert_eq!(math_runs.len(), 1);
            let range = &math_runs[0].1;
            (
                wl.unwrapped_layout.x_for_index(range.start),
                wl.unwrapped_layout.x_for_index(range.end),
            )
        })
    });
    let desired_avail = formula_start_x + (formula_end_x - formula_start_x) * 0.5;
    let mut win_w = px(900.0);
    for _ in 0..4 {
        let actual_avail = cx_math.update(|_, cx| {
            math_ed.read_with(cx, |ed, _| {
                ed.painted_line_geometry(SourceLine::new(0), false)
                    .expect("math line geometry")
                    .text_bounds
                    .size
                    .width
            })
        });
        let delta = desired_avail - actual_avail;
        if delta.abs() < px(1.0) {
            break;
        }
        win_w = (win_w + delta).max(px(200.0));
        cx_math.simulate_resize(size(win_w, px(500.0)));
        cx_math.run_until_parked();
    }

    cx_math.update(|window, cx| {
        math_ed.update(cx, |ed, cx| {
            let line = SourceLine::new(0);
            let painted = ed
                .painted_line_geometry(line, false)
                .expect("wrapped math line");
            let wl = painted.wrapped_line.as_deref().unwrap();
            let parsed = MarkdownScanner::scan_source(&[math_line.to_string()]);
            let math_runs = collect_math_runs(&parsed[0].spans, false, 0, false, false);
            let formula_byte = math_runs[0].1.start;
            assert!(
                !wl.wrap_boundaries.is_empty(),
                "expected formula line to wrap"
            );
            let b0 = wl.wrap_boundaries[0];
            let wrap_byte = wl.unwrapped_layout.runs[b0.run_ix].glyphs[b0.glyph_ix].index;
            assert_eq!(
                wrap_byte, formula_byte,
                "expected soft-wrap boundary directly before the inline formula"
            );
            let rows = painted.row_metrics.rows();
            assert!(rows[1].height > painted.line_height);
            assert_eq!(
                painted
                    .row_metrics
                    .row_for_byte(formula_byte)
                    .unwrap()
                    .row_idx,
                1
            );
            let (caret_pt, caret_h) = painted
                .row_metrics
                .aligned_position_for_index(
                    wl,
                    formula_byte,
                    painted.text_bounds.origin,
                    painted.text_bounds.size.width,
                    TextAlign::Left,
                )
                .unwrap();
            assert_eq!(caret_pt.y, painted.text_bounds.origin.y + rows[1].y_offset);
            assert_eq!(caret_h, rows[1].height);

            // Unpainted prose IME fallback must use the formula row's taller height (not base line_height).
            let end_col = math_line.chars().count();
            ed.buffer_mut().set_cursor(Position::new(line, end_col));
            let painted_end_ime = ed
                .bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                .unwrap();
            assert!(painted_end_ime.size.height > painted.line_height);
            ed.painted_lines.borrow_mut().clear();
            let fallback_ime = ed
                .bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                .unwrap();
            assert_eq!(fallback_ime.size.height, painted_end_ime.size.height);
            assert!(
                (f32::from(fallback_ime.origin.y) - f32::from(painted_end_ime.origin.y)).abs()
                    < 0.5
            );
        });
    });

    // Case C: table cell soft-wrap boundary aligns caret, IME, and navigation on row 1.
    let table_doc = "| L | Center Cell | R |\n| :--- | :---: | ---: |\n| a | one two three four five six seven eight nine | b |\n\nAfter\n";
    let (table_ed, cx_table) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(table_doc, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(4), 0));
        window.focus(&ed.focus_handle, cx);
        ed
    });
    cx_table.simulate_resize(size(px(360.0), px(500.0)));
    cx_table.run_until_parked();

    cx_table.update(|window, cx| {
        table_ed.update(cx, |ed, cx| {
            let row2 = SourceLine::new(2);
            let layout = ed.layout_snapshot();
            let parsed = layout.parsed_lines.row(row2.index()).unwrap();
            let BlockKind::Table { cells, .. } = &parsed.kind else {
                panic!("expected table row");
            };
            let cell = &cells[1];
            let cell_text = ed
                .buffer()
                .line_text(row2)
                .unwrap()
                .chars()
                .skip(cell.col_range.0)
                .take(cell.col_range.1 - cell.col_range.0)
                .collect::<String>();
            let painted = ed
                .painted_cell_geometry(row2, 1, false)
                .expect("painted table cell");
            let wl = painted.wrapped_line.as_deref().unwrap();
            assert!(!wl.wrap_boundaries.is_empty(), "table cell must wrap");
            let b0 = wl.wrap_boundaries[0];
            let wrap_byte = wl.unwrapped_layout.runs[b0.run_ix].glyphs[b0.glyph_ix].index;
            let boundary_col = cell.col_range.0 + cell_text[..wrap_byte].chars().count();
            let boundary_pos = Position::new(row2, boundary_col);
            let rows = painted.row_metrics.rows();
            assert_eq!(rows[1].byte_start, wrap_byte);

            let (caret_pt, caret_h) = painted
                .row_metrics
                .aligned_position_for_index(
                    wl,
                    wrap_byte,
                    painted.origin,
                    painted.text_bounds.size.width,
                    painted.text_align,
                )
                .unwrap();
            assert_eq!(caret_pt.y, painted.origin.y + rows[1].y_offset);
            assert_eq!(caret_h, rows[1].height);

            ed.buffer_mut().set_cursor(boundary_pos);
            let cached_v_info = ed.get_visual_line_info(boundary_pos, window);
            assert_eq!(cached_v_info.0, 1);
            let cached_x = ed.get_pixel_x_for_col(boundary_pos, window);
            let cached_ime = ed
                .bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                .unwrap();
            assert_eq!(cached_ime.origin.y, caret_pt.y);
            assert_eq!(cached_ime.size.height, rows[1].height);

            ed.painted_lines.borrow_mut().clear();
            assert_eq!(ed.get_visual_line_info(boundary_pos, window), cached_v_info);
            let fallback_x = ed.get_pixel_x_for_col(boundary_pos, window);
            assert!((f32::from(fallback_x) - f32::from(cached_x)).abs() < 1.5);
            let fallback_ime = ed
                .bounds_for_range(0..0, ed.viewport_bounds, window, cx)
                .unwrap();
            assert!((f32::from(fallback_ime.origin.y) - f32::from(caret_pt.y)).abs() < 0.5);
        });
    });
}

#[gpui::test]
fn inline_html_scaled_variants_and_entities_shape_map_and_disclose(cx: &mut gpui::TestAppContext) {
    use super::{Editor, RenderMode};
    use crate::buffer::{Position, TextBuffer};
    use crate::editor::shaping::runs::{
        raw_col_to_visible_byte_with_selection, visible_byte_to_raw_col_with_selection,
    };
    use crate::markdown::{BlockKind, InlineTextVariant};

    let md = [
        "CO<sub>2</sub> &mdash; 10<sup>&minus;5</sup> <kbd>Ctrl</kbd>",
        "",
        "| 参数 | 范围 |",
        "| --- | --- |",
        "| 学习率 | 3 &times; 10<sup>−5</sup>—10<sup>−2</sup> |",
        "",
        "Tail",
    ]
    .join("\n");

    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut ed = Editor::new_with_buffer(TextBuffer::from_str(&md, None), cx);
        ed.buffer_mut()
            .set_cursor(Position::new(SourceLine::new(6), 0));
        ed.render_mode = RenderMode::LivePreview;
        let _ = window;
        ed
    });

    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        let _ = window.draw(cx);
        editor.read_with(cx, |ed, _| {
            let layout = ed.layout_snapshot();
            let line0 = layout.parsed_lines.row(0).unwrap();
            let sub_span = line0.spans.iter().find(|s| s.text == "2").unwrap();
            assert_eq!(sub_span.text_variant, Some(InlineTextVariant::Sub));
            assert!(sub_span.uses_inline_atom(false, 0, false));
            assert!(!sub_span.uses_inline_atom(true, sub_span.group_range.0, false));

            let mdash = line0.spans.iter().find(|s| s.text == "&mdash;").unwrap();
            assert!(!mdash.uses_inline_atom(false, 0, false));
            assert!(mdash.is_collapsed_entity(false, 0, false));
            assert_eq!(mdash.rendered_text(false, 0, false), "\u{2014}");

            // Cursor mapping across collapsed scaled overlay and entity snaps cleanly.
            let mid_sub = (sub_span.span_range.0 + sub_span.span_range.1) / 2;
            let vis_byte = raw_col_to_visible_byte_with_selection(
                mid_sub,
                &line0.spans,
                false,
                0,
                false,
                false,
            );
            let mapped_back = visible_byte_to_raw_col_with_selection(
                vis_byte,
                &line0.spans,
                false,
                0,
                false,
                line0.raw_text.chars().count(),
                false,
            );
            assert!(mapped_back == sub_span.group_range.0 || mapped_back == sub_span.group_range.1);

            // Table cell painted with multiple <sup> overlays and entity
            let table_row = layout.parsed_lines.row(4).unwrap();
            assert!(matches!(table_row.kind, BlockKind::Table { .. }));
            assert!(
                ed.painted_cell_geometry(SourceLine::new(4), 1, false)
                    .is_some()
            );
            let _ = window;
        });
    });
}

#[test]
fn inline_html_img_inactive_height_honors_size_hint() {
    let url = "https://example.com/inline-html-size-hint-test.svg";
    crate::http::mark_url_loaded_with_size(url, Some((600, 600)));

    let line = format!(r#"<img src="{url}" alt="Logo" width="120" height="120" />"#);
    let lines = vec![line];
    let parsed = MarkdownScanner::scan_document(&lines).remove(0);
    let font_size = crate::config::UserPreferences::DEFAULT_EDITOR_FONT_SIZE;
    let lcx = LineLayoutContext {
        content_width: px(800.0),
        mode: super::RenderMode::LivePreview,
        is_active: false,
        is_selected: false,
        cursor_col: 0,
        is_selection_disclosure: false,
        ime_preedit_cols: None,
        is_separator: None,
        is_folded: false,
        soft_wrap: true,
        text_system: None,
        doc_path: None,
        font_size,
        line_height: 1.6,
        indent_px: px(0.0),
        quote_content_indent_px: px(0.0),
        math_block_editing: false,
        mermaid_block_editing: false,
        math_block_tail_min_height: px(0.0),
    };
    let h = get_line_layout_height(&lines, 0, &parsed, lcx);
    let expected = crate::editor::render::image::image_card_total_height_with_hint(
        url,
        None,
        px(800.0),
        font_size,
        Some((Some(120), Some(120))),
    );
    assert!(
        (f32::from(h) - f32::from(expected)).abs() < 40.0,
        "expected inactive HTML img height close to {expected:?}, got {h:?}"
    );
    assert!(h < px(250.0), "HTML img height ignored size_hint: {h:?}");
}
