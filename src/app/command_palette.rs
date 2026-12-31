//! Global fuzzy-filtered Command Palette aggregating built-in and plugin actions.

use gpui::prelude::*;
use gpui::*;

use crate::app::actions::{
    ExportHtml, ExportPdf, FindInDocument, FindInWorkspace, NewTab, NewWindow, OpenFile,
    OpenFolder, OpenPluginPanel, OpenSettings, ReloadPlugins, ReplaceInDocument, RunExporter,
    RunImporter, RunPluginCommand, SaveFile, SaveFileAs, ToggleRenderMode, ToggleSidebar,
    display_keystroke_for,
};
use crate::buffer::{Position, SourceLine};
use crate::i18n::{ActiveLocale, TextKey};
use crate::plugins::PluginManager;
use crate::theme::ThemeManager;
use crate::ui::{ControlHeight, FontSize, Radius, Spacing, TextInput, TextInputBg, TextInputEvent};

pub struct CommandPaletteEntry {
    pub id: String,
    pub title: String,
    pub category: String,
    pub shortcut: String,
    pub action: Box<dyn Action>,
}

pub enum CommandPaletteEvent {
    Execute(Box<dyn Action>),
    Dismiss,
}

/// Case-insensitive subsequence fuzzy matcher favoring prefixes, word boundaries, and contiguous runs.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let q: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return Some(0);
    }
    let c: Vec<char> = candidate.chars().collect();
    let c_lower: Vec<char> = c.iter().flat_map(|ch| ch.to_lowercase()).collect();

    let mut qi = 0usize;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;

    for (ci, &ch) in c_lower.iter().enumerate() {
        if qi < q.len() && ch == q[qi] {
            score += 10;
            if ci == 0 {
                score += 12;
            } else if matches!(c[ci - 1], ' ' | ':' | '_' | '-' | '/' | '.') {
                score += 8;
            }
            if prev_match == Some(ci.wrapping_sub(1)) {
                score += 15;
            }
            prev_match = Some(ci);
            qi += 1;
        }
    }

    if qi == q.len() {
        // Slightly prefer shorter exact/tight matches.
        Some(score - (c.len().saturating_sub(q.len()) as i32))
    } else {
        None
    }
}

pub struct CommandPalette {
    query_input: Entity<TextInput>,
    entries: Vec<CommandPaletteEntry>,
    filtered: Vec<usize>,
    selected: usize,
    focus_handle: FocusHandle,
    needs_initial_focus: bool,
    _input_sub: Subscription,
}

impl EventEmitter<CommandPaletteEvent> for CommandPalette {}

impl Focusable for CommandPalette {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CommandPalette {
    pub fn new(can_export: bool, cx: &mut Context<Self>) -> Self {
        let placeholder = cx.t(TextKey::CommandPalettePlaceholder).to_string();
        let query_input = cx.new(|cx| {
            TextInput::new("", cx)
                .id("command_palette_input")
                .placeholder(placeholder)
                .height(ControlHeight::LG)
                .radius(Radius::MD)
                .padding_x(Spacing::SM)
                .bg(TextInputBg::Surface)
        });
        let input_sub = cx.subscribe(
            &query_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed(q) => {
                    this.refilter(q);
                    cx.notify();
                }
                TextInputEvent::Commit(_) => this.execute_selected(cx),
                TextInputEvent::Cancel => cx.emit(CommandPaletteEvent::Dismiss),
            },
        );

        let entries = collect_entries(can_export, cx);
        let filtered: Vec<usize> = (0..entries.len()).collect();

        Self {
            query_input,
            entries,
            filtered,
            selected: 0,
            focus_handle: cx.focus_handle(),
            needs_initial_focus: true,
            _input_sub: input_sub,
        }
    }

    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        let q = query.to_string();
        self.query_input.update(cx, |ti, cx| {
            let line = SourceLine::new(0);
            let start = Position::new(line, 0);
            let end = Position::new(line, ti.buffer().line_len(line));
            ti.buffer_mut().replace_range((start, end), &q);
            cx.notify();
        });
        self.refilter(&q);
        cx.notify();
    }

    fn refilter(&mut self, query: &str) {
        let mut scored: Vec<(i32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let title_score = fuzzy_score(query, &entry.title);
                let full_score = fuzzy_score(query, &format!("{} {}", entry.category, entry.title));
                let best = match (title_score, full_score) {
                    (Some(a), Some(b)) => Some(a.max(b - 5)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b - 5),
                    (None, None) => None,
                };
                best.map(|s| (s, idx))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.filtered = scored.into_iter().map(|(_, idx)| idx).collect();
        self.selected = 0;
    }

    pub fn filtered_entries(&self) -> Vec<&CommandPaletteEntry> {
        self.filtered
            .iter()
            .filter_map(|&idx| self.entries.get(idx))
            .collect()
    }

    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            return;
        }
        let len = self.filtered.len() as isize;
        let next = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.selected = next;
        cx.notify();
    }

    pub fn execute_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(&idx) = self.filtered.get(self.selected)
            && let Some(entry) = self.entries.get(idx)
        {
            cx.emit(CommandPaletteEvent::Execute(entry.action.boxed_clone()));
        }
    }
}

