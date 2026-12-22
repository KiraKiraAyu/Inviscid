use super::*;

#[test]
fn structural_deletion_reuses_index_without_full_fence_scans() {
    for (backward, block, row, col) in [
        (true, "# title", 0, 2),
        (true, "- item", 0, 2),
        (true, "> text", 0, 2),
        (true, "---", 0, 0),
        (false, "---", 0, 0),
        (true, "```rust\nx\n```", 0, 4),
        (true, "> $$\n> x\n> $$", 0, 4),
        (false, "> $$\n> x\n> $$", 1, 3),
    ] {
        let mut buffer =
            TextBuffer::from_str(&format!("{block}\n\n{}", "paragraph\n".repeat(5_000)), None);
        let classified = buffer.line_index().classified_lines();
        let scans = crate::markdown::scanner::FULL_FENCE_SCANS.get();
        buffer.set_cursor(Position::new(SourceLine::new(row), col));
        if backward {
            crate::markdown::LiveBuffer::new(&mut buffer).backspace();
        } else {
            crate::markdown::LiveBuffer::new(&mut buffer).delete_forward();
        }
        assert_eq!(
            crate::markdown::scanner::FULL_FENCE_SCANS.get(),
            scans,
            "{block:?}"
        );
        let added = buffer
            .last_edit_delta
            .map_or(0, |delta| delta.new_line_count);
        assert_eq!(buffer.line_index().classified_lines(), classified + added);
        assert_eq!(buffer.full_line_materializations(), 0);
    }
}

#[test]
fn deletion_protects_projected_math_boundaries() {
    for quote in ["", "> ", "> > "] {
        let block = format!("{quote}$$\n{quote}x\n{quote}$$");
        let delimiter_len = quote.len() + 2;
        for (backward, input, row, col) in [
            (true, block.clone(), 0, delimiter_len),
            (true, block.clone(), 2, delimiter_len),
            (false, block.clone(), 0, quote.len()),
            (false, block.clone(), 2, quote.len()),
            (true, block.clone(), 1, 0),
            (false, block.clone(), 1, quote.len() + 1),
            (true, format!("{block}\nafter"), 3, 0),
            (true, format!("{block}\n\nafter"), 4, 0),
            (false, format!("before\n{block}"), 0, 6),
            (false, format!("before\n\n{block}"), 0, 6),
        ] {
            let mut buffer = TextBuffer::from_str(&input, None);
            let cursor = Position::new(SourceLine::new(row), col);
            buffer.set_cursor(cursor);
            if backward {
                crate::markdown::LiveBuffer::new(&mut buffer).backspace();
            } else {
                crate::markdown::LiveBuffer::new(&mut buffer).delete_forward();
            }
            assert_eq!(
                buffer.to_string_normalized(),
                input,
                "backward={backward}, {cursor:?}"
            );
            assert_eq!(buffer.cursor_pos(), cursor);
            assert!(buffer.undo_stack.is_empty());
            if backward {
                buffer.backspace();
            } else {
                buffer.delete_forward();
            }
            assert_ne!(buffer.to_string_normalized(), input);
            buffer.undo();
            assert_eq!(buffer.to_string_normalized(), input);
        }
    }
}

#[test]
fn deleting_to_empty_keeps_line_deltas_and_cached_index_consistent() {
    for (input, start, count, inserted) in [
        ("\n---", 1, 1, vec![]),
        ("---\n", 0, 2, vec![String::new()]),
        ("---", 0, 1, vec![String::new()]),
        ("text", 0, 1, vec![]),
        ("\n---\n", 1, 1, vec![]),
    ] {
        let mut buffer = TextBuffer::from_str(input, None);
        let before_count = buffer.line_count();
        let classified = buffer.line_index().classified_lines();
        buffer.replace_line_range(SourceLine::new(start), count, inserted, buffer.selection());
        assert_eq!(buffer.to_string_normalized(), "");
        assert_eq!(buffer.line_count(), 2);
        let mut expected_classified = classified;
        for (phase, old_count) in [before_count, 2, before_count].into_iter().enumerate() {
            let delta = buffer.last_edit_delta.unwrap();
            assert_eq!(
                old_count - delta.old_line_count + delta.new_line_count,
                buffer.line_count(),
                "{input:?}"
            );
            expected_classified += delta.new_line_count;
            assert_eq!(
                buffer.line_index().classified_lines(),
                expected_classified,
                "index rebuilt in phase {phase} for {input:?}"
            );
            if phase == 0 {
                buffer.undo();
                assert_eq!(buffer.to_string_normalized(), input);
            } else if phase == 1 {
                buffer.redo();
                assert_eq!(buffer.to_string_normalized(), "");
            }
        }
    }
}

#[test]
fn structural_deletion_uses_rope_and_preserves_history() {
    // backward, input, cursor, expected text, expected cursor
    for (backward, input, at, expected, after) in [
        (
            true,
            "before\n\n---\n\nafter",
            (2, 0),
            "before\n\n\n\nafter",
            (2, 0),
        ),
        (true, "---\n\nafter", (0, 0), "\n\nafter", (0, 0)),
        (true, "---", (0, 3), "", (0, 0)),
        (false, "---\n\nafter", (0, 1), "\n\nafter", (0, 0)),
        (
            true,
            "before\n- item\nafter",
            (1, 2),
            "before\n\nitem\n\nafter",
            (2, 0),
        ),
        (
            true,
            "before\n> item\n\nafter",
            (1, 2),
            "before\n\nitem\n\nafter",
            (2, 0),
        ),
        (true, "# title", (0, 2), "title", (0, 0)),
        (true, "```\n\n```", (1, 0), "", (0, 0)),
        (
            true,
            "before\n\n```\n\n```\n\nafter",
            (3, 0),
            "before\n\n\n\nafter",
            (2, 0),
        ),
        (true, "```\ncode\n```\n", (3, 0), "```\ncode\n```", (1, 4)),
        (
            true,
            "```\ncode\n```\nafter",
            (3, 0),
            "```\ncode\n```\nafter",
            (1, 4),
        ),
        (
            true,
            "```\ncode\n```\n\nafter",
            (4, 0),
            "```\ncode\n```\nafter",
            (1, 4),
        ),
        (
            true,
            "$$\nx\n$$\n\nafter",
            (4, 0),
            "$$\nx\n$$\n\nafter",
            (4, 0),
        ),
        (true, "$$\nx\n$$", (1, 0), "$$\nx\n$$", (1, 0)),
        (
            false,
            "before\n\n$$\nx\n$$",
            (0, 6),
            "before\n\n$$\nx\n$$",
            (0, 6),
        ),
        (false, "$$\nx\n$$", (1, 1), "$$\nx\n$$", (1, 1)),
        (false, "$$\nx\n$$", (0, 1), "$$\nx\n$$", (0, 1)),
    ] {
        let mut buffer = TextBuffer::from_str(input, None);
        let before = Selection::cursor(Position::new(SourceLine::new(at.0), at.1));
        buffer.set_selection(before);
        if backward {
            crate::markdown::LiveBuffer::new(&mut buffer).backspace();
        } else {
            crate::markdown::LiveBuffer::new(&mut buffer).delete_forward();
        }
        let after = Selection::cursor(Position::new(SourceLine::new(after.0), after.1));
        assert_eq!(buffer.to_string_normalized(), expected, "{input:?}");
        assert_eq!(buffer.selection(), after, "{input:?}");
        assert_eq!(buffer.full_line_materializations(), 0, "{input:?}");
        assert_eq!(buffer.word_count(), expected.split_whitespace().count());
        assert_eq!(
            buffer.undo_stack.len(),
            usize::from(input != expected || before != after)
        );
        buffer.undo();
        assert_eq!(buffer.to_string_normalized(), input, "{input:?}");
        assert_eq!(buffer.selection(), before);
        buffer.redo();
        assert_eq!(buffer.to_string_normalized(), expected, "{input:?}");
        assert_eq!(buffer.selection(), after);
    }
}

#[test]
fn structural_deletion_preserves_empty_sentinel_transitions() {
    for (backward, input, line) in [
        (true, "---", 0),
        (false, "---", 0),
        (true, "```\n\n```", 1),
        (true, "$$\n\n$$", 1),
    ] {
        let mut buffer = TextBuffer::from_str(input, None);
        buffer.set_cursor(Position::new(SourceLine::new(line), 0));
        if backward {
            crate::markdown::LiveBuffer::new(&mut buffer).backspace();
        } else {
            crate::markdown::LiveBuffer::new(&mut buffer).delete_forward();
        }
        assert_eq!(buffer.to_string_normalized(), "", "{input:?}");
        assert_eq!(buffer.line_count(), 2);
        assert_eq!(buffer.full_line_materializations(), 0);
        buffer.undo();
        assert_eq!(buffer.to_string_normalized(), input);
        buffer.redo();
        assert_eq!(buffer.to_string_normalized(), "");
        assert_eq!(buffer.line_count(), 2);
    }
}

#[test]
fn structural_deletion_in_large_document_keeps_history_local() {
    let prefix = "paragraph\n".repeat(5_000);
    let original = format!("{prefix}\n```\n\n```\n\ntail");
    let mut buffer = TextBuffer::from_str(&original, None);
    let cursor = Position::new(SourceLine::new(5_002), 0);
    buffer.set_cursor(cursor);
    crate::markdown::LiveBuffer::new(&mut buffer).backspace();
    assert_eq!(buffer.to_string_normalized(), format!("{prefix}\n\n\ntail"));
    assert_eq!(buffer.full_line_materializations(), 0);
    let step = buffer.undo_stack.back().unwrap();
    assert_eq!(step.start_line, SourceLine::new(5_001));
    assert_eq!(step.old_lines.len(), 3);
    assert_eq!(step.new_lines.len(), 1);
    buffer.undo();
    assert_eq!(buffer.to_string_normalized(), original);
    assert_eq!(buffer.cursor_pos(), cursor);
    buffer.redo();
    assert_eq!(buffer.to_string_normalized(), format!("{prefix}\n\n\ntail"));
    assert_eq!(buffer.full_line_materializations(), 0);
}

