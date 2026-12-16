use crate::buffer::Position;
use crate::editor::element::EditorElement;
use gpui::*;

use super::actions::*;
use super::{Editor, RenderMode};

const PAGE_SCROLL_LINES: usize = 15;

#[derive(Clone, Copy)]
enum EditCommand {
    Undo,
    Redo,
    MoveLinesUp,
    MoveLinesDown,
    DuplicateLinesUp,
    DuplicateLinesDown,
    DeleteLines,
    ToggleComment,
    Indent,
    Outdent,
    Newline,
    NewlineBelow,
    NewlineBelowBlock,
    NewlineAbove,
    Backspace,
    DeleteForward,
    DeleteToPreviousWord,
    DeleteToNextWord,
}

#[derive(Clone, Copy)]
enum NavCommand {
    MoveLeft { select: bool },
    MoveRight { select: bool },
    MoveToLineStart { select: bool },
    MoveToLineEnd { select: bool },
    MoveToPreviousWord { select: bool },
    MoveToNextWord { select: bool },
    MoveToDocStart { select: bool },
    MoveToDocEnd { select: bool },
    PageUp { select: bool },
    PageDown { select: bool },
}

impl Editor {
    fn run_cursor_action<F>(
        &mut self,
        cx: &mut Context<Self>,
        track_edits: bool,
        commit_on_leave: bool,
        f: F,
    ) where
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
        if commit_on_leave {
            self.commit_pending_block_trigger_if_left(cx);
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
        self.run_cursor_action(cx, true, true, f);
    }

