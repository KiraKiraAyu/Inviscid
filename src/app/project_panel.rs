use gpui::prelude::*;
use gpui::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::app::actions::{CopyEntry, CutEntry, DeleteEntry, PasteEntry, RenameEntry, TrashEntry};
use crate::theme::{DEFAULT_THEME, ThemeManager};
use crate::ui::text_input::{TextInput, TextInputBg, TextInputEvent};
use crate::ui::tokens::{ControlHeight, FontSize, Radius, Spacing};

mod confirm_modal;
pub mod context_menu;
pub mod fs_ops;
mod inline_input;
mod tree_view;

pub use confirm_modal::{ConfirmModalKind, ConfirmModalState};
use context_menu::{ContextMenuAction, ContextMenuState, FileClipboard};
pub(crate) use inline_input::InlineInputEvent;
pub use inline_input::{InlineInput, InlineInputKind};

pub(crate) use crate::fs::FileTreeEntry;
use crate::fs::{WorkspaceFileIndex, WorkspaceSnapshot, scan_expanded_tree};

/// Smooth scroll physics state for the file tree (re-exports unified SmoothScrollPhysics)
pub type TreeScrollState = crate::ui::SmoothScrollPhysics;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraggedProjectEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub collocated_mode: bool,
}

impl Render for DraggedProjectEntry {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx
            .try_global::<ThemeManager>()
            .map(|m| m.theme())
            .unwrap_or(&DEFAULT_THEME);
        let icon_color = if self.is_dir {
            theme.text_accent
        } else {
            theme.text_muted
        };
        div()
            .font_family(crate::platform::platform_ui_font())
            .px(Spacing::SM)
            .py(Spacing::XS)
            .bg(theme.bg_elevated)
            .border_1()
            .border_color(theme.border)
            .rounded(Radius::MD)
            .shadow_md()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .children(tree_view::render_entry_leading_icon(
                self.is_dir,
                false,
                self.collocated_mode,
                icon_color,
            ))
            .child(
                div()
                    .text_size(FontSize::SM)
                    .text_color(theme.text_primary)
                    .whitespace_nowrap()
                    .child(self.name.clone()),
            )
            .children(tree_view::render_entry_trailing_chevron(
                self.is_dir,
                false,
                self.collocated_mode,
                theme.text_muted,
            ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectPanelEvent {
    OpenFile(PathBuf),
    PathRenamed { old: PathBuf, new: PathBuf },
    PathDeleted(PathBuf),
    PathCreated(PathBuf),
    FilterClosed,
}

impl EventEmitter<ProjectPanelEvent> for ProjectPanel {}

/// Project Panel managing worktree file hierarchy, context menu, and navigation.
pub struct ProjectPanel {
    root_dir: Option<PathBuf>,
    standalone_files: Vec<PathBuf>,
    expanded_dirs: HashSet<PathBuf>,
    entries: Vec<FileTreeEntry>,
    tree_scan_generation: u64,
    tree_scan_cancel: Arc<AtomicBool>,
    file_index: WorkspaceFileIndex,
    owns_file_index: bool,
    filter_snapshot: Option<Arc<WorkspaceSnapshot>>,
    filter_query: String,
    matching_indices: Vec<usize>,
    filtered_indices: Vec<usize>,
    filter_collapsed_dirs: HashSet<PathBuf>,
    filter_scan_pending: bool,
    filter_scan_cancel: Arc<AtomicBool>,
    focus_handle: FocusHandle,
    active_context_menu: Option<ContextMenuState>,
    active_confirm_modal: Option<ConfirmModalState>,
    clipboard: FileClipboard,
    inline_input: Option<Entity<InlineInput>>,
    selected_path: Option<PathBuf>,
    /// Keeps the focus-lost handler alive; it can only be built during render, which needs a window.
    blur_subscription: Option<Subscription>,
    scroll_handle: UniformListScrollHandle,
    tree_scroll: crate::ui::SmoothScrollController,
    active_file: Option<PathBuf>,
    show_filter: bool,
    filter_input: Option<Entity<TextInput>>,
    filter_subscription: Option<Subscription>,
    drag_hover_dir: Option<PathBuf>,
    drag_hover_task: Option<Task<()>>,
    collocated_mode: bool,
}

impl Focusable for ProjectPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ProjectPanel {
    pub const DRAG_EXPAND_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

    pub fn new(root_dir: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::with_file_index(root_dir, WorkspaceFileIndex::default(), cx);
        panel.owns_file_index = true;
        panel
    }

    pub(crate) fn with_file_index(
        root_dir: Option<PathBuf>,
        file_index: WorkspaceFileIndex,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut expanded_dirs = HashSet::new();
        if let Some(ref root) = root_dir {
            expanded_dirs.insert(root.clone());
        }
        let collocated_mode = cx
            .try_global::<crate::config::AppConfig>()
            .is_some_and(|cfg| cfg.collocated_mode);

        let mut panel = Self {
            root_dir,
            standalone_files: Vec::new(),
            expanded_dirs,
            entries: Vec::new(),
            tree_scan_generation: 0,
            tree_scan_cancel: Arc::new(AtomicBool::new(false)),
            file_index,
            owns_file_index: false,
            filter_snapshot: None,
            filter_query: String::new(),
            matching_indices: Vec::new(),
            filtered_indices: Vec::new(),
            filter_collapsed_dirs: HashSet::new(),
            filter_scan_pending: false,
            filter_scan_cancel: Arc::new(AtomicBool::new(false)),
            focus_handle: cx.focus_handle(),
            active_context_menu: None,
            active_confirm_modal: None,
            clipboard: FileClipboard::None,
            inline_input: None,
            selected_path: None,
            blur_subscription: None,
            scroll_handle: UniformListScrollHandle::default(),
            tree_scroll: crate::ui::SmoothScrollController::vertical(),
            active_file: None,
            show_filter: false,
            filter_input: None,
            filter_subscription: None,
            drag_hover_dir: None,
            drag_hover_task: None,
            collocated_mode,
        };
        panel.refresh_entries(cx);
        panel
    }

    #[inline]
    pub fn collocated_mode(&self) -> bool {
        self.collocated_mode
    }

    pub fn set_collocated_mode(&mut self, collocated_mode: bool, cx: &mut Context<Self>) {
        if self.collocated_mode != collocated_mode {
            self.collocated_mode = collocated_mode;
            self.active_context_menu = None;
            self.active_confirm_modal = None;
            self.inline_input = None;
            let root = self.root_dir.as_deref();
            self.expanded_dirs.retain(|p| {
                root == Some(p.as_path())
                    || (p.is_dir() && (!collocated_mode || !crate::fs::has_collocated_index(p)))
            });
            if collocated_mode && self.selected_path.as_deref().is_some_and(|p| !p.is_dir()) {
                self.selected_path = None;
            }
            self.reset_filter_with_invalidation(false, cx);
            self.refresh_entries(cx);
            cx.notify();
        }
    }

    pub fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        if self.filter_snapshot.is_some()
            || self.filter_scan_pending
            || !self.filter_query.trim().is_empty()
        {
            self.reset_filter_with_invalidation(true, cx);
        }
        self.refresh_entries(cx);
    }

    fn is_collocated_doc_entry(&self, path: &Path) -> bool {
        self.collocated_mode
            && self.root_dir.as_deref() != Some(path)
            && crate::fs::has_collocated_index(path)
    }

    fn is_expandable_folder(&self, path: &Path) -> bool {
        if self.root_dir.as_deref() == Some(path) {
            return true;
        }
        if !path.is_dir() {
            return false;
        }
        if self.collocated_mode {
            !crate::fs::has_collocated_index(path)
        } else {
            true
        }
    }

    /// Accessor for the panel's scroll handle.
    #[inline]
    pub fn scroll_handle(&self) -> ScrollHandle {
        self.scroll_handle.0.borrow().base_handle.clone()
    }

    /// Accessor for the tree scroll state.
    #[inline]
    pub fn tree_scroll(&self) -> &TreeScrollState {
        &self.tree_scroll.physics
    }

    /// Mutable accessor for the tree scroll state.
    #[inline]
    pub fn tree_scroll_mut(&mut self) -> &mut TreeScrollState {
        &mut self.tree_scroll.physics
    }

    #[inline]
    fn scroll_access(&mut self) -> (&mut crate::ui::SmoothScrollController, ScrollHandle) {
        let handle = self.scroll_handle();
        (&mut self.tree_scroll, handle)
    }

    /// Accessor for current root directory.
    #[inline]
    pub fn root_dir(&self) -> Option<&Path> {
        self.root_dir.as_deref()
    }

    /// Updates the list of open file-backed documents shown when no workspace root is open.
    pub fn set_standalone_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.standalone_files != files {
            self.standalone_files = files;
            if self.root_dir.is_none() {
                self.refresh_entries(cx);
            }
        }
    }

    /// Sets the currently active file path.
    pub fn set_active_file(&mut self, active_file: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.active_file != active_file {
            self.active_file = active_file;
            cx.notify();
        }
    }

    /// Accessor for visible flattened tree entries.
    #[inline]
    pub fn entries(&self) -> &[FileTreeEntry] {
        &self.entries
    }

    /// Returns true if the directory at `path` is currently expanded.
    #[inline]
    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded_dirs.contains(path)
    }

    /// Accessor for current active context menu state, if any.
    #[inline]
    pub fn active_context_menu(&self) -> Option<&ContextMenuState> {
        self.active_context_menu.as_ref()
    }

    /// Accessor for current active confirmation modal state, if any.
    #[inline]
    pub fn active_confirm_modal(&self) -> Option<&ConfirmModalState> {
        self.active_confirm_modal.as_ref()
    }

    /// Accessor for current clipboard state.
    #[inline]
    pub fn clipboard(&self) -> &FileClipboard {
        &self.clipboard
    }

    /// Accessor for current inline input entity, if any.
    #[inline]
    pub fn inline_input(&self) -> Option<&Entity<InlineInput>> {
        self.inline_input.as_ref()
    }

    /// Accessor for currently selected path.
    #[inline]
    pub fn selected_path(&self) -> Option<&Path> {
        self.selected_path.as_deref()
    }

    /// Sets the currently selected path.
    pub fn set_selected_path(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.selected_path != path {
            self.selected_path = path;
            cx.notify();
        }
    }