#[test]
fn deletion_modes_preserve_unicode_selection_and_empty_document_history() {
    for backward in [false, true] {
        for source in [false, true] {
            for reversed in [false, true] {
                let original = "a\u{754c}\n\u{1f642}z";
                let mut buffer = TextBuffer::from_str(original, None);
                let start = Position::new(SourceLine::new(0), 1);
                let end = Position::new(SourceLine::new(1), 1);
                let selection = if reversed {
                    Selection::new(end, start)
                } else {
                    Selection::new(start, end)
                };
                buffer.set_selection(selection);
                match (source, backward) {
                    (true, true) => buffer.backspace(),
                    (true, false) => buffer.delete_forward(),
                    (false, true) => crate::markdown::LiveBuffer::new(&mut buffer).backspace(),
                    (false, false) => {
                        crate::markdown::LiveBuffer::new(&mut buffer).delete_forward()
                    }
                }
                assert_eq!(buffer.to_string_normalized(), "az");
                assert_eq!(buffer.cursor_pos(), start);
                assert_eq!(buffer.full_line_materializations(), 0);
                buffer.undo();
                assert_eq!(buffer.to_string_normalized(), original);
                assert_eq!(buffer.selection(), selection);
                buffer.redo();
                assert_eq!(buffer.to_string_normalized(), "az");
                buffer.set_selection(Selection::new(
                    Position::new(SourceLine::new(0), 0),
                    Position::new(SourceLine::new(0), 2),
                ));
                match (source, backward) {
                    (true, true) => buffer.backspace(),
                    (true, false) => buffer.delete_forward(),
                    (false, true) => crate::markdown::LiveBuffer::new(&mut buffer).backspace(),
                    (false, false) => {
                        crate::markdown::LiveBuffer::new(&mut buffer).delete_forward()
                    }
                }
                assert_eq!(buffer.to_string_normalized(), "");
                assert_eq!(buffer.line_count(), 2);
                buffer.undo();
                assert_eq!(buffer.to_string_normalized(), "az");
                buffer.redo();
                assert_eq!(buffer.to_string_normalized(), "");
                assert_eq!(buffer.line_count(), 2);
            }
        }
    }
}

#[test]
fn table_and_fence_commands_avoid_full_materialization_and_full_scans() {
    let mut lines: Vec<String> = (0..300)
        .map(|i| match i % 5 {
            0 => "```rust".to_string(),
            1 => format!("let v{i} = {i};"),
            2 => "```".to_string(),
            _ => format!("Paragraph {i}"),
        })
        .collect();
    let table_start = lines.len();
    lines.extend([
        "| A | B |".to_string(),
        "| --- | --- |".to_string(),
        "| 1 | 2 |".to_string(),
        "".to_string(),
        "```rust".to_string(),
        "  let a = 1;".to_string(),
        "  let b = 2;".to_string(),
        "  let c = 3;".to_string(),
        "  let d = 4;".to_string(),
        "```".to_string(),
        "tail".to_string(),
    ]);
    let content = lines.join("\n");
    let mut buffer = TextBuffer::from_str(&content, None);
    let scans = crate::markdown::scanner::FULL_FENCE_SCANS.get();
    let materializations = buffer.full_line_materializations();

    buffer.set_cursor(Position::new(SourceLine::new(table_start + 2), 3));
    crate::markdown::LiveBuffer::new(&mut buffer).move_right(false);
    crate::markdown::LiveBuffer::new(&mut buffer).move_left(false);
    assert!(crate::markdown::LiveBuffer::new(&mut buffer).table_tab_forward());
    assert!(crate::markdown::LiveBuffer::new(&mut buffer).table_tab_backward());
    assert!(crate::markdown::LiveBuffer::new(&mut buffer).table_backspace());
    assert!(crate::markdown::LiveBuffer::new(&mut buffer).table_enter_next_row());

    let code_line = table_start + 5;
    buffer.set_cursor(Position::new(SourceLine::new(code_line), 12));
    crate::markdown::LiveBuffer::new(&mut buffer).insert_newline();
    buffer.indent_lines_with_tab_size(4);
    crate::markdown::LiveBuffer::new(&mut buffer).insert_line_below_block();

    assert_eq!(
        buffer.full_line_materializations(),
        materializations,
        "table navigation and fence edits must not materialize all lines"
    );
    assert_eq!(
        crate::markdown::scanner::FULL_FENCE_SCANS.get(),
        scans,
        "fence helpers must reuse cached StructureIndex instead of scanning"
    );
}

#[test]
fn tail_edit_cursor_normalization_does_not_materialize_document() {
    let content = format!("{}\nTail", "paragraph\n".repeat(5_000));
    let mut buffer = TextBuffer::from_str(&content, None);
    buffer.move_to_doc_end(false);
    for text in ["a", "界", "🙂", "\n", "next"] {
        crate::markdown::normalize_buffer_math_cursor(&mut buffer);
        buffer.insert_text(text);
        crate::markdown::normalize_buffer_math_cursor(&mut buffer);
    }
    assert_eq!(buffer.full_line_materializations(), 0);
    assert!(buffer.line_index_cache.borrow().is_none());
}

#[test]
fn rope_hot_path_utf16_queries_do_not_build_markdown_indexes() {
    let content = format!("{}a🙂界\nlast", "prefix\n".repeat(200));
    let buffer = TextBuffer::from_str(&content, None);
    let start = 200 * 7;
    let pos = SourcePosition::new(SourceLine::new(200), 2);
    assert_eq!(buffer.pos_to_utf16_offset(pos), start + 3);
    assert_eq!(
        buffer.utf16_offset_to_pos(start + 2),
        SourcePosition::new(SourceLine::new(200), 1)
    );
    assert!(buffer.line_index_cache.borrow().is_none());
    assert_eq!(buffer.full_line_materializations(), 0);
}

#[test]
fn rope_hot_path_word_count_stays_incremental_through_history() {
    let mut buffer = TextBuffer::from_str(&"one two\n".repeat(200), None);
    assert_eq!(buffer.word_count(), 400);
    buffer.record_single_line_edit(SourceLine::new(100), |line, _| {
        *line = "你\u{2003}🙂 three".into();
    });
    assert_eq!(buffer.word_count(), 401);
    buffer.undo();
    assert_eq!(buffer.word_count(), 400);
    buffer.redo();
    assert_eq!(buffer.word_count(), 401);
    assert_eq!(buffer.full_line_materializations(), 0);
}

#[test]
fn rope_stays_in_sync_with_unicode_edits_and_history() {
    let mut buf = TextBuffer::from_str("first\n第二", None);
    assert_eq!(buf.rope.to_string(), "first\n第二");

    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 5));
    buf.insert_text("\nnew");
    assert_eq!(buf.rope.to_string(), "first\nnew\n第二");

    buf.undo();
    assert_eq!(buf.rope.to_string(), "first\n第二");
    buf.redo();
    assert_eq!(buf.rope.to_string(), "first\nnew\n第二");
}

#[test]
fn rope_uses_normalized_line_endings_while_export_preserves_crlf() {
    let buf = TextBuffer::from_str("first\r\nsecond", None);

    assert_eq!(buf.rope.to_string(), "first\nsecond");
    assert_eq!(buf.to_string_content(), "first\r\nsecond");
}

#[test]
fn rope_tracks_empty_document_transitions_and_trailing_line_deletion() {
    let mut empty = TextBuffer::new();
    empty.insert_text("text");
    assert_eq!(empty.rope.to_string(), "text\n");

    empty.delete_lines();
    assert_eq!(empty.rope.to_string(), "");
    assert_eq!(empty.to_string_normalized(), "");

    let mut trailing_line = TextBuffer::from_str("first\nlast", None);
    trailing_line.set_selection(Selection::new(
        Position::new(crate::buffer::SourceLine::new(1), 0),
        Position::new(crate::buffer::SourceLine::new(1), 4),
    ));
    trailing_line.delete_lines();
    assert_eq!(trailing_line.rope.to_string(), "first");
}

#[test]
fn rope_stays_in_sync_during_repeated_edits_in_a_large_document() {
    let content = (0..4_096)
        .map(|line| format!("line-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut buf = TextBuffer::from_str(&content, None);

    for col in 0..48 {
        buf.set_cursor(Position::new(
            crate::buffer::SourceLine::new(2_048),
            5 + col,
        ));
        buf.insert_text("λ");
        assert_eq!(buf.rope.to_string(), buf.to_string_normalized());
    }

    buf.undo();
    assert_eq!(buf.rope.to_string(), content);
    buf.redo();
    assert_eq!(buf.rope.to_string(), buf.to_string_normalized());
}

#[test]
fn no_op_line_mutation_does_not_hide_the_previous_edit_from_undo() {
    let mut buf = TextBuffer::from_str("original", None);
    buf.insert_text("!");
    assert_eq!(buf.to_string_normalized(), "!original");
    buf.replace_line_range(
        SourceLine::new(0),
        1,
        vec!["!original".into()],
        buf.selection(),
    );
    assert_eq!(buf.to_string_normalized(), "!original");

    buf.undo();

    assert_eq!(buf.to_string_normalized(), "original");
}

#[test]
fn selection_only_undo_does_not_change_rope_content() {
    let mut buf = TextBuffer::from_str("first\nlast", None);
    buf.replace_line_range(
        SourceLine::new(1),
        0,
        vec![],
        Selection::cursor(Position::new(SourceLine::new(1), 4)),
    );

    buf.undo();

    assert_eq!(buf.to_string_normalized(), "first\nlast");
}

#[test]
fn test_column_goal_movement() {
    let mut buf = TextBuffer::from_str("Hello World Long Line\nShort\nAnother Long Line", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 15));

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 5)
    );
    assert_eq!(buf.column_goal, Some(15));

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 15)
    );
}

