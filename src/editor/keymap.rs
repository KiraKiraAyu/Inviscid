use crate::buffer::Position;
use crate::editor::element::EditorElement;
use gpui::*;

use super::actions::*;
use super::{Editor, RenderMode};

const PAGE_SCROLL_LINES: usize = 15;

impl Editor {
    fn run_cursor_action<F>(&mut self, cx: &mut Context<Self>, track_edits: bool, f: F)
    where
        F: FnOnce(&mut Editor),
    {
        self.pixel_column_goal = None;
        let is_source = self.render_mode == RenderMode::Source;
        if !is_source {
            crate::markdown::normalize_buffer_math_cursor(&mut self.buffer);
        }
        if track_edits {
            self.track_buffer_change(cx, f);
        } else {
            let prev_head = self.buffer.cursor_pos();
            f(self);
            if self.buffer.cursor_pos() != prev_head {
                cx.emit(super::EditorEvent::CursorMoved);
            }
        }
        if !is_source {
            crate::markdown::normalize_buffer_math_cursor(&mut self.buffer);
        }
        self.scroll_to_cursor();
        self.start_scroll_animation_if_needed(cx);
        self.reset_cursor_blink(cx);
        cx.notify();
    }

    pub fn perform_edit<F>(&mut self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(&mut Editor),
    {
        if !self.can_edit() {
            return;
        }
        self.run_cursor_action(cx, true, f);
    }

    pub(crate) fn perform_navigation<F>(&mut self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(&mut Editor),
    {
        if !self.is_editable() || (self.is_loading && self.buffer.is_empty()) {
            return;
        }
        let can_edit = self.can_edit();
        self.run_cursor_action(cx, can_edit, f);
    }

    fn navigate_left(&mut self, select: bool, cx: &mut Context<Self>) {
        self.perform_navigation(cx, |this| {
            if this.render_mode == RenderMode::Source {
                this.buffer.move_left(select);
            } else {
                crate::markdown::LiveBuffer::new(&mut this.buffer).move_left(select);
            }
        });
    }

    fn navigate_right(&mut self, select: bool, cx: &mut Context<Self>) {
        self.perform_navigation(cx, |this| {
            let can_edit = this.can_edit();
            if this.render_mode == RenderMode::Source {
                this.buffer.move_right(select);
            } else {
                crate::markdown::LiveBuffer::new(&mut this.buffer)
                    .allow_trailing_fence_newline(can_edit)
                    .move_right(select);
            }
        });
    }

    fn navigate_line_start(&mut self, select: bool, cx: &mut Context<Self>) {
        self.perform_navigation(cx, |this| {
            if this.render_mode == RenderMode::Source {
                this.buffer.move_to_line_start(select);
            } else {
                crate::markdown::LiveBuffer::new(&mut this.buffer).move_to_line_start(select);
            }
        });
    }

    fn move_by_page(&mut self, select: bool, down: bool) {
        let pos = self.buffer.cursor_pos();
        let target_line = if down {
            (pos.line + PAGE_SCROLL_LINES).min(crate::buffer::SourceLine::new(
                self.buffer.line_count().saturating_sub(1),
            ))
        } else {
            pos.line.saturating_sub(PAGE_SCROLL_LINES)
        };
        let col = self.buffer.line_len(target_line).min(pos.col);
        self.buffer
            .update_cursor(select, Position::new(target_line, col));
    }

    pub(crate) fn navigate_vertical(
        &mut self,
        is_up: bool,
        is_shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() || (self.is_loading && self.buffer.is_empty()) {
            return;
        }
        let prev_head = self.buffer.cursor_pos();
        if is_up {
            self.move_up(is_shift, window);
        } else {
            self.move_down(is_shift, window);
        }
        if self.buffer.cursor_pos() != prev_head {
            cx.emit(super::EditorEvent::CursorMoved);
        }
        self.scroll_to_cursor();
        self.start_scroll_animation_if_needed(cx);
        self.reset_cursor_blink(cx);
        cx.notify();
    }

    pub(crate) fn register_actions(
        element: Stateful<EditorElement>,
        cx: &Context<Editor>,
    ) -> Stateful<EditorElement> {
        element
            .on_action(cx.listener(|this, _: &UndoAction, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &RedoAction, _, cx| this.redo(cx)))
            .on_action(cx.listener(|this, _: &CutAction, _, cx| this.cut(cx)))
            .on_action(cx.listener(|this, _: &CopyAction, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &PasteAction, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                this.navigate_left(false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.navigate_left(true, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveRight, _, cx| {
                this.navigate_right(false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.navigate_right(true, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveUp, window, cx| {
                this.navigate_vertical(true, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectUp, window, cx| {
                this.navigate_vertical(true, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveDown, window, cx| {
                this.navigate_vertical(false, false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectDown, window, cx| {
                this.navigate_vertical(false, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToPreviousWord, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_previous_word(false));
            }))
            .on_action(cx.listener(|this, _: &SelectToPreviousWord, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_previous_word(true));
            }))
            .on_action(cx.listener(|this, _: &MoveToNextWord, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_next_word(false));
            }))
            .on_action(cx.listener(|this, _: &SelectToNextWord, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_next_word(true));
            }))
            .on_action(cx.listener(|this, _: &MoveToBeginningOfLine, _, cx| {
                this.navigate_line_start(false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToBeginningOfLine, _, cx| {
                this.navigate_line_start(true, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToEndOfLine, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_line_end(false));
            }))
            .on_action(cx.listener(|this, _: &SelectToEndOfLine, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_line_end(true));
            }))
            .on_action(cx.listener(|this, _: &MoveToBeginningOfDocument, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_doc_start(false));
            }))
            .on_action(cx.listener(|this, _: &SelectToBeginningOfDocument, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_doc_start(true));
            }))
            .on_action(cx.listener(|this, _: &MoveToEndOfDocument, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_doc_end(false));
            }))
            .on_action(cx.listener(|this, _: &SelectToEndOfDocument, _, cx| {
                this.perform_navigation(cx, |this| this.buffer.move_to_doc_end(true));
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.perform_navigation(cx, |this| this.move_by_page(false, false));
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                this.perform_navigation(cx, |this| this.move_by_page(true, false));
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.perform_navigation(cx, |this| this.move_by_page(false, true));
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                this.perform_navigation(cx, |this| this.move_by_page(true, true));
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, _, cx| {
                this.perform_edit(cx, |this| this.buffer.move_lines_up());
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, _, cx| {
                this.perform_edit(cx, |this| this.buffer.move_lines_down());
            }))
            .on_action(cx.listener(|this, _: &DuplicateLineUp, _, cx| {
                this.perform_edit(cx, |this| this.buffer.duplicate_lines_up());
            }))
            .on_action(cx.listener(|this, _: &DuplicateLineDown, _, cx| {
                this.perform_edit(cx, |this| this.buffer.duplicate_lines_down());
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, _, cx| {
                this.perform_edit(cx, |this| this.buffer.delete_lines());
            }))
            .on_action(cx.listener(|this, _: &ToggleComment, _, cx| {
                this.perform_edit(cx, |this| this.buffer.toggle_comment());
            }))
            .on_action(cx.listener(|this, _: &Indent, _, cx| {
                this.perform_edit(cx, |this| {
                    if this.render_mode == RenderMode::Source
                        || !crate::markdown::LiveBuffer::new(&mut this.buffer).table_tab_forward()
                    {
                        this.buffer.indent_lines_with_tab_size(4);
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &Outdent, _, cx| {
                this.perform_edit(cx, |this| {
                    if this.render_mode == RenderMode::Source
                        || !crate::markdown::LiveBuffer::new(&mut this.buffer).table_tab_backward()
                    {
                        this.buffer.outdent_lines_with_tab_size(4);
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &Newline, _, cx| {
                this.perform_edit(cx, |this| {
                    if this.render_mode == RenderMode::Source {
                        this.buffer.insert_newline();
                    } else {
                        let mut live = crate::markdown::LiveBuffer::new(&mut this.buffer);
                        if !live.table_enter_next_row() {
                            live.insert_newline();
                        }
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &NewlineBelow, _, cx| {
                this.perform_edit(cx, |this| {
                    this.buffer.insert_newline_below();
                });
            }))
            .on_action(cx.listener(|this, _: &NewlineBelowBlock, _, cx| {
                this.perform_edit(cx, |this| {
                    crate::markdown::LiveBuffer::new(&mut this.buffer).insert_line_below_block();
                });
            }))
            .on_action(cx.listener(|this, _: &NewlineAbove, _, cx| {
                this.perform_edit(cx, |this| {
                    this.buffer.insert_newline_above();
                });
            }))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| {
                this.perform_edit(cx, |this| {
                    if this.render_mode == RenderMode::Source {
                        this.buffer.backspace();
                    } else {
                        let mut live = crate::markdown::LiveBuffer::new(&mut this.buffer);
                        if !live.table_backspace() {
                            live.backspace();
                        }
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &Delete, _, cx| {
                this.perform_edit(cx, |this| {
                    if this.render_mode == RenderMode::Source {
                        this.buffer.delete_forward();
                    } else {
                        crate::markdown::LiveBuffer::new(&mut this.buffer).delete_forward();
                    }
                });
            }))
            .on_action(cx.listener(|this, _: &DeleteToPreviousWord, _, cx| {
                this.perform_edit(cx, |this| {
                    this.buffer.delete_to_previous_word();
                });
            }))
            .on_action(cx.listener(|this, _: &DeleteToNextWord, _, cx| {
                this.perform_edit(cx, |this| {
                    this.buffer.delete_to_next_word();
                });
            }))
    }
}
