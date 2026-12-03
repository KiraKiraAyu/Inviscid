use gpui::*;

use crate::app::tab_bar::TabMeta;
use crate::editor::Editor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabKind {
    Editor,
    WorkspaceSearch,
}

pub struct TabItem {
    pub(crate) _load_task: Option<Task<()>>,
    pub editor: Entity<Editor>,
    pub(crate) kind: TabKind,
    pub is_pinned: bool,
    pub(crate) _subscription: Subscription,
}

pub fn collect_tabs_meta(tabs: &[TabItem], cx: &App) -> Vec<TabMeta> {
    tabs.iter()
        .map(|tab| match tab.kind {
            TabKind::Editor => {
                let ed = tab.editor.read(cx);
                TabMeta {
                    is_loading: ed.is_loading(),
                    title: ed.title(),
                    is_dirty: ed.is_dirty(),
                    dir_hint: ed.dir_hint(),
                    is_pinned: tab.is_pinned,
                    is_read_only: ed.is_read_only(),
                    has_file_path: ed.file_path().is_some(),
                    supports_editing: ed.is_editable(),
                    can_open_containing_folder: ed.can_open_containing_folder_as_workspace(),
                }
            }
            TabKind::WorkspaceSearch => TabMeta {
                is_loading: false,
                title: "Search".to_string(),
                is_dirty: false,
                dir_hint: None,
                is_pinned: tab.is_pinned,
                is_read_only: false,
                has_file_path: false,
                supports_editing: false,
                can_open_containing_folder: false,
            },
        })
        .collect()
}

pub fn filter_close_other_tabs(tabs: &mut Vec<TabItem>, target_editor: &Entity<Editor>) {
    tabs.retain(|t| t.is_pinned || &t.editor == target_editor);
}

pub fn filter_close_tabs_to_left(tabs: &mut Vec<TabItem>, target_idx: usize) {
    if target_idx >= tabs.len() {
        return;
    }
    let mut new_tabs = Vec::new();
    for (i, tab) in tabs.drain(..).enumerate() {
        if i < target_idx && !tab.is_pinned {
            continue;
        }
        new_tabs.push(tab);
    }
    *tabs = new_tabs;
}

pub fn filter_close_tabs_to_right(tabs: &mut Vec<TabItem>, target_idx: usize) {
    if target_idx >= tabs.len() {
        return;
    }
    let mut new_tabs = Vec::new();
    for (i, tab) in tabs.drain(..).enumerate() {
        if i > target_idx && !tab.is_pinned {
            continue;
        }
        new_tabs.push(tab);
    }
    *tabs = new_tabs;
}

pub fn filter_close_clean_tabs(tabs: &mut Vec<TabItem>, cx: &App) {
    let mut new_tabs = Vec::new();
    for tab in tabs.drain(..) {
        let is_dirty = tab.editor.read(cx).is_dirty();
        if tab.is_pinned || is_dirty {
            new_tabs.push(tab);
        }
    }
    *tabs = new_tabs;
}

pub fn toggle_tab_pin(tabs: &mut Vec<TabItem>, tab_idx: usize) {
    if tab_idx >= tabs.len() {
        return;
    }
    let was_pinned = tabs[tab_idx].is_pinned;
    tabs[tab_idx].is_pinned = !was_pinned;

    let tab = tabs.remove(tab_idx);
    let insert_idx = tabs.iter().take_while(|t| t.is_pinned).count();
    tabs.insert(insert_idx, tab);
}

/// Moves the tab at `from_idx` to `to_idx`, adopting the target slot's pinned state so the
/// `[pinned..., unpinned...]` partition invariant is preserved (matching Zed).
pub fn move_tab(tabs: &mut Vec<TabItem>, from_idx: usize, to_idx: usize) -> Option<usize> {
    if from_idx >= tabs.len() || to_idx >= tabs.len() {
        return None;
    }
    let target_is_pinned = tabs[to_idx].is_pinned;
    if from_idx == to_idx && tabs[from_idx].is_pinned == target_is_pinned {
        return None;
    }
    let mut tab = tabs.remove(from_idx);
    tab.is_pinned = target_is_pinned;
    tabs.insert(to_idx, tab);
    Some(to_idx)
}

/// Moves the tab at `from_idx` to the end of the tab strip and unpins it.
pub fn move_tab_to_end(tabs: &mut Vec<TabItem>, from_idx: usize) -> Option<usize> {
    if from_idx >= tabs.len() {
        return None;
    }
    let last_idx = tabs.len() - 1;
    if from_idx == last_idx && !tabs[from_idx].is_pinned {
        return None;
    }
    let mut tab = tabs.remove(from_idx);
    tab.is_pinned = false;
    tabs.push(tab);
    Some(last_idx)
}