#[test]
fn test_selection_collapse() {
    let mut buf = TextBuffer::from_str("Hello World", None);
    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 2),
        head: Position::new(crate::buffer::SourceLine::new(0), 7),
    };

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 2)
    );
    assert!(buf.selection.is_empty());

    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 2),
        head: Position::new(crate::buffer::SourceLine::new(0), 7),
    };
    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 7)
    );
    assert!(buf.selection.is_empty());
}

#[test]
fn test_word_navigation() {
    let mut buf = TextBuffer::from_str("fn hello_world() {", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 18));

    buf.move_to_previous_word(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 17)
    );

    buf.move_to_previous_word(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 14)
    );

    buf.move_to_previous_word(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 3)
    );

    buf.move_to_previous_word(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );
}

#[test]
fn test_surround_selection() {
    let mut buf = TextBuffer::from_str("Hello World", None);
    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 6),
        head: Position::new(crate::buffer::SourceLine::new(0), 11),
    };

    buf.surround_selection("**", "**");
    assert_eq!(buf.to_lines().as_slice()[0], "Hello **World**");
    assert_eq!(
        buf.selection.start(),
        Position::new(crate::buffer::SourceLine::new(0), 6)
    );
    assert_eq!(
        buf.selection.end(),
        Position::new(crate::buffer::SourceLine::new(0), 15)
    );
}

#[test]
fn test_move_and_duplicate_lines() {
    let mut buf = TextBuffer::from_str("Line 1\nLine 2\nLine 3", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));

    buf.move_lines_up();
    assert_eq!(buf.to_lines(), vec!["Line 2", "Line 1", "Line 3"]);

    buf.move_lines_down();
    assert_eq!(buf.to_lines(), vec!["Line 1", "Line 2", "Line 3"]);

    buf.duplicate_lines_down();
    assert_eq!(buf.to_lines(), vec!["Line 1", "Line 2", "Line 2", "Line 3"]);
}

#[test]
fn test_indent_outdent_lines() {
    let mut buf = TextBuffer::from_str("Line 1\nLine 2", None);
    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 0),
        head: Position::new(crate::buffer::SourceLine::new(1), 6),
    };

    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["    Line 1", "    Line 2"]);

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["Line 1", "Line 2"]);
}

#[test]
fn test_empty_code_block_backspace() {
    let mut buf = TextBuffer::from_str("Paragraph 1\n```rust\n\n```\nParagraph 2", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(2), 0));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(
        buf.to_lines(),
        vec!["Paragraph 1", "", "", "", "Paragraph 2"]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );
}

#[test]
fn test_move_into_code_language_header() {
    let mut buf = TextBuffer::from_str("Paragraph 1\n```rust\ncode\n```\nParagraph 2", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 7)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(2), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_up(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 7)
    );
}

#[test]
fn test_code_language_header_backspace() {
    let mut buf = TextBuffer::from_str("Paragraph 1\n```rust\ncode\n```\nParagraph 2", None);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 3));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines().as_slice()[1], "```rust");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 3)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 7));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines().as_slice()[1], "```rus");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 6)
    );
}

#[test]
fn test_code_language_header_arrow_navigation() {
    let mut buf = TextBuffer::from_str("```rust\nfn main() {}\n```", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 7));

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 6)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 5)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 3)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );
}

#[test]
fn test_enter_after_math_delimiter_creates_a_block() {
    let mut buf = TextBuffer::from_str("$$", None);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 2));

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();

    assert_eq!(buf.to_lines(), vec!["$$", "", "$$", ""]);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );
}

#[test]
fn test_live_preview_navigation_skips_math_delimiter_lines() {
    let mut buf = TextBuffer::from_str("Before\n$$\nx\n$$\nAfter", None);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 6));

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);

    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(2), 1));
    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);

    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );

    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 6));
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(2), 1)
    );
    crate::markdown::LiveBuffer::new(&mut buf).move_up(false);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(0), 6)
    );
}

#[test]
fn test_source_mode_can_edit_math_delimiters() {
    let mut buf = TextBuffer::from_str("$$\nx\n$$", None);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 1));

    buf.move_right(false);

    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(0), 2)
    );
}

#[test]
fn test_empty_math_source_lines_remain_navigable_in_live_preview() {
    let mut buf = TextBuffer::from_str("Before\n$$\n\n$$\nAfter", None);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 6));

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);

    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );
}

#[test]
fn test_cursor_is_kept_inside_math_source_when_normalized() {
    let mut buf = TextBuffer::from_str("$$\nx + y\n$$", None);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 0));

    crate::markdown::normalize_buffer_math_cursor(&mut buf);

    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );

    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(2), 0));
    crate::markdown::normalize_buffer_math_cursor(&mut buf);

    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(1), 5)
    );
}

#[test]
fn test_live_preview_backspace_and_delete_do_not_merge_math_delimiters() {
    let mut backspace = TextBuffer::from_str("Before\n$$\nx\n$$\nAfter", None);
    backspace.set_cursor(Position::new(crate::buffer::SourceLine::new(2), 0));
    crate::markdown::LiveBuffer::new(&mut backspace).backspace();
    assert_eq!(
        backspace.to_lines(),
        vec!["Before", "$$", "x", "$$", "After"]
    );

    let mut delete = TextBuffer::from_str("Before\n$$\nx\n$$\nAfter", None);
    delete.set_cursor(Position::new(crate::buffer::SourceLine::new(2), 1));
    crate::markdown::LiveBuffer::new(&mut delete).delete_forward();
    assert_eq!(delete.to_lines(), vec!["Before", "$$", "x", "$$", "After"]);

    let mut before_block = TextBuffer::from_str("Before\n$$\nx\n$$\nAfter", None);
    before_block.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 6));
    crate::markdown::LiveBuffer::new(&mut before_block).delete_forward();
    assert_eq!(
        before_block.to_lines(),
        vec!["Before", "$$", "x", "$$", "After"]
    );

    let mut after_block = TextBuffer::from_str("Before\n$$\nx\n$$\nAfter", None);
    after_block.set_cursor(Position::new(crate::buffer::SourceLine::new(4), 0));
    crate::markdown::LiveBuffer::new(&mut after_block).backspace();
    assert_eq!(
        after_block.to_lines(),
        vec!["Before", "$$", "x", "$$", "After"]
    );
}

#[test]
fn test_heading_backspace_at_marker() {
    let mut buf = TextBuffer::from_str("# Welcome to Inviscid", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines().as_slice()[0], "Welcome to Inviscid");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    let mut buf2 = TextBuffer::from_str("## Core Features", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 3));
    crate::markdown::LiveBuffer::new(&mut buf2).backspace();
    assert_eq!(buf2.to_lines().as_slice()[0], "Core Features");
    assert_eq!(
        buf2.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );
}

#[test]
fn test_heading_enter() {
    let mut buf = TextBuffer::from_str("# Welcome to Inviscid", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["", "", "# Welcome to Inviscid"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 2)
    );

    let mut buf2 = TextBuffer::from_str("# Welcome to Inviscid", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 21));
    crate::markdown::LiveBuffer::new(&mut buf2).insert_newline();
    assert_eq!(buf2.to_lines(), vec!["# Welcome to Inviscid", "", ""]);
    assert_eq!(
        buf2.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );
}

#[test]
fn block_start_enter_preserves_source_separators() {
    for (prefix, added_lines, editable_offset) in [
        ("", 2, 0),
        ("正文\n\n", 2, 0),
        ("\n\n", 2, 0),
        ("正文\n", 3, 1),
        ("\n", 3, 1),
        ("正文\n\n\n", 3, 1),
    ] {
        for (block, col) in [("# 参考", 2), ("参考", 0)] {
            let original = format!("{prefix}{block}\n\n尾段");
            let mut buffer = TextBuffer::from_str(&original, None);
            let at = SourceLine::new(prefix.chars().filter(|&ch| ch == '\n').count());
            let selection = Selection::cursor(Position::new(at, col));
            buffer.set_selection(selection);
            let materializations = buffer.full_line_materializations();
            crate::markdown::LiveBuffer::new(&mut buffer).insert_newline();
            assert_eq!(buffer.full_line_materializations(), materializations);
            let expected = format!("{prefix}{}{block}\n\n尾段", "\n".repeat(added_lines));
            assert_eq!(buffer.to_string_normalized(), expected);
            let expected_cursor = if block.starts_with('#') {
                Position::new(at + added_lines, 2)
            } else {
                Position::new(at + added_lines, 0)
            };
            assert_eq!(buffer.cursor_pos(), expected_cursor);
            buffer.undo();
            assert_eq!(buffer.to_string_normalized(), original);
            assert_eq!(buffer.selection(), selection);
            buffer.redo();
            assert_eq!(buffer.to_string_normalized(), expected);

            // Empty paragraphs are real blocks. Filling one must never attach
            // its text to the preceding block or the following heading/paragraph.
            let editable = at + editable_offset;
            buffer.set_cursor(Position::new(editable, 0));
            buffer.insert_text("新段落");
            assert_eq!(buffer.line_text(editable).as_deref(), Some("新段落"));
            if editable.index() > 0 {
                assert_eq!(
                    buffer.line_text(editable.saturating_sub(1)).as_deref(),
                    Some("")
                );
            }
            assert_eq!(buffer.line_text(editable + 1).as_deref(), Some(""));
            assert_eq!(buffer.line_text(editable + 2).as_deref(), Some(block));
        }
    }
}