    fn ensure_filter_input(&mut self, cx: &mut Context<Self>) -> Entity<TextInput> {
        if let Some(input) = &self.filter_input {
            return input.clone();
        }
        let input = cx.new(|cx| {
            TextInput::new("", cx)
                .id("project_file_filter")
                .placeholder_key(crate::i18n::TextKey::ProjectFilterPlaceholder)
                .height(ControlHeight::SM)
                .radius(Radius::LG)
                .padding_x(Spacing::SM)
                .bg(TextInputBg::Editor)
        });
        let subscription =
            cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed(query) => {
                    this.set_filter_query(query.clone(), cx);
                    cx.notify();
                }
                TextInputEvent::Cancel => {
                    this.set_filter_visible(false, cx);
                }
                TextInputEvent::Commit(_) => {}
            });
        self.filter_input = Some(input.clone());
        self.filter_subscription = Some(subscription);
        input
    }

    pub(crate) fn set_filter_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.show_filter == visible {
            return;
        }
        self.show_filter = visible;
        if !visible {
            self.set_filter_query(String::new(), cx);
            if let Some(input) = &self.filter_input {
                input.update(cx, |input, cx| input.set_text("", cx));
            }
            self.reset_filter_index();
            if self.owns_file_index {
                self.file_index.invalidate();
            }
            cx.emit(ProjectPanelEvent::FilterClosed);
        }
        cx.notify();
    }

    pub(crate) fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_filter = true;
        self.start_filter_scan(cx);
        let input = self.ensure_filter_input(cx);
        input.update(cx, |input, cx| {
            input.select_all();
            cx.notify();
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(crate) fn has_filter_index_activity(&self) -> bool {
        self.filter_snapshot.is_some() || self.filter_scan_pending
    }

    #[inline]
    fn filter_entries(&self) -> &[FileTreeEntry] {
        if self.root_dir.is_none() {
            return &self.entries;
        }
        self.filter_snapshot
            .as_deref()
            .map_or(&[], WorkspaceSnapshot::tree_entries)
    }

    fn set_filter_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.filter_query == query {
            return;
        }
        self.filter_query = query;
        if self.filter_query.trim().is_empty() {
            self.matching_indices.clear();
            self.filtered_indices.clear();
        } else if self.root_dir.is_none() || self.filter_snapshot.is_some() {
            self.matching_indices =
                matching_file_tree_entry_indices(self.filter_entries(), &self.filter_query);
            self.refresh_filtered_indices();
        } else {
            self.filtered_indices.clear();
            self.start_filter_scan(cx);
        }
        self.tree_scroll.reset();
        self.scroll_handle
            .0
            .borrow()
            .base_handle
            .set_offset(Point::default());
    }

    /// Clears the currently selected path, if any.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected_path.is_some() {
            self.selected_path = None;
            cx.notify();
        }
    }

    /// Handles ProjectPanel blur (focus lost) event.
    pub fn handle_blur(&mut self, cx: &mut Context<Self>) {
        if self.inline_input.is_some() || self.active_confirm_modal.is_some() {
            return;
        }
        if self.active_context_menu.is_some() {
            self.active_context_menu = None;
        }
        self.clear_selection(cx);
    }

    /// Confirms the active delete/trash modal, performing the deletion.
    pub fn confirm_delete_modal(&mut self, cx: &mut Context<Self>) {
        let modal = match self.active_confirm_modal.take() {
            Some(m) => m,
            None => return,
        };
        let to_trash = modal.kind == ConfirmModalKind::Trash;
        let target = modal.target_path;
        match fs_ops::delete_entry(&target, to_trash) {
            Ok(()) => {
                cx.emit(ProjectPanelEvent::PathDeleted(target.clone()));
                if self.selected_path.as_ref() == Some(&target) {
                    self.selected_path = None;
                }
                self.refresh_after_fs_mutation(cx);
                cx.notify();
            }
            Err(e) => {
                crate::notifications::error(
                    "project",
                    format!("Failed to delete {}: {}", target.display(), e),
                );
            }
        }
    }

    /// Cancels and dismisses the active delete/trash modal.
    pub fn cancel_delete_modal(&mut self, cx: &mut Context<Self>) {
        if self.active_confirm_modal.is_some() {
            self.active_confirm_modal = None;
            cx.notify();
        }
    }

    /// Sets a new workspace root directory and refreshes the tree.
    pub fn set_root_dir(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        self.root_dir = root;
        self.expanded_dirs.clear();
        self.active_context_menu = None;
        self.inline_input = None;
        self.selected_path = None;
        self.drag_hover_dir = None;
        self.drag_hover_task = None;
        if let Some(ref r) = self.root_dir {
            self.expanded_dirs.insert(r.clone());
        }
        self.filter_collapsed_dirs.clear();
        self.reset_filter_with_invalidation(false, cx);
        self.refresh_entries(cx);
        cx.notify();
    }

    /// Returns whether `dir_path` is expanded in the currently active view (filtered or unfiltered).
    pub(crate) fn is_dir_currently_expanded(&self, dir_path: &Path) -> bool {
        if !self.filter_query.trim().is_empty() {
            !self.filter_collapsed_dirs.contains(dir_path)
        } else {
            self.expanded_dirs.contains(dir_path)
        }
    }

    /// Tracks the directory currently hovered by an active drag and auto-expands it after 500ms.
    pub(crate) fn update_drag_hover_dir(
        &mut self,
        hovered_dir: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.drag_hover_dir == hovered_dir {
            return;
        }
        self.drag_hover_dir = hovered_dir.clone();
        self.drag_hover_task = None;

        let Some(dir_path) = hovered_dir else {
            return;
        };
        if self.is_dir_currently_expanded(&dir_path) {
            return;
        }

        self.drag_hover_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Self::DRAG_EXPAND_DELAY)
                .await;
            let _ = this.update(cx, |this, cx| {
                if !cx.has_active_drag() {
                    this.drag_hover_dir = None;
                    this.drag_hover_task = None;
                    return;
                }
                if this.drag_hover_dir.as_deref() == Some(dir_path.as_path()) {
                    this.drag_hover_dir = None;
                    this.drag_hover_task = None;
                    if !this.is_dir_currently_expanded(&dir_path) {
                        this.toggle_expand(&dir_path, cx);
                    }
                }
            });
        }));
    }

    /// Moves `src` (file or directory) into `dest_dir`, updating tree expansion/selection and
    /// notifying listeners (such as open editor tabs) of the path change.
    pub fn move_entry_to(&mut self, src: &Path, dest_dir: &Path, cx: &mut Context<Self>) -> bool {
        self.drag_hover_dir = None;
        self.drag_hover_task = None;
        self.commit_or_cancel_inline_input(cx);

        if self.root_dir.is_none() || !fs_ops::can_move_entry(src, dest_dir) {
            return false;
        }

        match fs_ops::move_entry(src, dest_dir) {
            Ok(new_path) => {
                remap_path_set(&mut self.expanded_dirs, src, &new_path);
                remap_path_set(&mut self.filter_collapsed_dirs, src, &new_path);
                self.expanded_dirs.insert(dest_dir.to_path_buf());
                self.filter_collapsed_dirs.remove(dest_dir);

                if let Some(selected) = self.selected_path.as_deref()
                    && let Some(remapped) = remap_moved_path(selected, src, &new_path)
                {
                    self.selected_path = Some(remapped);
                } else {
                    self.selected_path = Some(new_path.clone());
                }

                if let Some(active) = self.active_file.as_deref()
                    && let Some(remapped) = remap_moved_path(active, src, &new_path)
                {
                    self.active_file = Some(remapped);
                }

                match &mut self.clipboard {
                    FileClipboard::Cut(p) | FileClipboard::Copy(p) => {
                        if let Some(remapped) = remap_moved_path(p, src, &new_path) {
                            *p = remapped;
                        }
                    }
                    FileClipboard::None => {}
                }

                cx.emit(ProjectPanelEvent::PathRenamed {
                    old: src.to_path_buf(),
                    new: new_path,
                });
                self.refresh_after_fs_mutation(cx);
                cx.notify();
                true
            }
            Err(e) => {
                fs_ops::report_error("move", src, &e);
                false
            }
        }
    }

    /// Toggles directory expanded/collapsed state and updates the visible list.
    pub fn toggle_expand(&mut self, dir_path: &Path, cx: &mut Context<Self>) {
        let is_filtering = !self.filter_query.trim().is_empty();
        if !is_filtering {
            if self.expanded_dirs.contains(dir_path) {
                self.expanded_dirs.remove(dir_path);
            } else {
                self.expanded_dirs.insert(dir_path.to_path_buf());
            }
        } else {
            let is_expanded = if self.filter_collapsed_dirs.remove(dir_path) {
                true
            } else {
                self.filter_collapsed_dirs.insert(dir_path.to_path_buf());
                false
            };
            if is_expanded {
                self.refresh_filtered_indices();
            } else {
                let entries = self
                    .filter_snapshot
                    .as_deref()
                    .map_or(&[][..], WorkspaceSnapshot::tree_entries);
                self.filtered_indices.retain(|&index| {
                    let path = &entries[index].path;
                    path == dir_path || !path.starts_with(dir_path)
                });
            }
        }
        if !is_filtering {
            self.refresh_entries(cx);
        }
        cx.notify();
    }

    /// Expands all ancestor directories leading to `path` so the file is visible in the tree.
    pub fn reveal_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(root) = self.root_dir.clone() else {
            return;
        };
        let mut changed = false;
        let start_dir = if self.collocated_mode
            && let Some(bundle_dir) =
                crate::fs::collocated_bundle_dir_within(path, Some(root.as_path()))
        {
            bundle_dir.parent()
        } else {
            path.parent()
        };
        if let Some(parent) = start_dir {
            for ancestor in parent.ancestors() {
                if !ancestor.starts_with(&root) {
                    break;
                }
                if self.is_expandable_folder(ancestor)
                    && self.expanded_dirs.insert(ancestor.to_path_buf())
                {
                    changed = true;
                }
            }
        }
        if changed {
            self.refresh_entries(cx);
            cx.notify();
        }
    }

    /// Collapses all open subdirectories in the tree.
    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded_dirs.clear();
        if let Some(ref root) = self.root_dir {
            self.expanded_dirs.insert(root.clone());
        }
        self.refresh_entries(cx);
        cx.notify();
    }

    /// Closes the active context menu.
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.active_context_menu.is_some() {
            self.active_context_menu = None;
            cx.notify();
        }
    }

    /// Opens context menu manually (useful for testing or programmatic triggering).
    pub fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        target_path: PathBuf,
        is_dir: bool,
        is_root: bool,
        cx: &mut Context<Self>,
    ) {
        self.selected_path = Some(target_path.clone());
        self.active_context_menu = Some(ContextMenuState {
            position,
            target_path,
            is_dir,
            is_root,
            has_root: self.root_dir.is_some(),
            collocated_mode: self.collocated_mode,
        });
        cx.notify();
    }

    /// Starts an inline rename for the specified target.
    pub(crate) fn start_rename(
        &mut self,
        target: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ref root) = self.root_dir
            && target == root
        {
            return;
        }
        let is_dir = self.is_expandable_folder(target);
        let is_collocated_doc = self.is_collocated_doc_entry(target);
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let depth = self.entry_depth(target);
        let kind = InlineInputKind::Rename {
            target: target.to_path_buf(),
            is_dir,
        };
        let input = cx.new(|cx| {
            let inline = InlineInput::new(kind, &name, depth, cx);
            if is_collocated_doc {
                inline.with_full_selection()
            } else {
                inline
            }
        });
        self.attach_inline_input(input, window, cx);
    }

    fn attach_inline_input(
        &mut self,
        input: Entity<InlineInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus_handle = input.read(cx).focus_handle(cx);
        cx.subscribe(
            &input,
            move |this, _emitter, event: &InlineInputEvent, cx| match event {
                InlineInputEvent::Commit(text) => this.handle_inline_commit(text.clone(), cx),
                InlineInputEvent::Cancel => this.handle_inline_cancel(cx),
            },
        )
        .detach();

        cx.on_blur(&focus_handle, window, move |this, _window, cx| {
            this.commit_or_cancel_inline_input(cx);
        })
        .detach();

        window.focus(&focus_handle, cx);
        self.inline_input = Some(input);
        cx.notify();
    }

    /// Commits active inline input if non-empty, otherwise cancels it.
    pub fn commit_or_cancel_inline_input(&mut self, cx: &mut Context<Self>) {
        let text = match &self.inline_input {
            Some(input) => input.read(cx).text(),
            None => return,
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.handle_inline_cancel(cx);
        } else {
            self.handle_inline_commit(text, cx);
        }
    }

    pub(crate) fn handle_inline_commit(&mut self, text: String, cx: &mut Context<Self>) {
        let input = match self.inline_input.take() {
            Some(i) => i,
            None => return,
        };
        let kind = input.read(cx).kind().clone();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            cx.notify();
            return;
        }

        match kind {
            InlineInputKind::NewFile { parent } => {
                let create_result = if self.collocated_mode {
                    fs_ops::create_collocated_doc(&parent, trimmed).map(|bundle_dir| {
                        let index_file = bundle_dir.join(crate::fs::COLLOCATED_INDEX_FILE);
                        (bundle_dir, index_file)
                    })
                } else {
                    fs_ops::create_file(&parent, trimmed)
                        .map(|file_path| (file_path.clone(), file_path))
                };
                match create_result {
                    Ok((selected_path, open_path)) => {
                        self.expanded_dirs.insert(parent);
                        self.refresh_after_fs_mutation(cx);
                        self.selected_path = Some(selected_path);
                        cx.emit(ProjectPanelEvent::PathCreated(open_path.clone()));
                        cx.emit(ProjectPanelEvent::OpenFile(open_path));
                    }
                    Err(e) => {
                        crate::notifications::error(
                            "project",
                            format!(
                                "Failed to create file \"{}\" in {}: {}",
                                trimmed,
                                parent.display(),
                                e
                            ),
                        );
                    }
                }
            }
            InlineInputKind::NewFolder { parent } => {
                match fs_ops::create_folder(&parent, trimmed) {
                    Ok(new_path) => {
                        self.expanded_dirs.insert(parent);
                        self.expanded_dirs.insert(new_path.clone());
                        self.refresh_after_fs_mutation(cx);
                        self.selected_path = Some(new_path);
                    }
                    Err(e) => {
                        crate::notifications::error(
                            "project",
                            format!(
                                "Failed to create folder \"{}\" in {}: {}",
                                trimmed,
                                parent.display(),
                                e
                            ),
                        );
                    }
                }
            }
            InlineInputKind::Rename { target, .. } => {
                match fs_ops::rename_entry(&target, trimmed) {
                    Ok(new_path) => {
                        remap_path_set(&mut self.expanded_dirs, &target, &new_path);
                        remap_path_set(&mut self.filter_collapsed_dirs, &target, &new_path);
                        if let Some(active) = self.active_file.as_deref()
                            && let Some(remapped) = remap_moved_path(active, &target, &new_path)
                        {
                            self.active_file = Some(remapped);
                        }
                        match &mut self.clipboard {
                            FileClipboard::Cut(p) | FileClipboard::Copy(p) => {
                                if let Some(remapped) = remap_moved_path(p, &target, &new_path) {
                                    *p = remapped;
                                }
                            }
                            FileClipboard::None => {}
                        }
                        cx.emit(ProjectPanelEvent::PathRenamed {
                            old: target,
                            new: new_path.clone(),
                        });
                        self.refresh_after_fs_mutation(cx);
                        self.selected_path = Some(new_path);
                    }
                    Err(e) => {
                        crate::notifications::error(
                            "project",
                            format!(
                                "Failed to rename {} to \"{}\": {}",
                                target.display(),
                                trimmed,
                                e
                            ),
                        );
                    }
                }
            }
        }
        cx.notify();
    }

    pub fn handle_inline_cancel(&mut self, cx: &mut Context<Self>) {
        if self.inline_input.is_some() {
            self.inline_input = None;
            cx.notify();
        }
    }

    /// Handles all actions selected from the context menu.
    pub fn execute_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = match self.active_context_menu.take() {
            Some(s) => s,
            None => return,
        };

        let target = state.target_path.clone();
        let is_dir = state.is_dir;
        let has_root = self.root_dir.is_some() && state.has_root;

        match action {
            ContextMenuAction::NewFile | ContextMenuAction::NewFolder if has_root => {
                let (parent, depth) = self.new_entry_slot(&state);
                self.expanded_dirs.insert(parent.clone());
                self.refresh_entries(cx);
                let kind = if action == ContextMenuAction::NewFolder {
                    InlineInputKind::NewFolder { parent }
                } else {
                    InlineInputKind::NewFile { parent }
                };
                let input = cx.new(|cx| InlineInput::new(kind, "", depth, cx));
                self.attach_inline_input(input, window, cx);
            }
            ContextMenuAction::RevealInFileManager => {
                let external = crate::fs::resolve_document_external_path(
                    &target,
                    self.collocated_mode,
                    self.root_dir.as_deref(),
                );
                crate::platform::reveal_in_file_manager(external);
            }
            ContextMenuAction::Cut if has_root => self.cut_entry(target, cx),
            ContextMenuAction::Copy if has_root => self.copy_entry(target, cx),
            ContextMenuAction::Duplicate if has_root => match fs_ops::duplicate_entry(&target) {
                Ok(new_path) => {
                    if let Some(parent) = new_path.parent() {
                        self.expanded_dirs.insert(parent.to_path_buf());
                    }
                    self.refresh_after_fs_mutation(cx);
                    cx.notify();
                }
                Err(e) => fs_ops::report_error("duplicate", &target, &e),
            },
            ContextMenuAction::Paste if has_root => {
                self.paste_into(directory_of(&target, is_dir), cx);
            }
            ContextMenuAction::CopyPath => {
                let external = crate::fs::resolve_document_external_path(
                    &target,
                    self.collocated_mode,
                    self.root_dir.as_deref(),
                );
                fs_ops::copy_path_to_clipboard(external, cx);
            }
            ContextMenuAction::CopyRelativePath => {
                let external = crate::fs::resolve_document_external_path(
                    &target,
                    self.collocated_mode,
                    self.root_dir.as_deref(),
                );
                fs_ops::copy_relative_path_to_clipboard(external, self.root_dir.as_deref(), cx);
            }
            ContextMenuAction::Rename => self.start_rename(&target, window, cx),
            ContextMenuAction::Trash => {
                self.request_delete(ConfirmModalKind::Trash, target, is_dir, window, cx);
            }
            ContextMenuAction::Delete => {
                self.request_delete(ConfirmModalKind::Delete, target, is_dir, window, cx);
            }
            ContextMenuAction::NewFile
            | ContextMenuAction::NewFolder
            | ContextMenuAction::Cut
            | ContextMenuAction::Copy
            | ContextMenuAction::Duplicate
            | ContextMenuAction::Paste => {}
        }
    }

    /// Runs a file-tree command triggered from the keyboard.
    ///
    /// Keyboard and context menu differ only in how the target is resolved: the menu carries the
    /// clicked entry in its state, the keyboard uses the selection. Everything past that point is
    /// shared, which is why these commands live in the keybinding table instead of in a
    /// hand-rolled `key == "f2"` chain.
    pub fn handle_entry_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // No guard for an open rename box is needed here: the keymap scopes all six commands to
        // `PROJECT_PANEL_TREE`, which excludes `InlineInput`, so they cannot fire while the box
        // owns the keyboard.
        let Some(target) = self.keyboard_target() else {
            return;
        };
        let has_root = self.root_dir.is_some();
        let is_dir = self.is_expandable_folder(&target);
        // The root itself can be pasted into but not renamed, trashed or deleted.
        let is_root = self.root_dir.as_deref() == Some(target.as_path());

        match action {
            ContextMenuAction::Copy if has_root => self.copy_entry(target, cx),
            ContextMenuAction::Cut if has_root => self.cut_entry(target, cx),
            ContextMenuAction::Paste if has_root => {
                self.paste_into(directory_of(&target, is_dir), cx);
            }
            ContextMenuAction::Rename if !is_root => self.start_rename(&target, window, cx),
            ContextMenuAction::Trash if !is_root => {
                self.request_delete(ConfirmModalKind::Trash, target, is_dir, window, cx);
            }
            ContextMenuAction::Delete if !is_root => {
                self.request_delete(ConfirmModalKind::Delete, target, is_dir, window, cx);
            }
            _ => {}
        }
    }

    /// Target for a keyboard-triggered command: the selection, else the workspace root so that
    /// paste still has somewhere to go when nothing is selected.
    fn keyboard_target(&self) -> Option<PathBuf> {
        self.selected_path.clone().or_else(|| self.root_dir.clone())
    }

    /// Where a new file or folder goes, and the indent its inline row renders at.
    fn new_entry_slot(&self, state: &ContextMenuState) -> (PathBuf, usize) {
        let on_root = state.is_root || self.root_dir.as_deref() == Some(&state.target_path);
        if on_root {
            (state.target_path.clone(), 0)
        } else if state.is_dir {
            (
                state.target_path.clone(),
                self.entry_depth(&state.target_path) + 1,
            )
        } else {
            (
                state
                    .target_path
                    .parent()
                    .unwrap_or(&state.target_path)
                    .to_path_buf(),
                self.entry_depth(&state.target_path),
            )
        }
    }

    fn cut_entry(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.clipboard = FileClipboard::Cut(path);
        cx.notify();
    }

    fn copy_entry(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.clipboard = FileClipboard::Copy(path);
        cx.notify();
    }

    fn paste_into(&mut self, dest_dir: PathBuf, cx: &mut Context<Self>) {
        let (src, is_cut) = match &self.clipboard {
            FileClipboard::Cut(p) => (p.clone(), true),
            FileClipboard::Copy(p) => (p.clone(), false),
            FileClipboard::None => return,
        };
        match fs_ops::perform_paste(&src, is_cut, &dest_dir) {
            Ok(target) => {
                if is_cut {
                    self.clipboard = FileClipboard::None;
                    if target == src {
                        cx.notify();
                        return;
                    }
                    remap_path_set(&mut self.expanded_dirs, &src, &target);
                    remap_path_set(&mut self.filter_collapsed_dirs, &src, &target);
                    if let Some(selected) = self.selected_path.as_deref()
                        && let Some(remapped) = remap_moved_path(selected, &src, &target)
                    {
                        self.selected_path = Some(remapped);
                    } else {
                        self.selected_path = Some(target.clone());
                    }
                    if let Some(active) = self.active_file.as_deref()
                        && let Some(remapped) = remap_moved_path(active, &src, &target)
                    {
                        self.active_file = Some(remapped);
                    }
                    cx.emit(ProjectPanelEvent::PathRenamed {
                        old: src,
                        new: target,
                    });
                } else {
                    cx.emit(ProjectPanelEvent::PathCreated(target));
                }
                self.expanded_dirs.insert(dest_dir);
                self.refresh_after_fs_mutation(cx);
                cx.notify();
            }
            Err(e) => fs_ops::report_error("paste", &src, &e),
        }
    }

    fn request_delete(
        &mut self,
        kind: ConfirmModalKind,
        target: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_collocated_doc = self.is_collocated_doc_entry(&target);
        self.active_confirm_modal = Some(
            ConfirmModalState::new(kind, target, is_dir).with_collocated_doc(is_collocated_doc),
        );
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Handles the keys the panel owns itself, as opposed to the file-tree commands that come in
    /// through the keybinding table.
    ///
    /// These two stay as `on_key_down` handling rather than bindings on purpose: `escape` has to
    /// mean different things depending on what is open here, and a binding is claimed globally
    /// (see `key_context::MENU_OPEN`).
    ///
    /// The rename box is not handled here: it is deeper on the dispatch path and stops
    /// propagation, so `escape`/`enter` reach it first and never bubble up to this listener.
    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_lowercase();

        if self.active_confirm_modal.is_some() {
            if key == "escape" {
                self.cancel_delete_modal(cx);
            } else if key == "enter" {
                self.confirm_delete_modal(cx);
            }
            return;
        }

        if key == "escape" {
            if self.active_context_menu.is_some() {
                self.close_context_menu(cx);
            } else {
                self.clear_selection(cx);
            }
        }
    }

    fn refresh_entries(&mut self, cx: &mut Context<Self>) {
        self.tree_scan_generation = self.tree_scan_generation.wrapping_add(1);
        self.tree_scan_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.tree_scan_cancel = cancel.clone();

        let Some(root) = self.root_dir.clone() else {
            self.entries = build_standalone_entries(&self.standalone_files, self.collocated_mode);
            if !self.filter_query.trim().is_empty() {
                self.matching_indices =
                    matching_file_tree_entry_indices(&self.entries, &self.filter_query);
                self.refresh_filtered_indices();
            }
            cx.notify();
            return;
        };

        let generation = self.tree_scan_generation;
        let expanded = self.expanded_dirs.clone();
        let collocated_mode = self.collocated_mode;
        let bg_cancel = cancel.clone();
        let bg_root = root.clone();
        let task = cx.background_executor().spawn(async move {
            scan_expanded_tree(&bg_root, &expanded, collocated_mode, &bg_cancel)
        });
        cx.spawn(async move |this, cx| {
            let Some(entries) = task.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.tree_scan_generation != generation
                    || this.root_dir.as_ref() != Some(&root)
                    || !Arc::ptr_eq(&this.tree_scan_cancel, &cancel)
                {
                    return;
                }
                this.entries = entries;
                if this.collocated_mode {
                    let bundle_paths: Vec<&Path> = this
                        .entries
                        .iter()
                        .filter(|entry| entry.is_collocated_doc())
                        .map(|entry| entry.path.as_path())
                        .collect();
                    if !bundle_paths.is_empty() {
                        let root_dir = this.root_dir.as_deref();
                        this.expanded_dirs.retain(|expanded| {
                            root_dir == Some(expanded.as_path())
                                || !bundle_paths
                                    .iter()
                                    .any(|bundle| expanded.starts_with(bundle))
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_filter_scan(&mut self) {
        self.filter_scan_cancel.store(true, Ordering::Relaxed);
        self.filter_scan_cancel = Arc::new(AtomicBool::new(false));
        self.filter_scan_pending = false;
    }

    fn start_filter_scan(&mut self, cx: &mut Context<Self>) {
        if self.filter_scan_pending || self.filter_snapshot.is_some() {
            return;
        }
        let Some(root) = self.root_dir.clone() else {
            return;
        };

        if let Some(snapshot) = self.file_index.get_cached(&root, self.collocated_mode) {
            self.apply_filter_snapshot(snapshot);
            cx.notify();
            return;
        }

        self.cancel_filter_scan();
        let cancel = Arc::new(AtomicBool::new(false));
        self.filter_scan_cancel = cancel.clone();
        self.filter_scan_pending = true;
        let scan_cancel = cancel.clone();
        let collocated_mode = self.collocated_mode;
        let file_index = self.file_index.clone();
        let task = cx
            .background_executor()
            .spawn(async move { file_index.get_or_scan(&root, collocated_mode, &scan_cancel) });
        cx.spawn(async move |this, cx| {
            let snapshot = task.await;
            let _ = this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&this.filter_scan_cancel, &cancel) {
                    return;
                }
                this.filter_scan_pending = false;
                if let Some(snapshot) = snapshot {
                    this.apply_filter_snapshot(snapshot);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_filter_snapshot(&mut self, snapshot: Arc<WorkspaceSnapshot>) {
        let entries = snapshot.tree_entries();
        self.filter_collapsed_dirs.retain(|path| {
            entries
                .iter()
                .any(|entry| entry.path == *path && entry.is_dir())
        });
        self.filter_snapshot = Some(snapshot);
        if self.filter_query.trim().is_empty() {
            self.matching_indices.clear();
            self.filtered_indices.clear();
        } else {
            self.matching_indices =
                matching_file_tree_entry_indices(self.filter_entries(), &self.filter_query);
            self.refresh_filtered_indices();
        }
    }

    fn reset_filter_index(&mut self) {
        self.cancel_filter_scan();
        self.filter_snapshot = None;
        self.matching_indices.clear();
        self.filtered_indices.clear();
    }

    fn reset_filter_with_invalidation(&mut self, invalidate_all: bool, cx: &mut Context<Self>) {
        if invalidate_all {
            self.file_index.invalidate();
        } else {
            self.file_index
                .invalidate_unless(self.root_dir.as_deref(), self.collocated_mode);
        }
        self.reset_filter_index();
        if !self.filter_query.trim().is_empty() {
            self.start_filter_scan(cx);
        }
    }

    fn refresh_after_fs_mutation(&mut self, cx: &mut Context<Self>) {
        self.reset_filter_with_invalidation(true, cx);
        self.refresh_entries(cx);
    }

    fn refresh_filtered_indices(&mut self) {
        self.filtered_indices = visible_file_tree_entry_indices(
            self.filter_entries(),
            &self.matching_indices,
            &self.filter_collapsed_dirs,
        );
    }

    /// Indent depth of `path` in the flattened tree. The root and anything currently hidden by a
    /// collapsed ancestor sit at 0.
    ///
    /// No fallback for a path that is absent from `entries`: every call site passes something the
    /// user picked out of the tree (a context-menu target or the rename target), so it is visible
    /// by construction. The pre-merge version estimated a depth from `strip_prefix` components for
    /// that unreachable case.
    fn entry_depth(&self, path: &Path) -> usize {
        if self.root_dir.as_deref() == Some(path) {
            return 0;
        }
        self.entries
            .iter()
            .find(|e| e.path == path)
            .map(|e| e.depth)
            .unwrap_or(0)
    }

    pub(crate) fn select_and_activate_entry(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_or_cancel_inline_input(cx);
        self.active_context_menu = None;
        self.selected_path = Some(path.clone());
        if is_dir {
            self.toggle_expand(&path, cx);
            window.focus(&self.focus_handle, cx);
        } else if let Some(open_path) =
            crate::fs::resolve_openable_document_path(&path, self.collocated_mode)
        {
            cx.emit(ProjectPanelEvent::OpenFile(open_path));
        }
    }

    pub(crate) fn open_entry_context_menu(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_or_cancel_inline_input(cx);
        self.selected_path = Some(path.clone());
        self.active_context_menu = Some(ContextMenuState {
            position,
            target_path: path,
            is_dir,
            is_root: false,
            has_root: self.root_dir.is_some(),
            collocated_mode: self.collocated_mode,
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Computes the safe bounds for positioning context menus within the window workspace.
    pub(crate) fn safe_menu_bounds(&self, window_bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        crate::app::workspace::workspace_safe_bounds(window_bounds)
    }
}

fn build_standalone_entries(files: &[PathBuf], collocated_mode: bool) -> Vec<FileTreeEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for path in files {
        if collocated_mode && let Some(bundle_dir) = crate::fs::collocated_bundle_dir(path) {
            let bundle_path = bundle_dir.to_path_buf();
            if seen.insert(bundle_path.clone()) {
                let name = bundle_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| bundle_dir.to_string_lossy().into_owned());
                entries.push(FileTreeEntry::new_collocated_doc(bundle_path, name, 0));
            }
        } else if seen.insert(path.clone()) {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            entries.push(FileTreeEntry::new_file(path.clone(), name, 0));
        }
    }
    entries
}

/// The directory a paste or drop lands in: `path` itself when it is one, otherwise its parent.
pub(crate) fn directory_of(path: &Path, is_dir: bool) -> PathBuf {
    if is_dir {
        path.to_path_buf()
    } else {
        path.parent().unwrap_or(path).to_path_buf()
    }
}

fn remap_moved_path(path: &Path, old_prefix: &Path, new_prefix: &Path) -> Option<PathBuf> {
    if path == old_prefix {
        Some(new_prefix.to_path_buf())
    } else if let Ok(suffix) = path.strip_prefix(old_prefix) {
        Some(new_prefix.join(suffix))
    } else {
        None
    }
}

fn remap_path_set(set: &mut HashSet<PathBuf>, old_prefix: &Path, new_prefix: &Path) {
    let matches: Vec<PathBuf> = set
        .iter()
        .filter(|path| *path == old_prefix || path.starts_with(old_prefix))
        .cloned()
        .collect();
    for old_path in matches {
        set.remove(&old_path);
        if let Some(remapped) = remap_moved_path(&old_path, old_prefix, new_prefix) {
            set.insert(remapped);
        }
    }
}

fn matching_file_tree_entry_indices(entries: &[FileTreeEntry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..entries.len()).collect();
    }

    let dir_paths: HashSet<&Path> = entries
        .iter()
        .filter(|entry| entry.is_dir())
        .map(|entry| entry.path.as_path())
        .collect();

    let mut included = vec![false; entries.len()];
    let mut included_dirs: HashSet<&Path> = HashSet::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.is_dir() || !entry.name.to_lowercase().contains(&query) {
            continue;
        }
        included[index] = true;
        if dir_paths.is_empty() {
            continue;
        }
        let mut parent = entry.path.parent();
        while let Some(dir) = parent {
            if dir_paths.contains(dir) && !included_dirs.insert(dir) {
                break;
            }
            parent = dir.parent();
        }
    }
    if !included_dirs.is_empty() {
        for (index, entry) in entries.iter().enumerate() {
            if entry.is_dir() && included_dirs.contains(entry.path.as_path()) {
                included[index] = true;
            }
        }
    }
    included
        .into_iter()
        .enumerate()
        .filter_map(|(index, keep)| keep.then_some(index))
        .collect()
}

fn visible_file_tree_entry_indices(
    entries: &[FileTreeEntry],
    matching_indices: &[usize],
    collapsed_dirs: &HashSet<PathBuf>,
) -> Vec<usize> {
    matching_indices
        .iter()
        .copied()
        .filter(|&index| {
            let mut parent = entries[index].path.parent();
            while let Some(path) = parent {
                if collapsed_dirs.contains(path) {
                    return false;
                }
                parent = path.parent();
            }
            true
        })
        .collect()
}

impl Render for ProjectPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.blur_subscription.is_none() {
            let sub = cx.on_blur(&self.focus_handle, window, |this, _window, cx| {
                this.handle_blur(cx);
            });
            self.blur_subscription = Some(sub);
        }
        crate::ui::SmoothScrollController::continue_on_window(
            self,
            window,
            cx,
            Self::scroll_access,
        );

        let theme = cx.global::<ThemeManager>().theme().clone();

        let is_filtering = !self.filter_query.trim().is_empty();
        let entries_count = if is_filtering {
            self.filtered_indices.len()
        } else {
            self.entries.len()
        };
        let has_inline_new_row = self.inline_input.as_ref().is_some_and(|input| {
            matches!(
                input.read(cx).kind(),
                InlineInputKind::NewFile { .. } | InlineInputKind::NewFolder { .. }
            )
        });
        let tree_item_count = entries_count + usize::from(has_inline_new_row);
        let has_root = self.root_dir.is_some();

        let panel_weak = cx.entity().downgrade();

        let tree_items = crate::ui::SmoothScrollController::wrap(
            uniform_list("project_panel_tree_scroll", tree_item_count, {
                let panel_weak = panel_weak.clone();
                move |range, _window, cx| {
                    let Some(panel) = panel_weak.upgrade() else {
                        return Vec::new();
                    };
                    let theme = cx.global::<ThemeManager>().theme().clone();
                    let panel = panel.read(cx);
                    let is_filtering = !panel.filter_query.trim().is_empty();
                    tree_view::build_tree_items(
                        tree_view::TreeItemList {
                            entries: if is_filtering {
                                panel.filter_entries()
                            } else {
                                &panel.entries
                            },
                            visible_indices: is_filtering
                                .then_some(panel.filtered_indices.as_slice()),
                            collapsed_dirs: is_filtering.then_some(&panel.filter_collapsed_dirs),
                            inline_input: panel.inline_input.as_ref(),
                            selected_path: panel.selected_path.as_deref(),
                            active_file: panel.active_file.as_deref(),
                            root_dir: panel.root_dir.as_deref(),
                            collocated_mode: panel.collocated_mode,
                            panel: &panel_weak,
                        },
                        range,
                        &theme,
                        cx,
                    )
                }
            })
            .track_scroll(&self.scroll_handle)
            .debug_selector(|| "project_panel_tree_scroll".into())
            .flex_1()
            .w_full(),
            cx,
            Self::scroll_access,
        );

        let on_action = {
            let panel_weak = panel_weak.clone();
            move |action: ContextMenuAction, window: &mut Window, cx: &mut App| {
                if let Some(panel) = panel_weak.upgrade() {
                    panel.update(cx, |this, cx| {
                        this.execute_context_menu_action(action, window, cx);
                    });
                }
            }
        };

        let on_close = {
            let panel_weak = panel_weak.clone();
            move |_window: &mut Window, cx: &mut App| {
                if let Some(panel) = panel_weak.upgrade() {
                    panel.update(cx, |this, cx| {
                        this.close_context_menu(cx);
                    });
                }
            }
        };

        let on_confirm_modal = {
            let panel_weak = panel_weak.clone();
            move |_window: &mut Window, cx: &mut App| {
                if let Some(panel) = panel_weak.upgrade() {
                    panel.update(cx, |this, cx| {
                        this.confirm_delete_modal(cx);
                    });
                }
            }
        };

        let on_cancel_modal = {
            let panel_weak = panel_weak.clone();
            move |_window: &mut Window, cx: &mut App| {
                if let Some(panel) = panel_weak.upgrade() {
                    panel.update(cx, |this, cx| {
                        this.cancel_delete_modal(cx);
                    });
                }
            }
        };

        // Right-click on the empty area below the tree targets the workspace root.
        let bg_right_click = cx.listener(|this, event: &MouseDownEvent, window, cx| {
            let Some(root) = this.root_dir.clone() else {
                return;
            };
            this.commit_or_cancel_inline_input(cx);
            this.selected_path = None;
            this.active_context_menu = Some(ContextMenuState {
                position: event.position,
                target_path: root,
                is_dir: true,
                is_root: true,
                has_root: true,
                collocated_mode: this.collocated_mode,
            });
            window.focus(&this.focus_handle, cx);
            cx.notify();
        });

        let bg_left_click = cx.listener(|this, _event: &MouseDownEvent, window, cx| {
            this.commit_or_cancel_inline_input(cx);
            this.clear_selection(cx);
            this.close_context_menu(cx);
            window.focus(&this.focus_handle, cx);
        });

        // File-tree commands arrive as actions, so the keyboard path and the context-menu path
        // reach the same code. The handlers sit on this element because that is where the
        // `ProjectPanel` key context lives; dispatch starts at the focused node and bubbles, so
        // this node sees them whenever the panel or anything inside it has focus.
        div()
            .id("project_panel")
            .key_context(crate::ui::key_context::PROJECT_PANEL)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key_down(event, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyEntry, window, cx| {
                this.handle_entry_action(ContextMenuAction::Copy, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CutEntry, window, cx| {
                this.handle_entry_action(ContextMenuAction::Cut, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PasteEntry, window, cx| {
                this.handle_entry_action(ContextMenuAction::Paste, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameEntry, window, cx| {
                this.handle_entry_action(ContextMenuAction::Rename, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TrashEntry, window, cx| {
                this.handle_entry_action(ContextMenuAction::Trash, window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteEntry, window, cx| {
                this.handle_entry_action(ContextMenuAction::Delete, window, cx);
            }))
            .w_full()
            .h_full()
            .p(crate::ui::dock_panel::PANEL_PADDING)
            .bg(theme.bg_app)
            .flex()
            .flex_col()
            .overflow_hidden()
            .drag_over::<DraggedProjectEntry>({
                let root_dir = self.root_dir.clone();
                let drag_bg = theme.selection.opacity(0.35);
                move |style, dragged, _window, _cx| {
                    if let Some(ref root) = root_dir
                        && fs_ops::can_move_entry(&dragged.path, root)
                    {
                        style.bg(drag_bg)
                    } else {
                        style
                    }
                }
            })
            .on_drop(
                cx.listener(|this, dragged: &DraggedProjectEntry, _window, cx| {
                    if let Some(root) = this.root_dir.clone() {
                        this.move_entry_to(&dragged.path, &root, cx);
                    }
                }),
            )
            .on_mouse_down(MouseButton::Right, bg_right_click)
            .on_mouse_down(MouseButton::Left, bg_left_click)
            .child(crate::ui::dock_panel::section_header(
                {
                    use crate::i18n::{ActiveLocale, TextKey};
                    cx.t(TextKey::ProjectExplorerHeader).to_string()
                },
                &theme,
            ))
            .when(self.show_filter, |this| {
                let input = self.ensure_filter_input(cx);
                this.child(
                    div()
                        .flex_none()
                        .w_full()
                        .pt(Spacing::XS)
                        .pb(Spacing::SM)
                        .child(input),
                )
            })
            .when(
                has_root && entries_count == 0 && self.filter_scan_pending,
                |this| {
                    let scanning = {
                        use crate::i18n::{ActiveLocale, TextKey};
                        cx.t(TextKey::ProjectScanningFiles).to_string()
                    };
                    this.child(
                        div()
                            .flex_1()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.text_muted)
                            .child(scanning),
                    )
                },
            )
            .when(
                (has_root || !self.standalone_files.is_empty())
                    && is_filtering
                    && entries_count == 0
                    && !self.filter_scan_pending,
                |this| {
                    let no_matching = {
                        use crate::i18n::{ActiveLocale, TextKey};
                        cx.t(TextKey::ProjectNoMatchingFiles).to_string()
                    };
                    this.child(
                        div()
                            .debug_selector(|| "project_panel_no_matching_files".into())
                            .flex_1()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.text_muted)
                            .child(no_matching),
                    )
                },
            )
            .when(
                (!has_root && self.standalone_files.is_empty())
                    || (has_root
                        && entries_count == 0
                        && !self.filter_scan_pending
                        && !is_filtering),
                |this| {
                    this.child(tree_view::render_empty_state(
                        has_root,
                        self.inline_input.as_ref(),
                        self.collocated_mode,
                        &theme,
                        cx,
                    ))
                },
            )
            .when(
                entries_count > 0 || (!has_root && tree_item_count > 0),
                |this| this.child(tree_items),
            )
            .when_some(self.active_context_menu.clone(), |this, menu_state| {
                let safe_bounds = self.safe_menu_bounds(window.bounds());
                this.child(deferred(context_menu::render_context_menu(
                    &menu_state,
                    &self.clipboard,
                    safe_bounds,
                    on_action,
                    on_close,
                    cx,
                )))
            })
            .when_some(self.active_confirm_modal.clone(), |this, modal_state| {
                this.child(deferred(confirm_modal::render_confirm_modal(
                    &modal_state,
                    window.bounds(),
                    on_confirm_modal,
                    on_cancel_modal,
                    &theme,
                    cx,
                )))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_file_tree_entry_indices_match_names_and_keep_parent_directories() {
        let entries = vec![
            FileTreeEntry::new_dir(PathBuf::from("/workspace/src"), "src".into(), 0, true),
            FileTreeEntry::new_file(PathBuf::from("/workspace/src/main.rs"), "main.rs".into(), 1),
            FileTreeEntry::new_file(PathBuf::from("/workspace/README.md"), "README.md".into(), 0),
        ];

        let matched = matching_file_tree_entry_indices(&entries, "MAIN");
        let filtered = visible_file_tree_entry_indices(&entries, &matched, &HashSet::new());
        assert_eq!(
            filtered
                .iter()
                .map(|index| entries[*index].name.as_str())
                .collect::<Vec<_>>(),
            vec!["src", "main.rs"]
        );
        assert!(matching_file_tree_entry_indices(&entries, "src").is_empty());
    }

    #[test]
    fn filter_file_tree_entry_indices_hide_matches_below_collapsed_directories() {
        let entries = vec![
            FileTreeEntry::new_dir(PathBuf::from("/workspace/src"), "src".into(), 0, false),
            FileTreeEntry::new_file(PathBuf::from("/workspace/src/main.rs"), "main.rs".into(), 1),
        ];
        let collapsed_dirs = HashSet::from([PathBuf::from("/workspace/src")]);

        let matched = matching_file_tree_entry_indices(&entries, "main");
        let filtered = visible_file_tree_entry_indices(&entries, &matched, &collapsed_dirs);

        assert_eq!(filtered, vec![0]);
    }

    #[test]
    fn filter_file_tree_entry_indices_scales_to_large_workspaces() {
        let entries = (0..25_000)
            .map(|index| {
                let name = format!("file_{index:05}.rs");
                FileTreeEntry::new_file(PathBuf::from("/workspace").join(&name), name, 0)
            })
            .collect::<Vec<_>>();

        let started = std::time::Instant::now();
        let filtered = matching_file_tree_entry_indices(&entries, "file_");
        let elapsed = started.elapsed();

        assert_eq!(filtered.len(), entries.len());
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "filtering 25,000 flat files took {elapsed:?}"
        );
    }

    #[test]
    fn filter_file_tree_entry_indices_scales_to_large_match_sets() {
        let entries = (0..25_000)
            .map(|index| {
                let name = format!("file_{index:05}.rs");
                FileTreeEntry::new_file(PathBuf::from("/workspace").join(&name), name, 0)
            })
            .collect::<Vec<_>>();

        let started = std::time::Instant::now();
        let indices = matching_file_tree_entry_indices(&entries, "i");
        let elapsed = started.elapsed();

        assert_eq!(indices.len(), entries.len());
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "filtering indices for 25,000 matching files took {elapsed:?}"
        );
    }

    #[gpui::test]
    fn test_recursive_file_index_is_not_built_during_panel_construction(cx: &mut TestAppContext) {
        let temp_dir = tempfile::tempdir().unwrap();
        let nested_dir = temp_dir.path().join("nested");
        std::fs::create_dir(&nested_dir).unwrap();
        std::fs::write(nested_dir.join("needle.rs"), "").unwrap();
        let root = temp_dir.path().to_path_buf();

        let panel = cx.update(|cx| cx.new(|cx| ProjectPanel::new(Some(root), cx)));

        panel.read_with(cx, |panel, _| {
            assert!(panel.entries.is_empty());
            assert!(panel.filter_entries().is_empty());
            assert!(panel.filter_snapshot.is_none());
        });

        panel.update(cx, |panel, cx| panel.set_filter_query("needle".into(), cx));
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(panel.filter_snapshot.is_some());
            let entries = panel.filter_entries();
            let matching_names = panel
                .filtered_indices
                .iter()
                .map(|index| entries[*index].name.as_str())
                .collect::<Vec<_>>();
            assert_eq!(matching_names, vec!["nested", "needle.rs"]);
        });
    }

    #[gpui::test]
    fn test_filter_index_can_be_prewarmed_before_query(cx: &mut TestAppContext) {
        let temp_dir = tempfile::tempdir().unwrap();
        let nested_dir = temp_dir.path().join("nested");
        std::fs::create_dir(&nested_dir).unwrap();
        std::fs::write(nested_dir.join("needle.rs"), "").unwrap();
        let root = temp_dir.path().to_path_buf();
        let panel = cx.update(|cx| cx.new(|cx| ProjectPanel::new(Some(root), cx)));

        panel.update(cx, |panel, cx| panel.start_filter_scan(cx));
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(panel.filter_snapshot.is_some());
            assert!(panel.filtered_indices.is_empty());
        });

        panel.update(cx, |panel, cx| panel.set_filter_query("needle".into(), cx));
        panel.read_with(cx, |panel, _| {
            let entries = panel.filter_entries();
            let matching_names = panel
                .filtered_indices
                .iter()
                .map(|index| entries[*index].name.clone())
                .collect::<Vec<_>>();
            assert_eq!(matching_names, vec!["nested", "needle.rs"]);
            assert!(panel.is_dir_currently_expanded(&nested_dir));
        });

        panel.update(cx, |panel, cx| panel.toggle_expand(&nested_dir, cx));
        panel.read_with(cx, |panel, _| {
            let entries = panel.filter_entries();
            let matching_names = panel
                .filtered_indices
                .iter()
                .map(|index| entries[*index].name.clone())
                .collect::<Vec<_>>();
            assert_eq!(matching_names, vec!["nested"]);
            assert!(!panel.is_dir_currently_expanded(&nested_dir));
        });

        panel.update(cx, |panel, cx| panel.toggle_expand(&nested_dir, cx));
        panel.read_with(cx, |panel, _| {
            let entries = panel.filter_entries();
            let matching_names = panel
                .filtered_indices
                .iter()
                .map(|index| entries[*index].name.clone())
                .collect::<Vec<_>>();
            assert_eq!(matching_names, vec!["nested", "needle.rs"]);
            assert!(panel.is_dir_currently_expanded(&nested_dir));
        });
    }

    // Load-bearing: `use super::*` also brings in `gpui::test`, so this explicit import
    // shadows it and keeps bare `#[test]` resolving to the built-in test attribute.
    use crate::config::AppConfig;
    use core::prelude::v1::test;
    use gpui::{AppContext, ScrollDelta, ScrollEvent, TestAppContext, px};

    /// Hosts the panel inside a deliberately short viewport so the file tree overflows.
    struct PanelHost {
        panel: Entity<ProjectPanel>,
    }

    impl Render for PanelHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(240.0)).h(px(120.0)).child(self.panel.clone())
        }
    }

    fn init_test_globals(cx: &mut TestAppContext) {
        let config = AppConfig::default();
        let theme_manager = ThemeManager::from_config(&config);
        cx.update(|cx| {
            cx.set_global(theme_manager);
            cx.set_global(config);
        });
    }

    #[gpui::test]
    fn test_handle_scroll_wheel_moves_tree_scroll(cx: &mut TestAppContext) {
        init_test_globals(cx);

        let temp_dir =
            std::env::temp_dir().join(format!("inviscid_panel_wheel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        for i in 0..40 {
            std::fs::write(temp_dir.join(format!("file_{:03}.md", i)), "x").unwrap();
        }

        let (host, cx) = cx.add_window_view(|_window, cx| {
            let panel = cx.new(|cx| ProjectPanel::new(Some(temp_dir.clone()), cx));
            PanelHost { panel }
        });
        cx.run_until_parked();

        // Probe: the host caps the panel at 120px, so 40 entries must overflow the scroll area.
        // Without a real non-zero max_offset `handle_scroll_wheel` would bail out early and
        // this test would be vacuous.
        let max_scroll = cx.update(|_window, cx| {
            host.read(cx)
                .panel
                .read(cx)
                .scroll_handle()
                .max_offset()
                .y
        });
        assert!(
            max_scroll > px(0.0),
            "file tree must overflow the 120px host viewport, got max_offset = {max_scroll:?}"
        );

        // A mouse wheel notch becomes an animated impulse on the shared physics state.
        cx.update(|window, cx| {
            let event = ScrollEvent {
                delta: ScrollDelta::Lines(gpui::Point::new(0.0, -3.0)),
                ..Default::default()
            };
            host.update(cx, |host, cx| {
                host.panel.update(cx, |panel, cx| {
                    crate::ui::SmoothScrollController::handle_wheel_with(
                        panel,
                        &event,
                        Some(window),
                        cx,
                        ProjectPanel::scroll_access,
                        |_, _| {},
                    );
                });
            });
        });

        cx.update(|_window, cx| {
            let panel = host.read(cx).panel.read(cx);
            assert_eq!(
                panel.tree_scroll().target_scroll_top,
                px(100.0),
                "one wheel notch must advance the target by 100px"
            );
            assert!(panel.tree_scroll().is_animating());
        });

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_file_tree_entry_invariants() {
        use crate::fs::workspace_index::FileTreeEntryKind;
        let file = FileTreeEntry::new_file(PathBuf::from("/ws/main.rs"), "main.rs".to_string(), 1);
        assert_eq!(file.kind, FileTreeEntryKind::File);
        assert!(!file.is_dir());
        assert!(!file.is_expanded());

        let collapsed_dir =
            FileTreeEntry::new_dir(PathBuf::from("/ws/src"), "src".to_string(), 0, false);
        assert_eq!(
            collapsed_dir.kind,
            FileTreeEntryKind::Directory { is_expanded: false }
        );
        assert!(collapsed_dir.is_dir());
        assert!(!collapsed_dir.is_expanded());

        let expanded_dir =
            FileTreeEntry::new_dir(PathBuf::from("/ws/src"), "src".to_string(), 0, true);
        assert_eq!(
            expanded_dir.kind,
            FileTreeEntryKind::Directory { is_expanded: true }
        );
        assert!(expanded_dir.is_dir());
        assert!(expanded_dir.is_expanded());

        let temp_dir = tempfile::tempdir().unwrap();
        let guide_dir = temp_dir.path().join("guide");
        std::fs::create_dir_all(&guide_dir).unwrap();
        let guide_index = guide_dir.join("index.md");
        std::fs::write(&guide_index, "# Guide\n").unwrap();

        let collocated =
            FileTreeEntry::new_collocated_doc(guide_dir.clone(), "guide".to_string(), 0);
        assert_eq!(collocated.kind, FileTreeEntryKind::CollocatedDocument);
        assert!(!collocated.is_dir());
        assert!(collocated.is_collocated_doc());
        assert!(!collocated.is_expanded());
        assert!(collocated.matches_active_file(Some(&guide_dir.join("index.md"))));
        assert!(collocated.matches_active_file(Some(&guide_dir)));
        assert!(!collocated.matches_active_file(Some(Path::new("/ws/other/index.md"))));
    }

    #[gpui::test]
    fn test_collocated_filter_and_mode_switch_clears_stale_state(cx: &mut TestAppContext) {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        std::fs::write(root.join("loose.md"), "# Loose").unwrap();
        std::fs::create_dir_all(root.join("cat/guide")).unwrap();
        std::fs::write(root.join("cat/guide/index.md"), "# Guide").unwrap();

        cx.update(|cx| {
            let cfg = crate::config::AppConfig {
                preferences: crate::config::UserPreferences {
                    collocated_mode: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            cx.set_global(cfg);
        });

        let panel = cx.new(|cx| ProjectPanel::new(Some(root.to_path_buf()), cx));
        panel.update(cx, |panel, cx| panel.start_filter_scan(cx));
        cx.run_until_parked();

        // Filtering in collocated mode matches bundle "guide" and excludes "loose.md"
        panel.update(cx, |panel, cx| panel.set_filter_query("guide".into(), cx));
        panel.read_with(cx, |panel, _| {
            let entries = panel.filter_entries();
            let matching_names: Vec<&str> = panel
                .filtered_indices
                .iter()
                .map(|idx| entries[*idx].name.as_str())
                .collect();
            assert_eq!(matching_names, vec!["cat", "guide"]);
            assert!(!entries.iter().any(|entry| entry.name == "loose.md"));
        });

        // Switch off collocated mode -> loose file appears and active modal / bundle expansion cleanup runs
        panel.update(cx, |panel, cx| {
            panel.active_confirm_modal = Some(
                ConfirmModalState::new(ConfirmModalKind::Trash, root.join("cat/guide"), false)
                    .with_collocated_doc(true),
            );
            panel.set_collocated_mode(false, cx);
        });
        cx.run_until_parked();

        panel.read_with(cx, |panel, _| {
            assert!(!panel.collocated_mode());
            assert!(panel.active_confirm_modal().is_none());
            assert!(panel.entries().iter().any(|entry| entry.name == "loose.md"));
        });

        // Select loose.md then switch back on -> non-dir selected_path & stale bundle expansion cleared
        let loose_path = root.join("loose.md");
        let guide_path = root.join("cat/guide");
        panel.update(cx, |panel, cx| {
            panel.set_selected_path(Some(loose_path.clone()), cx);
            panel.expanded_dirs.insert(guide_path.clone());
            panel.set_collocated_mode(true, cx);
        });
        cx.run_until_parked();

        panel.read_with(cx, |panel, _| {
            assert!(panel.selected_path().is_none());
            assert!(!panel.is_expanded(&guide_path));
        });
    }

    #[gpui::test]
    fn test_filter_index_defers_scans_until_focused_or_queried(cx: &mut TestAppContext) {
        init_test_globals(cx);
        let temp_dir = tempfile::tempdir().unwrap();
        let root_a = temp_dir.path().join("a");
        let root_b = temp_dir.path().join("b");
        std::fs::create_dir_all(root_a.join("nested")).unwrap();
        std::fs::create_dir_all(root_b.join("nested")).unwrap();
        std::fs::write(root_a.join("nested/note.md"), "a").unwrap();
        std::fs::write(root_b.join("nested/other.md"), "b").unwrap();

        let (panel, cx) = cx.add_window_view(|_window, cx| ProjectPanel::new(Some(root_a), cx));
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(!panel.has_filter_index_activity());
        });

        panel.update(cx, |panel, cx| {
            panel.set_root_dir(Some(root_b), cx);
            panel.refresh_tree(cx);
            panel.set_filter_visible(true, cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(!panel.has_filter_index_activity());
        });

        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.focus_filter(window, cx));
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(panel.filter_snapshot.is_some());
            assert!(panel.filter_entries().iter().any(|e| e.name == "other.md"));
        });

        panel.update(cx, |panel, cx| panel.set_filter_visible(false, cx));
        panel.read_with(cx, |panel, _| {
            assert!(!panel.has_filter_index_activity());
            assert!(!panel.file_index.is_populated());
        });
    }

    #[gpui::test]
    fn test_project_panel_respects_gitignore_in_tree_and_filter(cx: &mut TestAppContext) {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), "secret.md\nignored_dir/\n").unwrap();
        std::fs::create_dir_all(root.join("ignored_dir")).unwrap();
        std::fs::write(root.join("ignored_dir/hidden.md"), "hidden").unwrap();
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::write(root.join("dist/bundle.md"), "dist").unwrap();
        std::fs::write(root.join("secret.md"), "secret").unwrap();
        std::fs::write(root.join("visible.md"), "visible").unwrap();

        let panel = cx.update(|cx| cx.new(|cx| ProjectPanel::new(Some(root.to_path_buf()), cx)));
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            let names: Vec<&str> = panel.entries().iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, vec!["visible.md"]);
        });

        panel.update(cx, |panel, cx| panel.set_filter_query("md".into(), cx));
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            let names: Vec<&str> = panel
                .filter_entries()
                .iter()
                .map(|e| e.name.as_str())
                .collect();
            assert_eq!(names, vec!["visible.md"]);
        });
    }

    #[gpui::test]
    fn test_project_panel_lists_and_filters_standalone_files_without_root_dir(
        cx: &mut TestAppContext,
    ) {
        init_test_globals(cx);
        let temp_dir = tempfile::tempdir().unwrap();
        let file_a = temp_dir.path().join("alpha.md");
        let file_b = temp_dir.path().join("beta.md");
        let file_b2 = temp_dir.path().join("beta_two.md");
        let sibling = temp_dir.path().join("unopened.md");
        std::fs::write(&file_a, "# A").unwrap();
        std::fs::write(&file_b, "# B").unwrap();
        std::fs::write(&file_b2, "# B2").unwrap();
        std::fs::write(&sibling, "# Unopened").unwrap();

        let (panel, cx) = cx.add_window_view(|_window, cx| ProjectPanel::new(None, cx));
        cx.run_until_parked();
        panel.read_with(cx, |panel, cx| {
            use crate::i18n::{ActiveLocale, TextKey};
            assert!(panel.root_dir().is_none());
            assert!(panel.entries().is_empty());
            assert_eq!(cx.t(TextKey::ProjectNoFolderOpened), "No folder opened");
            assert_eq!(cx.t(TextKey::ProjectNoMatchingFiles), "No matching files");
        });
        assert!(
            cx.debug_bounds("project_panel_no_folder_opened").is_some(),
            "rootless empty panel should render 'No folder opened' placeholder"
        );
        assert!(cx.debug_bounds("project_panel_no_matching_files").is_none());
        assert!(cx.debug_bounds("project_panel_tree_scroll").is_none());

        panel.update(cx, |panel, cx| {
            panel.set_standalone_files(vec![file_a.clone(), file_b.clone()], cx);
            panel.set_filter_visible(true, cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            let names: Vec<&str> = panel.entries().iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, vec!["alpha.md", "beta.md"]);
        });
        assert!(cx.debug_bounds("project_panel_tree_scroll").is_some());
        let alpha_bounds = cx
            .debug_bounds("file_tree_row_alpha.md")
            .expect("alpha.md row should render");
        let beta_bounds = cx
            .debug_bounds("file_tree_row_beta.md")
            .expect("beta.md row should render");
        assert!(
            beta_bounds.origin.y > alpha_bounds.origin.y,
            "beta.md should render below alpha.md before filtering"
        );

        // Filter via the UI filter input and verify beta.md moves to the top row
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.focus_filter(window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("beta");
        cx.run_until_parked();

        let filtered_beta_bounds = cx
            .debug_bounds("file_tree_row_beta.md")
            .expect("filtered beta.md row should render");
        assert_eq!(
            filtered_beta_bounds.origin.y, alpha_bounds.origin.y,
            "beta.md should move to row 0 when alpha.md is filtered out"
        );

        // Updating standalone_files while filter is active immediately updates filtered UI results
        panel.update(cx, |panel, cx| {
            panel.set_standalone_files(vec![file_a.clone(), file_b.clone(), file_b2.clone()], cx);
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("file_tree_row_beta_two.md").is_some(),
            "new standalone file matching active filter should appear immediately"
        );

        // Non-matching query renders "No matching files" placeholder
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.focus_filter(window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("zzz_no_match");
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("project_panel_no_matching_files").is_some(),
            "unmatched filter on standalone files should render 'No matching files'"
        );

        panel.update(cx, |panel, cx| {
            panel.set_filter_visible(false, cx);
            panel.set_standalone_files(Vec::new(), cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(panel.entries().is_empty());
        });
    }

    #[gpui::test]
    fn test_rootless_collocated_standalone_dedup_toggle_and_filter(cx: &mut TestAppContext) {
        init_test_globals(cx);
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        let note_bundle = root.join("note");
        let note_index = note_bundle.join("index.md");
        let nested_other = note_bundle.join("sub/other.md");
        let loose = root.join("loose.md");
        std::fs::create_dir_all(nested_other.parent().unwrap()).unwrap();
        std::fs::write(&note_index, "# Note").unwrap();
        std::fs::write(&nested_other, "# Other").unwrap();
        std::fs::write(&loose, "# Loose").unwrap();

        cx.update(|cx| {
            cx.set_global(AppConfig {
                preferences: crate::config::UserPreferences {
                    collocated_mode: true,
                    ..Default::default()
                },
                ..Default::default()
            });
        });

        let (panel, cx) = cx.add_window_view(|_window, cx| ProjectPanel::new(None, cx));
        panel.update(cx, |panel, cx| {
            panel.set_filter_visible(true, cx);
            panel.set_standalone_files(
                vec![
                    note_index.clone(),
                    note_index.clone(),
                    nested_other.clone(),
                    loose.clone(),
                    loose.clone(),
                ],
                cx,
            );
        });
        cx.run_until_parked();

        panel.read_with(cx, |panel, _| {
            assert!(panel.collocated_mode());
            let entries = panel.entries();
            assert_eq!(entries.len(), 3);
            assert_eq!(entries[0].path, note_bundle);
            assert_eq!(entries[0].name, "note");
            assert!(entries[0].is_collocated_doc());
            assert_eq!(entries[1].path, nested_other);
            assert_eq!(entries[1].name, "other.md");
            assert_eq!(entries[2].path, loose);
            assert_eq!(entries[2].name, "loose.md");

            // Regression check: filtering for "other" must not falsely match ancestor bundle "note"
            let matched = matching_file_tree_entry_indices(entries, "other");
            assert_eq!(matched, vec![1]);
        });

        let note_bounds = cx
            .debug_bounds("file_tree_row_note")
            .expect("collapsed bundle row should render");

        // Filter via UI and confirm "other.md" shifts into row 0 (so "note" is excluded)
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.focus_filter(window, cx));
        });
        cx.run_until_parked();
        cx.simulate_input("other");
        cx.run_until_parked();
        let filtered_other_bounds = cx
            .debug_bounds("file_tree_row_other.md")
            .expect("other.md should render when filtered");
        assert_eq!(
            filtered_other_bounds.origin.y, note_bounds.origin.y,
            "ancestor CollocatedDocument 'note' must not render above 'other.md' on 'other' filter"
        );

        // Toggling collocated_mode while rootless rebuilds standalone entries
        panel.update(cx, |panel, cx| {
            panel.set_filter_visible(false, cx);
            panel.set_collocated_mode(false, cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(!panel.collocated_mode());
            assert_eq!(panel.entries()[0].path, note_index);
            assert_eq!(panel.entries()[0].name, "index.md");
            assert!(!panel.entries()[0].is_collocated_doc());
        });

        panel.update(cx, |panel, cx| {
            panel.set_collocated_mode(true, cx);
        });
        cx.run_until_parked();
        panel.read_with(cx, |panel, _| {
            assert!(panel.collocated_mode());
            assert_eq!(panel.entries()[0].path, note_bundle);
            assert!(panel.entries()[0].is_collocated_doc());
        });
    }

    #[gpui::test]
    fn test_rootless_reveal_path_context_menu_and_drag_restrictions(cx: &mut TestAppContext) {
        init_test_globals(cx);
        let temp_dir = tempfile::tempdir().unwrap();
        let dir = temp_dir.path().join("dir");
        let sub = dir.join("sub");
        let doc = sub.join("doc.md");
        let other = dir.join("other.md");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(&doc, "# Doc").unwrap();
        std::fs::write(&other, "# Other").unwrap();

        let (panel, cx) = cx.add_window_view(|_window, cx| ProjectPanel::new(None, cx));
        panel.update(cx, |panel, cx| {
            panel.set_standalone_files(vec![doc.clone(), other.clone()], cx);
            panel.clipboard = FileClipboard::Copy(other.clone());
            // reveal_path must be a no-op when root_dir is None
            panel.reveal_path(&doc, cx);
        });
        cx.run_until_parked();

        panel.read_with(cx, |panel, _| {
            assert!(!panel.is_expanded(&dir));
            assert!(!panel.is_expanded(&sub));
            assert!(!panel.is_expanded(temp_dir.path()));
        });

        // Right-click standalone row in UI to open rootless context menu
        let doc_row_center = cx
            .debug_bounds("file_tree_row_doc.md")
            .expect("doc.md row bounds")
            .center();
        cx.simulate_mouse_down(doc_row_center, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(doc_row_center, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();

        panel.read_with(cx, |panel, _| {
            let cm = panel
                .active_context_menu()
                .expect("right-click should open context menu");
            assert!(!cm.has_root);
            assert_eq!(cm.target_path, doc);
        });

        // Clicking disabled workspace-tree-only items must do nothing
        for selector in [
            "menu_item_New File in Folder",
            "menu_item_New Folder in Folder",
            "menu_item_Duplicate",
            "menu_item_Paste into Folder",
        ] {
            let pos = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(pos, Modifiers::default());
            cx.run_until_parked();
            panel.read_with(cx, |panel, _| {
                assert!(
                    panel.inline_input().is_none(),
                    "{selector} must be disabled in rootless mode"
                );
                assert!(panel.active_context_menu().is_some());
            });
        }

        // Direct action execution and keyboard shortcuts for workspace-tree-only actions are also guarded
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                for action in [
                    ContextMenuAction::NewFile,
                    ContextMenuAction::NewFolder,
                    ContextMenuAction::Cut,
                    ContextMenuAction::Copy,
                    ContextMenuAction::Duplicate,
                    ContextMenuAction::Paste,
                ] {
                    panel.open_context_menu(
                        point(px(10.0), px(10.0)),
                        doc.clone(),
                        false,
                        false,
                        cx,
                    );
                    panel.execute_context_menu_action(action, window, cx);
                    assert!(panel.inline_input().is_none());
                }
                assert_eq!(panel.clipboard(), &FileClipboard::Copy(other.clone()));

                panel.set_selected_path(Some(doc.clone()), cx);
                panel.handle_entry_action(ContextMenuAction::Cut, window, cx);
                panel.handle_entry_action(ContextMenuAction::Paste, window, cx);
                assert_eq!(panel.clipboard(), &FileClipboard::Copy(other.clone()));
            });
        });
        assert!(!sub.join("doc copy.md").exists());
        assert!(!sub.join("other.md").exists());

        // Allowed rootless actions (CopyPath, Rename, Delete modal) still work
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                panel.open_context_menu(point(px(10.0), px(10.0)), doc.clone(), false, false, cx);
                panel.execute_context_menu_action(ContextMenuAction::CopyPath, window, cx);
            });
        });
        let copied = cx
            .update(|_window, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap();
        assert_eq!(PathBuf::from(copied), doc);

        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                panel.open_context_menu(point(px(10.0), px(10.0)), doc.clone(), false, false, cx);
                panel.execute_context_menu_action(ContextMenuAction::Rename, window, cx);
                assert!(matches!(
                    panel.inline_input().map(|i| i.read(cx).kind().clone()),
                    Some(InlineInputKind::Rename { .. })
                ));
                panel.handle_inline_cancel(cx);

                panel.open_context_menu(point(px(10.0), px(10.0)), doc.clone(), false, false, cx);
                panel.execute_context_menu_action(ContextMenuAction::Delete, window, cx);
                assert!(panel.active_confirm_modal().is_some());
                panel.cancel_delete_modal(cx);

                // Moving entries is also disabled when rootless
                assert!(!panel.move_entry_to(&doc, &dir, cx));
            });
        });
        assert!(doc.exists());
        assert!(!dir.join("doc.md").exists());
    }

    #[gpui::test]
    fn test_empty_workspace_inline_new_file_renders_single_row(cx: &mut TestAppContext) {
        init_test_globals(cx);
        let temp_dir = tempfile::tempdir().unwrap();
        let empty_root = temp_dir.path().to_path_buf();

        let (panel, cx) =
            cx.add_window_view(|_window, cx| ProjectPanel::new(Some(empty_root.clone()), cx));
        cx.run_until_parked();

        panel.read_with(cx, |panel, _| {
            assert!(panel.entries().is_empty());
        });
        assert!(
            cx.debug_bounds("project_panel_empty_workspace").is_some(),
            "empty root should render empty workspace placeholder"
        );
        assert!(
            cx.debug_bounds("project_panel_tree_scroll").is_none(),
            "uniform_list must not render for empty root"
        );

        // Right-click empty workspace background and click New File
        let empty_center = cx
            .debug_bounds("project_panel_empty_workspace")
            .unwrap()
            .center();
        cx.simulate_mouse_down(empty_center, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(empty_center, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();

        let new_file_center = cx
            .debug_bounds("menu_item_New File")
            .expect("New File menu item")
            .center();
        cx.simulate_click(new_file_center, Modifiers::default());
        cx.run_until_parked();

        panel.read_with(cx, |panel, cx| {
            assert!(matches!(
                panel.inline_input().map(|i| i.read(cx).kind().clone()),
                Some(InlineInputKind::NewFile { ref parent }) if parent == &empty_root
            ));
        });
        assert!(
            cx.debug_bounds("project_panel_empty_inline_container")
                .is_some(),
            "empty-root NewFile should render inside render_empty_state"
        );
        let inline_bounds = cx
            .debug_bounds("inline_tree_input_row")
            .expect("inline_tree_input_row should render");
        assert_eq!(inline_bounds.size.height, px(26.0));
        assert!(
            cx.debug_bounds("project_panel_tree_scroll").is_none(),
            "tree_items uniform_list must NOT render while empty workspace shows inline_input"
        );

        // Committing the inline input creates the file and transitions to the tree list
        cx.simulate_input("created.md");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert!(empty_root.join("created.md").is_file());
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.entries().len(), 1);
            assert_eq!(panel.entries()[0].name, "created.md");
        });
        assert!(cx.debug_bounds("project_panel_tree_scroll").is_some());
    }
}