fn collect_entries(can_export: bool, cx: &App) -> Vec<CommandPaletteEntry> {
    let mut entries = vec![
        CommandPaletteEntry {
            id: "new_tab".to_string(),
            title: cx.t(TextKey::MenuNewTab).to_string(),
            category: "File".to_string(),
            shortcut: display_keystroke_for("NewTab", cx),
            action: NewTab.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "new_window".to_string(),
            title: cx.t(TextKey::MenuNewWindow).to_string(),
            category: "File".to_string(),
            shortcut: display_keystroke_for("NewWindow", cx),
            action: NewWindow.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "open_file".to_string(),
            title: cx.t(TextKey::MenuOpenFile).to_string(),
            category: "File".to_string(),
            shortcut: display_keystroke_for("OpenFile", cx),
            action: OpenFile.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "open_folder".to_string(),
            title: cx.t(TextKey::MenuOpenFolder).to_string(),
            category: "File".to_string(),
            shortcut: display_keystroke_for("OpenFolder", cx),
            action: OpenFolder.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "save".to_string(),
            title: cx.t(TextKey::MenuSave).to_string(),
            category: "File".to_string(),
            shortcut: display_keystroke_for("SaveFile", cx),
            action: SaveFile.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "save_as".to_string(),
            title: cx.t(TextKey::MenuSaveAs).to_string(),
            category: "File".to_string(),
            shortcut: display_keystroke_for("SaveFileAs", cx),
            action: SaveFileAs.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "find".to_string(),
            title: cx.t(TextKey::MenuFind).to_string(),
            category: "Edit".to_string(),
            shortcut: display_keystroke_for("FindInDocument", cx),
            action: FindInDocument.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "replace".to_string(),
            title: cx.t(TextKey::MenuReplace).to_string(),
            category: "Edit".to_string(),
            shortcut: display_keystroke_for("ReplaceInDocument", cx),
            action: ReplaceInDocument.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "find_in_files".to_string(),
            title: cx.t(TextKey::MenuFindInFiles).to_string(),
            category: "Edit".to_string(),
            shortcut: display_keystroke_for("FindInWorkspace", cx),
            action: FindInWorkspace.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "toggle_sidebar".to_string(),
            title: cx.t(TextKey::MenuSidebar).to_string(),
            category: "View".to_string(),
            shortcut: display_keystroke_for("ToggleSidebar", cx),
            action: ToggleSidebar.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "toggle_render_mode".to_string(),
            title: cx.t(TextKey::ActionToggleRenderMode).to_string(),
            category: "View".to_string(),
            shortcut: display_keystroke_for("ToggleRenderMode", cx),
            action: ToggleRenderMode.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "settings".to_string(),
            title: cx.t(TextKey::MenuSettings).to_string(),
            category: "General".to_string(),
            shortcut: display_keystroke_for("OpenSettings", cx),
            action: OpenSettings.boxed_clone(),
        },
        CommandPaletteEntry {
            id: "reload_plugins".to_string(),
            title: cx.t(TextKey::MenuReloadPlugins).to_string(),
            category: "Plugins".to_string(),
            shortcut: String::new(),
            action: ReloadPlugins.boxed_clone(),
        },
    ];

    if can_export {
        entries.push(CommandPaletteEntry {
            id: "export_html".to_string(),
            title: cx.t(TextKey::MenuExportHtml).to_string(),
            category: "Export".to_string(),
            shortcut: display_keystroke_for("ExportHtml", cx),
            action: ExportHtml.boxed_clone(),
        });
        entries.push(CommandPaletteEntry {
            id: "export_pdf".to_string(),
            title: cx.t(TextKey::MenuExportPdf).to_string(),
            category: "Export".to_string(),
            shortcut: display_keystroke_for("ExportPdf", cx),
            action: ExportPdf.boxed_clone(),
        });
    }

    if let Some(pm) = cx.try_global::<PluginManager>() {
        if can_export {
            for exp in pm.exporters() {
                entries.push(CommandPaletteEntry {
                    id: exp.full_id.clone(),
                    title: cx.tf(
                        TextKey::MenuExportPluginFormat,
                        &[("format", exp.label.as_str())],
                    ),
                    category: exp.plugin_name,
                    shortcut: String::new(),
                    action: RunExporter(exp.full_id).boxed_clone(),
                });
            }
            for cmd in pm.commands() {
                entries.push(CommandPaletteEntry {
                    id: cmd.full_id.clone(),
                    title: cmd.label,
                    category: cmd.plugin_name,
                    shortcut: String::new(),
                    action: RunPluginCommand(cmd.full_id).boxed_clone(),
                });
            }
        }
        for imp in pm.importers() {
            entries.push(CommandPaletteEntry {
                id: imp.full_id.clone(),
                title: cx.tf(
                    TextKey::MenuImportPluginFormat,
                    &[("format", imp.label.as_str())],
                ),
                category: imp.plugin_name,
                shortcut: String::new(),
                action: RunImporter(imp.full_id).boxed_clone(),
            });
        }
        for panel in pm.ui_panels() {
            entries.push(CommandPaletteEntry {
                id: panel.full_id.clone(),
                title: panel.title,
                category: panel.plugin_name,
                shortcut: String::new(),
                action: OpenPluginPanel(panel.full_id).boxed_clone(),
            });
        }
    }

    entries
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_initial_focus {
            self.needs_initial_focus = false;
            let fh = self.query_input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }

        let theme = cx.global::<ThemeManager>().theme().clone();
        let empty_label = cx.t(TextKey::CommandPaletteEmpty).to_string();

        let rows: Vec<AnyElement> = self
            .filtered
            .iter()
            .enumerate()
            .take(50)
            .filter_map(|(pos, &idx)| self.entries.get(idx).map(|entry| (pos, entry)))
            .map(|(pos, entry)| {
                let is_selected = pos == self.selected;
                let row_bg = if is_selected {
                    theme.btn_hover
                } else {
                    transparent_black()
                };
                let hover_bg = theme.btn_hover;
                let action = entry.action.boxed_clone();
                let selector = format!("palette_item_{}", entry.id);

                div()
                    .id(SharedString::from(format!("palette_row_{pos}")))
                    .debug_selector(move || selector)
                    .w_full()
                    .px(Spacing::SM)
                    .py(Spacing::XS)
                    .rounded(Radius::MD)
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(Spacing::SM)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(CommandPaletteEvent::Execute(action.boxed_clone()));
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(Spacing::SM)
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(FontSize::CAPTION)
                                    .text_color(theme.text_muted)
                                    .child(entry.category.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(FontSize::SM)
                                    .text_color(theme.text_primary)
                                    .child(entry.title.clone()),
                            ),
                    )
                    .when(!entry.shortcut.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .text_size(FontSize::CAPTION)
                                .text_color(theme.text_muted)
                                .child(entry.shortcut.clone()),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .id("command_palette_backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.35))
            .flex()
            .items_start()
            .justify_center()
            .pt(px(72.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(CommandPaletteEvent::Dismiss)),
            )
            .child(
                div()
                    .id("command_palette")
                    .debug_selector(|| "command_palette".to_string())
                    .track_focus(&self.focus_handle)
                    .w(px(560.0))
                    .max_w(relative(0.92))
                    .max_h(px(440.0))
                    .p(Spacing::SM)
                    .rounded(Radius::XL)
                    .bg(theme.bg_elevated)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(Spacing::XS)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        match event.keystroke.key.as_str() {
                            "up" => {
                                cx.stop_propagation();
                                this.move_selection(-1, cx);
                            }
                            "down" => {
                                cx.stop_propagation();
                                this.move_selection(1, cx);
                            }
                            "enter" => {
                                cx.stop_propagation();
                                this.execute_selected(cx);
                            }
                            "escape" => {
                                cx.stop_propagation();
                                cx.emit(CommandPaletteEvent::Dismiss);
                            }
                            _ => {}
                        }
                    }))
                    .child(
                        div()
                            .w_full()
                            .rounded(Radius::MD)
                            .border_1()
                            .border_color(theme.border)
                            .child(self.query_input.clone()),
                    )
                    .child(
                        div()
                            .id("command_palette_results")
                            .flex_1()
                            .min_h_0()
                            .max_h(px(360.0))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(if rows.is_empty() {
                                vec![
                                    div()
                                        .p(Spacing::MD)
                                        .text_size(FontSize::SM)
                                        .text_color(theme.text_muted)
                                        .child(empty_label)
                                        .into_any_element(),
                                ]
                            } else {
                                rows
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn fuzzy_score_matches_and_ranks_prefixes_higher() {
        assert_eq!(fuzzy_score("", "Anything"), Some(0));
        assert!(fuzzy_score("xyz", "Export as HTML").is_none());

        let prefix = fuzzy_score("exp", "Export as HTML").unwrap();
        let scattered = fuzzy_score("exp", "E... x... p...").unwrap();
        assert!(prefix > scattered);

        let word = fuzzy_score("docx", "Export as Word (.docx)").unwrap();
        assert!(word > 0);
    }
}