#[test]
fn heading_start_repeated_enter_keeps_a_separator_after_every_empty_block() {
    for col in 0..=2 {
        let mut buffer = TextBuffer::from_str("# 参考", None);
        buffer.set_cursor(Position::new(SourceLine::new(0), col));
        for count in 1..=3 {
            crate::markdown::LiveBuffer::new(&mut buffer).insert_newline();
            let expected = format!("{}# 参考", "\n".repeat(2 * count));
            assert_eq!(buffer.to_string_normalized(), expected);
            assert_eq!(
                buffer.cursor_pos(),
                Position::new(SourceLine::new(2 * count), 2)
            );
            for index in 0..count {
                let mut filled = TextBuffer::from_str(&expected, None);
                filled.set_cursor(Position::new(SourceLine::new(2 * index), 0));
                filled.insert_text("段落");
                let lines = filled.to_lines();
                assert_eq!(lines[2 * index + 1], "");
                if index > 0 {
                    assert_eq!(lines[2 * index - 1], "");
                }
            }
        }
    }
}

#[test]
fn block_start_enter_selection_uses_the_same_source_edit() {
    for prefix in ["", "正文\n\n", "正文\n", "\n", "\n\n"] {
        for (block, col) in [("# 参考", 2), ("参考", 0)] {
            let at = SourceLine::new(prefix.chars().filter(|&ch| ch == '\n').count());
            let mut cursor_edit = TextBuffer::from_str(&format!("{prefix}{block}"), None);
            cursor_edit.set_cursor(Position::new(at, col));
            crate::markdown::LiveBuffer::new(&mut cursor_edit).insert_newline();
            let byte = block.char_indices().nth(col).unwrap().0;
            let original = format!("{prefix}{}x{}", &block[..byte], &block[byte..]);
            let mut selected = TextBuffer::from_str(&original, None);
            let selection = Selection {
                anchor: Position::new(at, col),
                head: Position::new(at, col + 1),
            };
            selected.set_selection(selection);
            crate::markdown::LiveBuffer::new(&mut selected).insert_newline();
            assert_eq!(
                selected.to_string_normalized(),
                cursor_edit.to_string_normalized()
            );
            assert_eq!(selected.selection(), cursor_edit.selection());
            selected.undo();
            assert_eq!(selected.to_string_normalized(), original);
            assert_eq!(selected.selection(), selection);
            selected.redo();
            assert_eq!(
                selected.to_string_normalized(),
                cursor_edit.to_string_normalized()
            );
        }
    }
}

#[test]
fn test_list_item_arrow_navigation() {
    let mut buf = TextBuffer::from_str("## Core Features\n- Native GPU Text", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 16));
    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 2)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 3)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 2)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 16)
    );
}

#[test]
fn test_thematic_break_backspace_and_delete() {
    let mut buf = TextBuffer::from_str("Paragraph 1\n---\nParagraph 2", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(
        buf.to_lines(),
        vec!["Paragraph 1", "", "", "", "Paragraph 2"]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    let mut buf2 = TextBuffer::from_str("Paragraph 1\n---\nParagraph 2", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));
    crate::markdown::LiveBuffer::new(&mut buf2).delete_forward();
    assert_eq!(
        buf2.to_lines(),
        vec!["Paragraph 1", "", "", "", "Paragraph 2"]
    );
    assert_eq!(
        buf2.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );
}

#[test]
fn test_paragraph_enter_live_vs_source() {
    let mut buf = TextBuffer::from_str("Hello World", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 11));
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["Hello World", "", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    let mut buf_src = TextBuffer::from_str("Hello World", None);
    buf_src.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 11));
    buf_src.insert_newline();
    assert_eq!(buf_src.to_lines(), vec!["Hello World", ""]);
    assert_eq!(
        buf_src.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );
}

#[test]
fn test_arrow_navigation_across_code_block_and_thematic_break() {
    let mut buf = TextBuffer::from_str("```rust\nfn main() {\n}\n```\n\n---\n\nParagraph", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(5), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_up(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_up(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(2), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(5), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(7), 0)
    );
}

#[test]
fn test_trailing_empty_line_navigation_live_vs_source() {
    let mut buf = TextBuffer::from_str("Paragraph 1\n", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 11)
    );
    buf.move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );
}

#[test]
fn test_fence_enter_and_backspace() {
    let mut buf = TextBuffer::from_str("```rust", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 7));
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["```rust", "", "```", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines(), vec!["", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );
}

#[test]
fn test_navigate_and_backspace_into_empty_code_block() {
    let mut buf = TextBuffer::from_str("Paragraph 1\n```rust\n\n```\nParagraph 2", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 7)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_up(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(4), 0));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );
}

#[test]
fn test_move_at_document_end_code_block() {
    let mut buf = TextBuffer::from_str("```rust\nfn main() {}\n```", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));
    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.to_lines(),
        vec!["```rust", "fn main() {}", "```", "", ""]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );

    let mut buf2 = TextBuffer::from_str("```rust\nfn main() {}\n```", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 12));
    crate::markdown::LiveBuffer::new(&mut buf2).move_right(false);
    assert_eq!(
        buf2.to_lines(),
        vec!["```rust", "fn main() {}", "```", "", ""]
    );
    assert_eq!(
        buf2.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );
}

#[test]
fn test_insert_line_below_block_from_code_block() {
    let mut buf = TextBuffer::from_str("```rust\nline 1\nline 2\n```", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 3));
    crate::markdown::LiveBuffer::new(&mut buf).insert_line_below_block();
    assert_eq!(
        buf.to_lines(),
        vec!["```rust", "line 1", "line 2", "```", "", ""]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(5), 0)
    );
}

#[test]
fn test_backspace_on_thematic_break_with_empty_lines() {
    let mut buf = TextBuffer::from_str("```rust\nfn main() {}\n```\n\n---\n\nParagraph", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(4), 0));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(
        buf.to_lines(),
        vec!["```rust", "fn main() {}", "```", "", "", "", "Paragraph"]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );
}

#[test]
fn test_source_mode_linear_movement_and_editing() {
    let mut buf = TextBuffer::from_str(
        "## Heading 2\n\n```rust\nfn main() {}\n```\n- List item",
        None,
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 3));
    buf.move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 2)
    );

    buf.move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 1)
    );

    buf.move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));
    buf.backspace();
    assert_eq!(buf.to_lines().as_slice()[0], "# Heading 2");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 1)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
    buf.move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );

    buf.move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    buf.move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(3), 0)
    );

    buf.move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );

    buf.move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(5), 0)
    );
}

#[test]
fn test_selected_text() {
    let mut buf = TextBuffer::from_str("# Main Heading\nParagraph content\n- List Item", None);

    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 2),
        head: Position::new(crate::buffer::SourceLine::new(1), 9),
    };
    let copied = buf.selected_text().unwrap();
    assert_eq!(copied, "Main Heading\nParagraph");

    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 2),
        head: Position::new(crate::buffer::SourceLine::new(0), 14),
    };
    let copied_single = buf.selected_text().unwrap();
    assert_eq!(copied_single, "Main Heading");

    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 7),
        head: Position::new(crate::buffer::SourceLine::new(0), 14),
    };
    let copied_sub = buf.selected_text().unwrap();
    assert_eq!(copied_sub, "Heading");
}

#[test]
fn test_toggle_comment() {
    let mut buf = TextBuffer::from_str("<!-->", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 5));
    buf.toggle_comment();
    assert_eq!(buf.to_lines().as_slice()[0], "<!-- <!--> -->");

    let mut buf2 = TextBuffer::from_str("<!--->", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 6));
    buf2.toggle_comment();
    assert_eq!(buf2.to_lines().as_slice()[0], "<!-- <!---> -->");

    let mut buf3 = TextBuffer::from_str("<!-- -->", None);
    buf3.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 4));
    buf3.toggle_comment();
    assert_eq!(buf3.to_lines().as_slice()[0], "");

    let mut buf4 = TextBuffer::from_str("Hello World", None);
    buf4.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 5));
    buf4.toggle_comment();
    assert_eq!(buf4.to_lines().as_slice()[0], "<!-- Hello World -->");
    buf4.toggle_comment();
    assert_eq!(buf4.to_lines().as_slice()[0], "Hello World");

    let mut buf5 = TextBuffer::from_str("    let x = 42;", None);
    buf5.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 8));
    buf5.toggle_comment();
    assert_eq!(buf5.to_lines().as_slice()[0], "    <!-- let x = 42; -->");
    buf5.toggle_comment();
    assert_eq!(buf5.to_lines().as_slice()[0], "    let x = 42;");
}

#[test]
fn test_saved_baseline_dirty_tracking_with_undo_redo() {
    let mut buf = TextBuffer::from_str("Original Content", None);
    assert!(!buf.is_dirty);

    buf.insert_text("X");
    assert!(buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "XOriginal Content");

    buf.undo();
    assert!(!buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "Original Content");

    buf.redo();
    assert!(buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "XOriginal Content");

    buf.mark_as_saved();
    assert!(!buf.is_dirty);

    buf.insert_text("Y");
    assert!(buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "XYOriginal Content");

    buf.undo();
    assert!(!buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "XOriginal Content");

    buf.undo();
    assert!(buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "Original Content");

    buf.redo();
    assert!(!buf.is_dirty);
    assert_eq!(buf.to_lines().as_slice()[0], "XOriginal Content");
}

#[test]
fn test_manual_delete_back_to_saved_state() {
    let mut buf = TextBuffer::from_str("Hello World", None);
    assert!(!buf.is_dirty);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 11));
    buf.insert_text("!");
    assert_eq!(buf.to_lines().as_slice()[0], "Hello World!");
    assert!(buf.is_dirty);

    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines().as_slice()[0], "Hello World");
    assert!(!buf.is_dirty);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 5));
    buf.insert_text(" Beautiful");
    assert_eq!(buf.to_lines().as_slice()[0], "Hello Beautiful World");
    assert!(buf.is_dirty);

    buf.selection = Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 5),
        head: Position::new(crate::buffer::SourceLine::new(0), 15),
    };
    buf.insert_text("");
    assert_eq!(buf.to_lines().as_slice()[0], "Hello World");
    assert!(!buf.is_dirty);
}