    pub(crate) fn perform_history_edit<F>(&mut self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(&mut Editor),
    {
        if !self.can_edit() {
            return;
        }
        self.run_cursor_action(cx, true, false, f);
    }

    pub(crate) fn perform_navigation<F>(&mut self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(&mut Editor),
    {
        if !self.is_editable() || (self.is_loading && self.buffer.is_empty()) {
            return;
        }
        let can_edit = self.can_edit();
        self.run_cursor_action(cx, can_edit, true, f);
    }

    fn move_by_page_source(&mut self, select: bool, down: bool) {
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

    fn dispatch_edit(&mut self, cmd: EditCommand, cx: &mut Context<Self>) {
        match cmd {
            EditCommand::Undo => self.undo(cx),
            EditCommand::Redo => self.redo(cx),
            _ => self.perform_edit(cx, |this| match this.render_mode {
                RenderMode::Source => match cmd {
                    EditCommand::Undo | EditCommand::Redo => unreachable!(),
                    EditCommand::MoveLinesUp => this.buffer.move_lines_up(),
                    EditCommand::MoveLinesDown => this.buffer.move_lines_down(),
                    EditCommand::DuplicateLinesUp => this.buffer.duplicate_lines_up(),
                    EditCommand::DuplicateLinesDown => this.buffer.duplicate_lines_down(),
                    EditCommand::DeleteLines => this.buffer.delete_lines(),
                    EditCommand::ToggleComment => this.buffer.toggle_comment(),
                    EditCommand::Indent => this.buffer.indent_lines_with_tab_size(4),
                    EditCommand::Outdent => this.buffer.outdent_lines_with_tab_size(4),
                    EditCommand::Newline => this.buffer.insert_newline(),
                    EditCommand::NewlineBelow => this.buffer.insert_newline_below(),
                    EditCommand::NewlineBelowBlock => {
                        crate::markdown::LiveBuffer::new(&mut this.buffer)
                            .insert_line_below_block();
                    }
                    EditCommand::NewlineAbove => this.buffer.insert_newline_above(),
                    EditCommand::Backspace => this.buffer.backspace(),
                    EditCommand::DeleteForward => this.buffer.delete_forward(),
                    EditCommand::DeleteToPreviousWord => this.buffer.delete_to_previous_word(),
                    EditCommand::DeleteToNextWord => this.buffer.delete_to_next_word(),
                },
                RenderMode::LivePreview => {
                    let mut live = crate::markdown::LiveBuffer::new(&mut this.buffer);
                    match cmd {
                        EditCommand::Undo | EditCommand::Redo => unreachable!(),
                        EditCommand::MoveLinesUp => live.move_lines_up(),
                        EditCommand::MoveLinesDown => live.move_lines_down(),
                        EditCommand::DuplicateLinesUp => live.duplicate_lines_up(),
                        EditCommand::DuplicateLinesDown => live.duplicate_lines_down(),
                        EditCommand::DeleteLines => live.delete_lines(),
                        EditCommand::ToggleComment => live.toggle_comment(),
                        EditCommand::Indent => live.indent(4),
                        EditCommand::Outdent => live.outdent(4),
                        EditCommand::Newline => {
                            if !live.table_enter_next_row() {
                                live.insert_newline();
                            }
                        }
                        EditCommand::NewlineBelow => live.insert_newline_below(),
                        EditCommand::NewlineBelowBlock => live.insert_line_below_block(),
                        EditCommand::NewlineAbove => live.insert_newline_above(),
                        EditCommand::Backspace => {
                            if !live.table_backspace() {
                                live.backspace();
                            }
                        }
                        EditCommand::DeleteForward => live.delete_forward(),
                        EditCommand::DeleteToPreviousWord => live.delete_to_previous_word(),
                        EditCommand::DeleteToNextWord => live.delete_to_next_word(),
                    }
                }
            }),
        }
    }

    fn dispatch_nav(&mut self, cmd: NavCommand, cx: &mut Context<Self>) {
        self.perform_navigation(cx, |this| match this.render_mode {
            RenderMode::Source => match cmd {
                NavCommand::MoveLeft { select } => this.buffer.move_left(select),
                NavCommand::MoveRight { select } => this.buffer.move_right(select),
                NavCommand::MoveToLineStart { select } => this.buffer.move_to_line_start(select),
                NavCommand::MoveToLineEnd { select } => this.buffer.move_to_line_end(select),
                NavCommand::MoveToPreviousWord { select } => {
                    this.buffer.move_to_previous_word(select)
                }
                NavCommand::MoveToNextWord { select } => this.buffer.move_to_next_word(select),
                NavCommand::MoveToDocStart { select } => this.buffer.move_to_doc_start(select),
                NavCommand::MoveToDocEnd { select } => this.buffer.move_to_doc_end(select),
                NavCommand::PageUp { select } => this.move_by_page_source(select, false),
                NavCommand::PageDown { select } => this.move_by_page_source(select, true),
            },
            RenderMode::LivePreview => {
                let can_edit = this.can_edit();
                let mut live = crate::markdown::LiveBuffer::new(&mut this.buffer);
                match cmd {
                    NavCommand::MoveLeft { select } => live.move_left(select),
                    NavCommand::MoveRight { select } => {
                        live.allow_trailing_fence_newline(can_edit)
                            .move_right(select);
                    }
                    NavCommand::MoveToLineStart { select } => live.move_to_line_start(select),
                    NavCommand::MoveToLineEnd { select } => live.move_to_line_end(select),
                    NavCommand::MoveToPreviousWord { select } => live.move_to_previous_word(select),
                    NavCommand::MoveToNextWord { select } => live.move_to_next_word(select),
                    NavCommand::MoveToDocStart { select } => live.move_to_doc_start(select),
                    NavCommand::MoveToDocEnd { select } => live.move_to_doc_end(select),
                    NavCommand::PageUp { select } => {
                        live.move_by_page(false, select, PAGE_SCROLL_LINES)
                    }
                    NavCommand::PageDown { select } => {
                        live.move_by_page(true, select, PAGE_SCROLL_LINES)
                    }
                }
            }
        });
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
        self.commit_pending_block_trigger_if_left(cx);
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
            .on_action(cx.listener(|this, _: &UndoAction, _, cx| {
                this.dispatch_edit(EditCommand::Undo, cx);
            }))
            .on_action(cx.listener(|this, _: &RedoAction, _, cx| {
                this.dispatch_edit(EditCommand::Redo, cx);
            }))
            .on_action(cx.listener(|this, _: &CutAction, _, cx| this.cut(cx)))
            .on_action(cx.listener(|this, _: &CopyAction, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &PasteAction, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                this.dispatch_nav(NavCommand::MoveLeft { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.dispatch_nav(NavCommand::MoveLeft { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveRight, _, cx| {
                this.dispatch_nav(NavCommand::MoveRight { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.dispatch_nav(NavCommand::MoveRight { select: true }, cx);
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
                this.dispatch_nav(NavCommand::MoveToPreviousWord { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToPreviousWord, _, cx| {
                this.dispatch_nav(NavCommand::MoveToPreviousWord { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToNextWord, _, cx| {
                this.dispatch_nav(NavCommand::MoveToNextWord { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToNextWord, _, cx| {
                this.dispatch_nav(NavCommand::MoveToNextWord { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToBeginningOfLine, _, cx| {
                this.dispatch_nav(NavCommand::MoveToLineStart { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToBeginningOfLine, _, cx| {
                this.dispatch_nav(NavCommand::MoveToLineStart { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToEndOfLine, _, cx| {
                this.dispatch_nav(NavCommand::MoveToLineEnd { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToEndOfLine, _, cx| {
                this.dispatch_nav(NavCommand::MoveToLineEnd { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToBeginningOfDocument, _, cx| {
                this.dispatch_nav(NavCommand::MoveToDocStart { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToBeginningOfDocument, _, cx| {
                this.dispatch_nav(NavCommand::MoveToDocStart { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToEndOfDocument, _, cx| {
                this.dispatch_nav(NavCommand::MoveToDocEnd { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectToEndOfDocument, _, cx| {
                this.dispatch_nav(NavCommand::MoveToDocEnd { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.dispatch_nav(NavCommand::PageUp { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                this.dispatch_nav(NavCommand::PageUp { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.dispatch_nav(NavCommand::PageDown { select: false }, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                this.dispatch_nav(NavCommand::PageDown { select: true }, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, _, cx| {
                this.dispatch_edit(EditCommand::MoveLinesUp, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, _, cx| {
                this.dispatch_edit(EditCommand::MoveLinesDown, cx);
            }))
            .on_action(cx.listener(|this, _: &DuplicateLineUp, _, cx| {
                this.dispatch_edit(EditCommand::DuplicateLinesUp, cx);
            }))
            .on_action(cx.listener(|this, _: &DuplicateLineDown, _, cx| {
                this.dispatch_edit(EditCommand::DuplicateLinesDown, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, _, cx| {
                this.dispatch_edit(EditCommand::DeleteLines, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleComment, _, cx| {
                this.dispatch_edit(EditCommand::ToggleComment, cx);
            }))
            .on_action(cx.listener(|this, _: &Indent, _, cx| {
                this.dispatch_edit(EditCommand::Indent, cx);
            }))
            .on_action(cx.listener(|this, _: &Outdent, _, cx| {
                this.dispatch_edit(EditCommand::Outdent, cx);
            }))
            .on_action(cx.listener(|this, _: &Newline, _, cx| {
                this.dispatch_edit(EditCommand::Newline, cx);
            }))
            .on_action(cx.listener(|this, _: &NewlineBelow, _, cx| {
                this.dispatch_edit(EditCommand::NewlineBelow, cx);
            }))
            .on_action(cx.listener(|this, _: &NewlineBelowBlock, _, cx| {
                this.dispatch_edit(EditCommand::NewlineBelowBlock, cx);
            }))
            .on_action(cx.listener(|this, _: &NewlineAbove, _, cx| {
                this.dispatch_edit(EditCommand::NewlineAbove, cx);
            }))
            .on_action(cx.listener(|this, _: &Backspace, _, cx| {
                this.dispatch_edit(EditCommand::Backspace, cx);
            }))
            .on_action(cx.listener(|this, _: &Delete, _, cx| {
                this.dispatch_edit(EditCommand::DeleteForward, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteToPreviousWord, _, cx| {
                this.dispatch_edit(EditCommand::DeleteToPreviousWord, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteToNextWord, _, cx| {
                this.dispatch_edit(EditCommand::DeleteToNextWord, cx);
            }))
    }
}