#[test]
fn test_insert_text_crlf_normalization() {
    let mut buf = TextBuffer::from_str("line 1", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 6));
    buf.insert_text("\r\nline 2\r\nline 3");
    assert_eq!(buf.to_lines(), vec!["line 1", "line 2", "line 3"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 6)
    );

    let mut buf2 = TextBuffer::from_str("", None);
    buf2.insert_text("first\rsecond");
    assert_eq!(buf2.to_lines(), vec!["first", "second", ""]);
}

#[test]
fn test_outdent_partial_spaces_cursor() {
    let mut buf = TextBuffer::from_str("  indented text", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 10));
    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines().as_slice()[0], "indented text");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 8)
    );
}

#[test]
fn test_semantic_indent_nests_bullet_under_parent() {
    let mut buf = TextBuffer::from_str("- a\n- b", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));

    // tab_size 4 indents by 4 spaces
    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["- a", "    - b"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 4)
    );

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["- a", "- b"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );

    // tab_size 2 indents by 2 spaces
    buf.indent_lines_with_tab_size(2);
    assert_eq!(buf.to_lines(), vec!["- a", "  - b"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 2)
    );

    buf.outdent_lines_with_tab_size(2);
    assert_eq!(buf.to_lines(), vec!["- a", "- b"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );
}

#[test]
fn test_semantic_indent_ordered_uses_marker_width() {
    // tab_size 2 must still produce valid nesting for `1. ` parents (needs at least 3).
    let mut buf = TextBuffer::from_str("1. a\n2. b", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));

    buf.indent_lines_with_tab_size(2);
    assert_eq!(buf.to_lines(), vec!["1. a", "   2. b"]);

    buf.outdent_lines_with_tab_size(2);
    assert_eq!(buf.to_lines(), vec!["1. a", "2. b"]);

    // tab_size 4 cleanly steps by 4 spaces
    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["1. a", "    2. b"]);

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["1. a", "2. b"]);
}

#[test]
fn test_semantic_indent_task_list_and_roundtrip() {
    let mut buf = TextBuffer::from_str("- [ ] a\n- [ ] b", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));

    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["- [ ] a", "    - [ ] b"]);

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["- [ ] a", "- [ ] b"]);

    buf.indent_lines_with_tab_size(2);
    assert_eq!(buf.to_lines(), vec!["- [ ] a", "  - [ ] b"]);

    buf.outdent_lines_with_tab_size(2);
    assert_eq!(buf.to_lines(), vec!["- [ ] a", "- [ ] b"]);
}

#[test]
fn test_semantic_indent_inside_blockquote() {
    let mut buf = TextBuffer::from_str("> - a\n> - b", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));

    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["> - a", ">     - b"]);

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["> - a", "> - b"]);
}

#[test]
fn test_semantic_indent_multi_line_uniform_shift() {
    // Siblings indent together by tab_size (4).
    let mut buf = TextBuffer::from_str("- a\n- b\n- c", None);
    buf.set_selection(Selection::new(
        Position::new(crate::buffer::SourceLine::new(0), 0),
        Position::new(crate::buffer::SourceLine::new(2), 3),
    ));

    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["    - a", "    - b", "    - c"]);
    assert_eq!(
        buf.selection.anchor,
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 7)
    );

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["- a", "- b", "- c"]);
}

#[test]
fn test_semantic_indent_generic_fallback_and_undo() {
    let mut buf = TextBuffer::from_str("plain\n- b", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));

    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["    plain", "- b"]);

    buf.undo();
    assert_eq!(buf.to_lines(), vec!["plain", "- b"]);
}

#[test]
fn test_semantic_indent_mid_line_cursor_inserts_spaces() {
    let mut buf = TextBuffer::from_str("ab", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 1));

    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["a    b"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 5)
    );
}

#[test]
fn test_indent_multi_line_with_empty_lines() {
    let mut buf = TextBuffer::from_str("- a\n\n- b", None);
    buf.set_selection(Selection::new(
        Position::new(crate::buffer::SourceLine::new(0), 0),
        Position::new(crate::buffer::SourceLine::new(2), 3),
    ));
    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["    - a", "", "    - b"]);

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["- a", "", "- b"]);
}

#[test]
fn test_indent_cursor_before_insert_col_in_blockquote() {
    let mut buf = TextBuffer::from_str("> - a", None);
    // Cursor at col 0 (before '> ')
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
    buf.indent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec![">     - a"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["> - a"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );
}

#[test]
fn test_outdent_unicode_fullwidth_space_does_not_swallow_cjk() {
    // Full-width space '\u{3000}' is 3 UTF-8 bytes, 1 char.
    // Outdent must only strip ASCII indent characters (' ' or '\t') and never swallow CJK text.
    let mut buf = TextBuffer::from_str("\u{3000}中文测试", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 3));
    buf.outdent_lines_with_tab_size(4);
    assert_eq!(buf.to_lines(), vec!["\u{3000}中文测试"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 3)
    );

    let mut buf2 = TextBuffer::from_str("  \u{3000}中文测试", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 5));
    buf2.outdent_lines_with_tab_size(4);
    assert_eq!(buf2.to_lines(), vec!["\u{3000}中文测试"]);
    assert_eq!(
        buf2.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 3)
    );
}

#[test]
fn test_table_keyboard_navigation() {
    let initial_table = "| Col 1 | Col 2 |\n| :--- | :---: |\n| A | B |";
    let mut buf = TextBuffer::from_str(initial_table, None);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_tab_forward());
    assert_eq!(buf.selection.head.line, SourceLine::new(0));
    assert_eq!(buf.selection.head.col, 15);

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_tab_forward());
    assert_eq!(buf.selection.head.line, SourceLine::new(2));
    assert_eq!(buf.selection.head.col, 3);

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_tab_forward());
    assert_eq!(buf.selection.head.line, SourceLine::new(2));
    assert_eq!(buf.selection.head.col, 7);

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_tab_forward());
    assert_eq!(buf.to_lines().len(), 4);
    assert_eq!(buf.to_lines().as_slice()[3], "|  |  |");
    assert_eq!(buf.selection.head.line, SourceLine::new(3));

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_tab_backward());
    assert_eq!(buf.selection.head.line, SourceLine::new(2));
    assert_eq!(buf.selection.head.col, 7);

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_enter_next_row());
    assert_eq!(buf.selection.head.line, SourceLine::new(3));

    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_enter_next_row());
    assert_eq!(buf.to_lines().len(), 5);
    assert_eq!(buf.selection.head.line, SourceLine::new(4));
}

#[test]
fn test_table_backspace_at_cell_start() {
    let initial_table = "|  | World |\n| --- | --- |\n| A | B |";
    let mut buf = TextBuffer::from_str(initial_table, None);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));
    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_backspace());
    assert_eq!(buf.to_lines().as_slice()[0], "|  | World |");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 2)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 6));
    assert!(crate::markdown::LiveBuffer::new(&mut buf).table_backspace());
    assert_eq!(buf.to_lines().as_slice()[0], "|  | orld |");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 5)
    );
}

#[test]
fn test_table_arrow_key_cell_navigation() {
    let initial_table = "| Col 1 | Col 2 |\n| --- | --- |\n| A | B |";
    let mut buf = TextBuffer::from_str(initial_table, None);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));

    for _ in 0..5 {
        crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    }
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 7)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 10)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 7)
    );
}

#[test]
fn test_cjk_table_navigation_and_editing() {
    let initial_table = "| 特性 | 说明 |\n| --- | --- |\n| 高性能 | GPUI |";
    let mut buf = TextBuffer::from_str(initial_table, None);

    let cells = crate::markdown::table::parse_table_row_cells(&buf.to_lines().as_slice()[0]);
    assert_eq!(cells[0].col_range, (2, 4));
    assert_eq!(cells[1].col_range, (7, 9));

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 2));

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 3)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_right(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 7)
    );

    crate::markdown::LiveBuffer::new(&mut buf).move_left(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );

    buf.insert_text("列表");
    assert_eq!(buf.to_lines().as_slice()[0], "| 特性列表 | 说明 |");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 6)
    );
}

#[test]
fn test_block_elements_separated_by_empty_lines() {
    let mut buf = TextBuffer::new();

    buf.insert_text("# The title");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["# The title", "", "", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    buf.insert_text("something");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(
        buf.to_lines(),
        vec!["# The title", "", "something", "", "", ""]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );

    buf.insert_text("```rust");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(
        buf.to_lines(),
        vec![
            "# The title",
            "",
            "something",
            "",
            "```rust",
            "",
            "```",
            "",
            ""
        ]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(5), 0)
    );

    buf.insert_text("fn main() {");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("    0");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("}");
    assert_eq!(
        buf.to_lines(),
        vec![
            "# The title",
            "",
            "something",
            "",
            "```rust",
            "fn main() {",
            "    0",
            "}",
            "```",
            "",
            ""
        ]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(7), 1)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_line_below_block();
    assert_eq!(
        buf.to_lines(),
        vec![
            "# The title",
            "",
            "something",
            "",
            "```rust",
            "fn main() {",
            "    0",
            "}",
            "```",
            "",
            "",
            ""
        ]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(10), 0)
    );

    buf.insert_text("1. i1");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines().as_slice()[11], "2. ");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(11), 3)
    );
    buf.insert_text("i2");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines().as_slice()[12], "3. ");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(12), 3)
    );
    buf.insert_text("i3");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines().as_slice()[13], "4. ");

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines().as_slice()[13], "");
    assert_eq!(buf.to_lines().as_slice()[14], "");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(14), 0)
    );

    buf.insert_text("w");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("a");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("b");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("c");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("d");

    let expected_markdown = "# The title\n\nsomething\n\n```rust\nfn main() {\n    0\n}\n```\n\n1. i1\n2. i2\n3. i3\n\nw\n\na\n\nb\n\nc\n\nd\n";
    let content = buf.to_string_content();
    assert_eq!(content, expected_markdown);
}

#[test]
fn test_list_item_continuation_and_exit() {
    let mut buf = TextBuffer::new();
    buf.insert_text("- item1");
    assert_eq!(buf.to_lines(), vec!["- item1", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 7)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["- item1", "- ", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 2)
    );

    buf.insert_text("item2");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["- item1", "- item2", "- ", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 2)
    );

    let mut buf_backspace = buf.clone();
    crate::markdown::LiveBuffer::new(&mut buf_backspace).backspace();
    assert_eq!(
        buf_backspace.to_lines(),
        vec!["- item1", "- item2", "", "", ""]
    );
    assert_eq!(
        buf_backspace.selection.head,
        Position::new(crate::buffer::SourceLine::new(3), 0)
    );
    buf_backspace.insert_text("paragraph via backspace");
    assert_eq!(
        buf_backspace.to_string_content(),
        "- item1\n- item2\n\nparagraph via backspace\n"
    );

    let mut buf_enter = buf.clone();
    crate::markdown::LiveBuffer::new(&mut buf_enter).insert_newline();
    assert_eq!(buf_enter.to_lines(), vec!["- item1", "- item2", "", "", ""]);
    assert_eq!(
        buf_enter.selection.head,
        Position::new(crate::buffer::SourceLine::new(3), 0)
    );
    buf_enter.insert_text("paragraph via enter");
    assert_eq!(
        buf_enter.to_string_content(),
        "- item1\n- item2\n\nparagraph via enter\n"
    );
}

#[test]
fn test_enter_on_empty_separator_line_and_document_end() {
    let mut buf = TextBuffer::new();
    buf.insert_text("a");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("1. a");
    assert_eq!(buf.to_lines(), vec!["a", "", "1. a", ""]);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["a", "", "", "1. a", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(3), 4));
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["a", "", "", "1. a", "2. ", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 3)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["a", "", "", "1. a", "", "", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(5), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(
        buf.to_lines(),
        vec!["a", "", "", "1. a", "", "", "", "", ""]
    );
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(7), 0)
    );
}

#[test]
fn test_empty_document_enter() {
    let mut buf = TextBuffer::new();
    assert_eq!(buf.to_lines(), vec!["", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["", "", "", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["", "", "", "", "", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(4), 0)
    );

    let mut buf_nav = TextBuffer::new();
    assert_eq!(buf_nav.to_lines(), vec!["", ""]);
    crate::markdown::LiveBuffer::new(&mut buf_nav).move_down(false);
    assert_eq!(
        buf_nav.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    let mut buf_src = TextBuffer::new();
    assert_eq!(buf_src.to_lines(), vec!["", ""]);
    buf_src.insert_newline();
    assert_eq!(buf_src.to_lines(), vec!["", "", ""]);
    assert_eq!(
        buf_src.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 0)
    );
}

#[test]
fn test_select_all_delete_preserves_sentinel_lines() {
    let mut buf = TextBuffer::new();
    buf.insert_text("Some text in paragraph");
    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    buf.insert_text("Second paragraph");
    assert!(buf.to_lines().len() >= 2);

    buf.select_all();
    assert!(!buf.selection.is_empty());

    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines(), vec!["", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    buf.insert_text("# Heading 1");
    buf.select_all();
    crate::markdown::LiveBuffer::new(&mut buf).delete_forward();
    assert_eq!(buf.to_lines(), vec!["", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    buf.insert_text("1. Item 1\n2. Item 2");
    buf.select_all();
    buf.delete_lines();
    assert_eq!(buf.to_lines(), vec!["", ""]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );
}

#[test]
fn test_select_all_on_empty_buffer_keeps_empty_cursor_selection() {
    for mut buf in [TextBuffer::new(), TextBuffer::from_str("", None)] {
        buf.select_all();
        assert!(buf.selection().is_empty());
        assert_eq!(
            buf.cursor_pos(),
            Position::new(crate::buffer::SourceLine::new(0), 0)
        );
    }
}

#[test]
fn test_list_middle_enter_splits_list() {
    let mut buf = TextBuffer::from_str("1. a\n2. b\n3. c", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 4));

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["1. a", "2. ", "2. b", "3. c"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 3)
    );

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.to_lines(), vec!["1. a", "", "", "", "2. b", "3. c"]);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 0)
    );

    buf.insert_text("x");
    assert_eq!(buf.to_lines(), vec!["1. a", "", "x", "", "2. b", "3. c"]);
}

#[test]
fn test_typing_on_list_item_after_prefix() {
    let mut buf = TextBuffer::from_str("1. a\n2. a\n3. a\n4. b\n5. ", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(4), 3));
    buf.insert_text("c");
    assert_eq!(buf.to_lines().as_slice()[4], "5. c");
}

#[test]
fn test_undo_stack_max_bound_and_delta_efficiency() {
    let initial = (0..100)
        .map(|i| format!("Line {}", i))
        .collect::<Vec<_>>()
        .join("\n");
    let mut buf = TextBuffer::from_str(&initial, None);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(50), 6));
    buf.insert_text(" MODIFIED");
    assert_eq!(buf.to_lines().as_slice()[50], "Line 5 MODIFIED0");

    let last_step = buf.undo_stack.back().expect("expected undo step");
    assert_eq!(last_step.start_line, crate::buffer::SourceLine::new(50));
    assert_eq!(last_step.old_lines.to_lines(), vec!["Line 50"]);
    assert_eq!(last_step.new_lines.to_lines(), vec!["Line 5 MODIFIED0"]);

    buf.undo();
    assert_eq!(buf.to_lines().as_slice()[50], "Line 50");
    assert!(!buf.is_dirty);

    buf.redo();
    assert_eq!(buf.to_lines().as_slice()[50], "Line 5 MODIFIED0");
    assert!(buf.is_dirty);

    for i in 0..1050 {
        buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0));
        buf.insert_text(&format!("{}", i % 10));
    }
    assert!(buf.undo_stack.len() <= MAX_UNDO_STEPS);
}

#[test]
fn test_utf16_offset_mapping_roundtrip() {
    let content = "First Line\n第二行 中文\nThird 🚀 Rocket\nEnd";
    let buf = TextBuffer::from_str(content, None);

    for (line_idx, line) in buf.to_lines().iter().enumerate() {
        for col in 0..=line.chars().count() {
            let pos = Position::new(SourceLine::new(line_idx), col);
            let source_pos = crate::buffer::SourcePosition::from_position(pos);
            let offset = buf.pos_to_utf16_offset(source_pos);
            let recovered_pos = buf.utf16_offset_to_pos(offset);
            assert_eq!(source_pos, recovered_pos);
        }
    }
}

#[test]
fn test_word_count_and_char_count_metrics() {
    let content = "The quick brown fox\njumps over\n\nthe lazy dog";
    let buf = TextBuffer::from_str(content, None);
    assert_eq!(buf.word_count(), 9);
    assert_eq!(buf.char_count(), content.chars().count());
}

#[test]
fn test_incremental_char_count() {
    let mut buf = TextBuffer::new();
    assert_eq!(buf.char_count(), 0);

    buf.insert_text("Hello");
    assert_eq!(buf.char_count(), buf.to_string_content().chars().count());

    crate::markdown::LiveBuffer::new(&mut buf).insert_newline();
    assert_eq!(buf.char_count(), buf.to_string_content().chars().count());

    buf.insert_text("World\nTest");
    assert_eq!(buf.char_count(), buf.to_string_content().chars().count());

    buf.undo();
    assert_eq!(buf.char_count(), buf.to_string_content().chars().count());

    buf.redo();
    assert_eq!(buf.char_count(), buf.to_string_content().chars().count());

    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.char_count(), buf.to_string_content().chars().count());
}

#[test]
fn test_set_cursor_clears_column_goal() {
    let mut buf = TextBuffer::from_str("Hello World Long Line\nShort\nAnother Long Line", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 15));

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(1), 5)
    );
    assert_eq!(buf.column_goal, Some(15));

    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(1), 2));
    assert_eq!(buf.column_goal, None);

    crate::markdown::LiveBuffer::new(&mut buf).move_down(false);
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(2), 2)
    );
    assert_eq!(buf.column_goal, Some(2));
}

#[test]
fn test_empty_document_roundtrip() {
    let buf = TextBuffer::new();
    assert!(buf.is_empty());
    let exported = buf.to_string_content();
    assert_eq!(exported, "");

    let roundtrip_buf = TextBuffer::from_str(&exported, None);
    assert!(roundtrip_buf.is_empty());
    assert_eq!(roundtrip_buf.to_string_content(), "");
}

#[test]
fn test_undo_coalescing() {
    let mut buf = TextBuffer::new();
    buf.insert_text("a");
    buf.insert_text("b");
    buf.insert_text("c");

    assert_eq!(buf.undo_stack.len(), 1);
    assert_eq!(buf.to_lines().as_slice()[0], "abc");

    buf.undo();
    assert_eq!(buf.to_lines().as_slice()[0], "");
    assert_eq!(buf.undo_stack.len(), 0);

    buf.redo();
    assert_eq!(buf.to_lines().as_slice()[0], "abc");

    buf.insert_text(" ");
    buf.insert_text("d");
    assert_eq!(buf.undo_stack.len(), 2);
    assert_eq!(buf.to_lines().as_slice()[0], "abc d");

    buf.undo();
    assert_eq!(buf.to_lines().as_slice()[0], "abc");
    assert_eq!(buf.undo_stack.len(), 1);

    buf.undo();
    assert_eq!(buf.to_lines().as_slice()[0], "");
    assert_eq!(buf.undo_stack.len(), 0);
}

#[test]
fn test_backspace_with_cjk_characters() {
    let mut buf = TextBuffer::from_str("  哈哈", None);
    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 4));
    crate::markdown::LiveBuffer::new(&mut buf).backspace();
    assert_eq!(buf.to_lines().as_slice()[0], "  哈");
    assert_eq!(
        buf.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 3)
    );

    let mut buf2 = TextBuffer::from_str("    哈", None);
    buf2.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 4));
    crate::markdown::LiveBuffer::new(&mut buf2).backspace();
    assert_eq!(buf2.to_lines().as_slice()[0], "哈");
    assert_eq!(
        buf2.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    let mut buf3 = TextBuffer::from_str("    哈", None);
    buf3.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 5));
    crate::markdown::LiveBuffer::new(&mut buf3).backspace();
    assert_eq!(buf3.to_lines().as_slice()[0], "    ");
    assert_eq!(
        buf3.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );

    let mut buf4 = TextBuffer::from_str("# 哈", None);
    buf4.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 1));
    crate::markdown::LiveBuffer::new(&mut buf4).backspace();
    assert_eq!(buf4.to_lines().as_slice()[0], "哈");
    assert_eq!(
        buf4.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    let mut buf5 = TextBuffer::from_str("- [ ] 任务", None);
    buf5.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 6));
    crate::markdown::LiveBuffer::new(&mut buf5).backspace();
    assert_eq!(buf5.to_lines().as_slice()[0], "任务");
    assert_eq!(
        buf5.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );

    let mut buf6 = TextBuffer::from_str("\u{3000}哈哈", None);
    buf6.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 3));
    crate::markdown::LiveBuffer::new(&mut buf6).backspace();
    assert_eq!(buf6.to_lines().as_slice()[0], "\u{3000}哈");
    assert_eq!(
        buf6.selection.head,
        Position::new(crate::buffer::SourceLine::new(0), 2)
    );
}

#[test]
fn test_memoized_word_count() {
    let mut buf = TextBuffer::from_str("one two three\nfour five", None);
    assert_eq!(buf.word_count(), 5);
    assert_eq!(buf.word_count(), 5);

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 9));
    buf.insert_text(" six seven");
    assert_eq!(buf.word_count(), 7);

    buf.undo();
    assert_eq!(buf.word_count(), 5);

    buf.redo();
    assert_eq!(buf.word_count(), 7);
}

#[test]
fn test_edit_delta_tracking() {
    use crate::buffer::EditDelta;

    let mut buf = TextBuffer::from_str("line 0\nline 1\nline 2", None);
    assert_eq!(buf.last_edit_delta, None);

    buf.record_single_line_edit(crate::buffer::SourceLine::new(1), |line, _| {
        line.push_str(" modified");
    });
    assert_eq!(
        buf.last_edit_delta,
        Some(EditDelta {
            start_line: crate::buffer::SourceLine::new(1),
            old_line_count: 1,
            new_line_count: 1,
        })
    );

    buf.selection = Selection::cursor(Position::new(crate::buffer::SourceLine::new(1), 0));
    buf.insert_text("split\nacross\n");
    let delta = buf.last_edit_delta.unwrap();
    assert_eq!(delta.start_line, crate::buffer::SourceLine::new(1));

    buf.undo();
    assert!(buf.last_edit_delta.is_some());

    buf.redo();
    assert!(buf.last_edit_delta.is_some());
}

#[test]
fn test_buffer_accessors() {
    let mut buf = TextBuffer::from_str("hello world", Some(std::path::PathBuf::from("test.md")));

    assert_eq!(buf.file_path(), Some(std::path::Path::new("test.md")));
    assert_eq!(
        buf.file_path_buf(),
        Some(std::path::PathBuf::from("test.md"))
    );
    assert!(!buf.is_dirty());
    assert_eq!(buf.version(), 0);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(0), 0)
    );
    assert_eq!(
        buf.selection(),
        Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 0))
    );
    assert_eq!(buf.last_edit_delta(), None);

    buf.insert_text("foo ");
    assert!(buf.is_dirty());
    assert!(buf.version() > 0);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(0), 4)
    );
    assert!(buf.last_edit_delta().is_some());

    buf.set_file_path(Some(std::path::PathBuf::from("renamed.md")));
    assert_eq!(buf.file_path(), Some(std::path::Path::new("renamed.md")));
    buf.set_file_path(None);
    assert_eq!(buf.file_path(), None);

    buf.column_goal = Some(99);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(100), 500));
    assert_eq!(buf.column_goal, None);
    assert_eq!(
        buf.cursor_pos(),
        Position::new(crate::buffer::SourceLine::new(0), 15)
    );

    buf.column_goal = Some(50);
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(100), 200),
        head: Position::new(crate::buffer::SourceLine::new(200), 300),
    });
    assert_eq!(buf.column_goal, None);
    assert_eq!(
        buf.selection().anchor,
        Position::new(crate::buffer::SourceLine::new(0), 15)
    );
    assert_eq!(
        buf.selection().head,
        Position::new(crate::buffer::SourceLine::new(0), 15)
    );
}

#[test]
fn rope_backed_line_access_and_range_edit_roundtrip() {
    let mut buf = TextBuffer::from_str("alpha\n你好beta\nomega", None);

    assert_eq!(
        buf.line_text(crate::buffer::SourceLine::new(1)).as_deref(),
        Some("你好beta")
    );
    assert_eq!(buf.to_lines(), vec!["alpha", "你好beta", "omega"]);

    buf.replace_range(
        (
            Position::new(crate::buffer::SourceLine::new(1), 1),
            Position::new(crate::buffer::SourceLine::new(2), 2),
        ),
        "X\nY",
    );
    assert_eq!(buf.to_string_normalized(), "alpha\n你X\nYega");

    buf.undo();
    assert_eq!(buf.to_string_normalized(), "alpha\n你好beta\nomega");
    buf.redo();
    assert_eq!(buf.to_string_normalized(), "alpha\n你X\nYega");
}

#[test]
fn local_line_range_edit_updates_only_the_requested_range_and_roundtrips_history() {
    let mut buf = TextBuffer::from_str("first\nsecond\nthird\nfourth", None);
    let cursor_after = Selection::cursor(Position::new(crate::buffer::SourceLine::new(2), 3));

    buf.replace_line_range(
        crate::buffer::SourceLine::new(1),
        2,
        vec!["updated".to_string()],
        cursor_after,
    );

    assert_eq!(buf.to_lines(), vec!["first", "updated", "fourth"]);
    assert_eq!(buf.selection(), cursor_after);
    assert_eq!(
        buf.last_edit_delta.unwrap().start_line,
        crate::buffer::SourceLine::new(1)
    );
    assert_eq!(buf.last_edit_delta.unwrap().old_line_count, 2);
    assert_eq!(buf.last_edit_delta.unwrap().new_line_count, 1);

    buf.undo();
    assert_eq!(buf.to_lines(), vec!["first", "second", "third", "fourth"]);

    buf.redo();
    assert_eq!(buf.to_lines(), vec!["first", "updated", "fourth"]);
}

#[test]
fn local_line_range_edit_preserves_empty_document_state_through_history() {
    let mut buf = TextBuffer::new();
    let cursor_after = Selection::cursor(Position::new(crate::buffer::SourceLine::new(0), 4));

    buf.replace_line_range(
        crate::buffer::SourceLine::new(0),
        1,
        vec!["text".to_string()],
        cursor_after,
    );
    assert_eq!(buf.to_string_normalized(), "text\n");
    assert_eq!(buf.selection(), cursor_after);

    buf.undo();
    assert!(buf.is_empty());
    assert_eq!(buf.to_string_normalized(), "");

    buf.redo();
    assert_eq!(buf.to_string_normalized(), "text\n");
    assert!(!buf.is_empty());
}

#[test]
fn deleting_all_lines_restores_empty_document_on_undo() {
    let mut buf = TextBuffer::from_str("first\nsecond", None);
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(0), 0),
        head: Position::new(crate::buffer::SourceLine::new(1), 6),
    });

    buf.delete_lines();
    assert!(buf.is_empty());
    assert_eq!(buf.to_string_normalized(), "");

    buf.undo();
    assert_eq!(buf.to_string_normalized(), "first\nsecond");

    buf.redo();
    assert!(buf.is_empty());
}

#[test]
fn rope_line_access_preserves_chunked_long_lines() {
    let long_line = "x".repeat(128 * 1024);
    let content = format!("{long_line}\nlast");
    let buf = TextBuffer::from_str(&content, None);

    assert_eq!(
        buf.line(crate::buffer::SourceLine::new(0)).as_deref(),
        Some(long_line.as_str())
    );
    assert_eq!(
        buf.line_len(crate::buffer::SourceLine::new(0)),
        long_line.len()
    );
    assert_eq!(
        buf.line_text(crate::buffer::SourceLine::new(1)).as_deref(),
        Some("last")
    );
}

#[test]
fn source_lines_preserve_unicode_chunk_boundaries_and_empty_document_lines() {
    use crate::buffer::LineSource;
    use std::borrow::Cow;

    let long_line = "跨越 Rope 块的内容🙂".repeat(1000);
    let content = format!("短行🙂\r\n{long_line}\r\n尾行\r\n");
    let buf = TextBuffer::from_str(&content, None);
    let lines: Vec<_> = buf.source_lines().collect();
    assert_eq!(lines, vec!["短行🙂", long_line.as_str(), "尾行", ""]);
    assert!(matches!(lines[0], Cow::Borrowed(_)));
    assert!(matches!(lines[1], Cow::Owned(_)));
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(
            *line,
            buf.source_line(crate::buffer::SourceLine::new(index))
        );
    }

    for text in ["", "\n", "\n\n", "你好", "你好\n"] {
        let buf = TextBuffer::from_str(text, None);
        assert_eq!(buf.source_lines().count(), buf.line_count());
        assert_eq!(buf.source_lines().collect::<Vec<_>>(), buf.to_lines());
    }
}

#[test]
fn test_dirty_state_after_undo_and_new_edit() {
    let mut buf = TextBuffer::from_str("initial", None);
    assert!(!buf.is_dirty());

    buf.insert_text(" edit1");
    assert!(buf.is_dirty());
    let v1 = buf.version();

    buf.mark_as_saved();
    assert!(!buf.is_dirty());

    buf.undo();
    assert!(buf.is_dirty());

    buf.insert_text(" edit2");
    assert_eq!(buf.version(), v1);

    buf.update_dirty_state();
    assert!(buf.is_dirty());
}

#[test]
fn test_word_count_cache_after_undo_and_edit() {
    let mut buf = TextBuffer::from_str("initial", None);
    buf.set_cursor(Position::new(crate::buffer::SourceLine::new(0), 7));
    let v0 = buf.version();
    assert_eq!(buf.word_count(), 1);

    buf.insert_text(" two three");
    assert_eq!(buf.word_count(), 3);
    let v1 = buf.version();

    buf.undo();
    assert_eq!(buf.version(), v0);
    assert_eq!(buf.word_count(), 1);

    buf.insert_text("X");
    assert_eq!(buf.version(), v1);
    assert_eq!(buf.word_count(), 1);
}

#[test]
fn test_single_newline_roundtrip() {
    let buf = TextBuffer::from_str("\n", None);
    assert!(!buf.is_empty());
    assert_eq!(buf.char_count(), 1);
    assert_eq!(buf.to_string_content(), "\n");

    let empty_buf = TextBuffer::from_str("", None);
    assert!(empty_buf.is_empty());
    assert_eq!(empty_buf.char_count(), 0);
    assert_eq!(empty_buf.to_string_content(), "");
}

#[test]
fn test_async_save_snapshot_with_concurrent_edits() {
    let mut buf = TextBuffer::from_str("Initial content", None);
    buf.insert_text(" - modified");
    assert!(buf.is_dirty());

    let snapshot = buf.saved_baseline_snapshot();

    buf.insert_text(" while saving");
    assert!(buf.is_dirty());

    buf.mark_saved_as(snapshot);
    assert!(buf.is_dirty());

    buf.undo();
    assert!(!buf.is_dirty());
}

#[test]
fn test_utf16_selection_and_ime_mark_helpers() {
    // "a😀b\ncd" -> 'a'(1), '😀'(2), 'b'(1), '\n'(1), 'c'(1), 'd'(1)
    let mut buf = TextBuffer::from_str("a😀b\ncd", None);
    buf.set_selection(Selection {
        anchor: Position::new(crate::buffer::SourceLine::new(1), 1), // offset 6 ('c'|'d')
        head: Position::new(crate::buffer::SourceLine::new(0), 1),   // offset 1 ('a'|'😀')
    });

    let (range, reversed) = buf.selected_utf16_range();
    assert_eq!(range, 1..6);
    assert!(reversed);

    // Mid-surrogate offset (2 is inside '😀' at 1..3) snaps to code-point start (1)
    let (text, adjusted) = buf.text_for_utf16_range(2..6);
    assert_eq!(adjusted, 1..6);
    assert_eq!(text, "😀b\nc");

    // IME preedit replacement & sub-selection clamping
    let marked = buf.replace_and_mark_utf16(Some(1..3), None, "ni", Some(0..10));
    assert_eq!(marked, Some(1..3));
    assert_eq!(buf.to_string_content(), "anib\ncd");
    assert_eq!(
        buf.selection(),
        Selection {
            anchor: Position::new(crate::buffer::SourceLine::new(0), 1),
            head: Position::new(crate::buffer::SourceLine::new(0), 3),
        }
    );

    // Subsequent IME commit falls back to marked_range when range_utf16 is None
    let resolved = buf.select_utf16_range(None, marked);
    assert_eq!(resolved, 1..3);
    buf.insert_text("你");
    assert_eq!(buf.to_string_content(), "a你b\ncd");
}

#[test]
fn test_line_ending_detection_and_preservation() {
    use super::LineEnding;

    let lf_buf = TextBuffer::from_str("line 1\nline 2", None);
    assert_eq!(lf_buf.line_ending(), LineEnding::Lf);
    assert_eq!(lf_buf.to_string_content(), "line 1\nline 2");

    let crlf_buf = TextBuffer::from_str("line 1\r\nline 2", None);
    assert_eq!(crlf_buf.line_ending(), LineEnding::CrLf);
    assert_eq!(crlf_buf.to_string_content(), "line 1\r\nline 2");
    assert_eq!(crlf_buf.to_string_normalized(), "line 1\nline 2");
}

#[test]
fn test_text_in_range() {
    let buf = TextBuffer::from_str("hello world\nsecond line", None);
    assert_eq!(
        buf.text_in_range((
            Position::new(crate::buffer::SourceLine::new(0), 0),
            Position::new(crate::buffer::SourceLine::new(0), 5)
        )),
        "hello"
    );
    assert_eq!(
        buf.text_in_range((
            Position::new(crate::buffer::SourceLine::new(0), 6),
            Position::new(crate::buffer::SourceLine::new(1), 6)
        )),
        "world\nsecond"
    );
}

#[test]
fn test_replace_range_single_line_and_undo() {
    let mut buf = TextBuffer::from_str("hello world", None);
    let new_pos = buf.replace_range(
        (
            Position::new(crate::buffer::SourceLine::new(0), 0),
            Position::new(crate::buffer::SourceLine::new(0), 5),
        ),
        "goodbye",
    );
    assert_eq!(buf.to_string_content(), "goodbye world");
    assert_eq!(new_pos, Position::new(crate::buffer::SourceLine::new(0), 7));

    buf.undo();
    assert_eq!(buf.to_string_content(), "hello world");
}

#[test]
fn test_replace_range_multi_line_and_undo() {
    let mut buf = TextBuffer::from_str("line 1\nline 2\nline 3", None);
    let new_pos = buf.replace_range(
        (
            Position::new(crate::buffer::SourceLine::new(0), 4),
            Position::new(crate::buffer::SourceLine::new(2), 4),
        ),
        " A\nline B\nline C",
    );
    assert_eq!(buf.to_string_content(), "line A\nline B\nline C 3");
    assert_eq!(new_pos, Position::new(crate::buffer::SourceLine::new(2), 6));

    buf.undo();
    assert_eq!(buf.to_string_content(), "line 1\nline 2\nline 3");
}

#[test]
fn test_replace_all_matches_atomic_undo() {
    use crate::search::{SearchOptions, SearchQuery};
    use std::sync::atomic::AtomicBool;

    let mut buf = TextBuffer::from_str("aaa bbb aaa ccc aaa", None);
    let query = SearchQuery::new("aaa", SearchOptions::default()).unwrap();
    let cancel = AtomicBool::new(false);
    let prepared = buf
        .replace_all_snapshot()
        .compute_replace(&query, "xxx", &cancel)
        .unwrap()
        .unwrap();
    let count = buf.apply_prepared_replace(prepared);
    assert_eq!(count, 3);
    assert_eq!(buf.to_string_content(), "xxx bbb xxx ccc xxx");

    // Single undo restores all 3 matches atomically
    buf.undo();
    assert_eq!(buf.to_string_content(), "aaa bbb aaa ccc aaa");

    // Redo re-applies all 3 matches atomically
    buf.redo();
    assert_eq!(buf.to_string_content(), "xxx bbb xxx ccc xxx");
}

#[test]
fn test_replace_all_matches_clearing_document_and_zero_materialization() {
    use crate::search::{SearchOptions, SearchQuery};
    use std::sync::atomic::AtomicBool;

    let mut content = String::new();
    for i in 0..5_000 {
        if i == 10 || i == 4_990 {
            content.push_str("needle target line\n");
        } else {
            content.push_str("plain unchanged line\n");
        }
    }
    let mut buf = TextBuffer::from_str(&content, None);
    let materializations_before = buf.full_line_materializations();
    let query = SearchQuery::new("needle", SearchOptions::default()).unwrap();
    let cancel = AtomicBool::new(false);
    let prepared = buf
        .replace_all_snapshot()
        .compute_replace(&query, "REPLACED", &cancel)
        .unwrap()
        .unwrap();
    let count = buf.apply_prepared_replace(prepared);
    assert_eq!(count, 2);
    assert_eq!(buf.full_line_materializations(), materializations_before);
    assert_eq!(
        buf.line_text(SourceLine::new(10)).as_deref(),
        Some("REPLACED target line")
    );
    assert_eq!(
        buf.line_text(SourceLine::new(4_990)).as_deref(),
        Some("REPLACED target line")
    );

    // Clearing the entire buffer via replace_all normalizes to empty sentinel lines cleanly.
    let mut clear_buf = TextBuffer::from_str("gone\ngone", None);
    let clear_query = SearchQuery::new("gone", SearchOptions::default()).unwrap();
    let prepared_clear = clear_buf
        .replace_all_snapshot()
        .compute_replace(&clear_query, "", &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(clear_buf.apply_prepared_replace(prepared_clear), 2);
    assert!(clear_buf.is_empty());
    clear_buf.undo();
    assert_eq!(clear_buf.to_string_content(), "gone\ngone");
    clear_buf.redo();
    assert!(clear_buf.is_empty());
}
