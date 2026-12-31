//! Modal dialog collecting declarative form inputs for plugin commands and two-phase prompts.

use gpui::prelude::*;
use gpui::*;

use crate::buffer::{Position, SourceLine};
use crate::i18n::{ActiveLocale, TextKey};
use crate::plugins::{FormFieldDef, FormFieldKind, FormSpec};
use crate::theme::ThemeManager;
use crate::ui::{
    ControlHeight, FontSize, LineHeight, OptionPill, Radius, Spacing, Switch, TextInput,
    TextInputBg, TextInputEvent,
};

#[derive(Clone, Debug, PartialEq)]
pub enum PluginFormModalEvent {
    Submit(serde_json::Value),
    Cancel,
}

enum FieldValueState {
    Text(Entity<TextInput>),
    Select(usize),
    Toggle(bool),
}

struct FormFieldEntry {
    def: FormFieldDef,
    state: FieldValueState,
}

/// Interactive modal collecting values for a validated [`FormSpec`].
pub struct PluginFormModal {
    spec: FormSpec,
    fields: Vec<FormFieldEntry>,
    validation_error: Option<String>,
    focus_handle: FocusHandle,
    needs_initial_focus: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PluginFormModalEvent> for PluginFormModal {}

impl Focusable for PluginFormModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PluginFormModal {
    pub fn new(spec: FormSpec, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let mut fields = Vec::with_capacity(spec.fields.len());

        for def in &spec.fields {
            let state = match def.kind {
                FormFieldKind::Text => {
                    let initial = def
                        .default
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let placeholder = def.placeholder.clone().unwrap_or_default();
                    let field_id = def.id.clone();
                    let input = cx.new(|cx| {
                        let mut ti = TextInput::new(&initial, cx)
                            .id(SharedString::from(format!("plugin_form_input_{field_id}")))
                            .height(ControlHeight::MD)
                            .radius(Radius::MD)
                            .padding_x(Spacing::SM)
                            .bg(TextInputBg::Surface);
                        if !placeholder.is_empty() {
                            ti = ti.placeholder(placeholder);
                        }
                        ti
                    });
                    let sub =
                        cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| match event {
                            TextInputEvent::Changed(_) => {
                                if this.validation_error.take().is_some() {
                                    cx.notify();
                                }
                            }
                            TextInputEvent::Commit(_) => this.submit(cx),
                            TextInputEvent::Cancel => cx.emit(PluginFormModalEvent::Cancel),
                        });
                    subscriptions.push(sub);
                    FieldValueState::Text(input)
                }
                FormFieldKind::Select => {
                    let initial_idx = def
                        .default
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .and_then(|s| def.options.iter().position(|opt| opt == s))
                        .unwrap_or(0);
                    FieldValueState::Select(initial_idx)
                }
                FormFieldKind::Toggle => {
                    let initial = def
                        .default
                        .as_ref()
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    FieldValueState::Toggle(initial)
                }
            };
            fields.push(FormFieldEntry {
                def: def.clone(),
                state,
            });
        }

        Self {
            spec,
            fields,
            validation_error: None,
            focus_handle: cx.focus_handle(),
            needs_initial_focus: true,
            _subscriptions: subscriptions,
        }
    }

    pub fn spec(&self) -> &FormSpec {
        &self.spec
    }

    /// Programmatically updates a field value (used by tests and keyboard shortcuts).
    pub fn set_field_value(
        &mut self,
        field_id: &str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.fields.iter_mut().find(|f| f.def.id == field_id) {
            match &mut entry.state {
                FieldValueState::Text(input) => {
                    if let Some(s) = value.as_str() {
                        let s = s.to_string();
                        input.update(cx, |ti, cx| {
                            let line = SourceLine::new(0);
                            let start = Position::new(line, 0);
                            let end = Position::new(line, ti.buffer().line_len(line));
                            ti.buffer_mut().replace_range((start, end), &s);
                            cx.notify();
                        });
                    }
                }
                FieldValueState::Select(idx) => {
                    if let Some(s) = value.as_str()
                        && let Some(pos) = entry.def.options.iter().position(|opt| opt == s)
                    {
                        *idx = pos;
                    } else if let Some(n) = value.as_u64()
                        && (n as usize) < entry.def.options.len()
                    {
                        *idx = n as usize;
                    }
                }
                FieldValueState::Toggle(checked) => {
                    if let Some(b) = value.as_bool() {
                        *checked = b;
                    }
                }
            }
            self.validation_error = None;
            cx.notify();
        }
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let mut out = serde_json::Map::new();
        for entry in &self.fields {
            match &entry.state {
                FieldValueState::Text(input) => {
                    let val = input.read(cx).text();
                    if entry.def.required && val.trim().is_empty() {
                        self.validation_error = Some(cx.tf(
                            TextKey::PluginFormRequiredError,
                            &[("field", entry.def.label.as_str())],
                        ));
                        cx.notify();
                        return;
                    }
                    out.insert(entry.def.id.clone(), serde_json::Value::String(val));
                }
                FieldValueState::Select(idx) => {
                    let selected = entry.def.options.get(*idx).cloned().unwrap_or_default();
                    out.insert(entry.def.id.clone(), serde_json::Value::String(selected));
                }
                FieldValueState::Toggle(checked) => {
                    out.insert(entry.def.id.clone(), serde_json::Value::Bool(*checked));
                }
            }
        }
        self.validation_error = None;
        cx.emit(PluginFormModalEvent::Submit(serde_json::Value::Object(out)));
    }
}

impl Render for PluginFormModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_initial_focus {
            self.needs_initial_focus = false;
            if let Some(FieldValueState::Text(first)) = self.fields.first().map(|f| &f.state) {
                let fh = first.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            } else {
                window.focus(&self.focus_handle, cx);
            }
        }

        let theme = cx.global::<ThemeManager>().theme().clone();
        let cancel_label = cx.t(TextKey::PluginFormCancel).to_string();
        let submit_label = self
            .spec
            .submit_label
            .clone()
            .unwrap_or_else(|| cx.t(TextKey::PluginFormSubmit).to_string());

        let field_rows: Vec<AnyElement> = self
            .fields
            .iter()
            .enumerate()
            .map(|(field_idx, entry)| {
                let label = if entry.def.required {
                    format!("{} *", entry.def.label)
                } else {
                    entry.def.label.clone()
                };
                let control = match &entry.state {
                    FieldValueState::Text(input) => div()
                        .w_full()
                        .rounded(Radius::MD)
                        .border_1()
                        .border_color(theme.border)
                        .child(input.clone())
                        .into_any_element(),
                    FieldValueState::Select(selected_idx) => {
                        let pills: Vec<AnyElement> = entry
                            .def
                            .options
                            .iter()
                            .enumerate()
                            .map(|(opt_idx, opt)| {
                                let fid = entry.def.id.clone();
                                OptionPill::new(
                                    SharedString::from(format!("plugin_form_{fid}_opt_{opt_idx}")),
                                    opt.clone(),
                                    *selected_idx == opt_idx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(f) = this.fields.get_mut(field_idx) {
                                        f.state = FieldValueState::Select(opt_idx);
                                        cx.notify();
                                    }
                                }))
                                .into_any_element()
                            })
                            .collect();
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(Spacing::XS)
                            .children(pills)
                            .into_any_element()
                    }
                    FieldValueState::Toggle(checked) => {
                        let fid = entry.def.id.clone();
                        Switch::new(
                            SharedString::from(format!("plugin_form_toggle_{fid}")),
                            *checked,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(f) = this.fields.get_mut(field_idx)
                                && let FieldValueState::Toggle(c) = &mut f.state
                            {
                                *c = !*c;
                                cx.notify();
                            }
                        }))
                        .into_any_element()
                    }
                };

                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(Spacing::XS)
                    .child(
                        div()
                            .text_size(FontSize::SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(label),
                    )
                    .child(control)
                    .into_any_element()
            })
            .collect();

        let btn_bg = theme.btn_bg;
        let btn_hover = theme.btn_hover;
        let btn_active = theme.btn_active;
        let btn_text = theme.btn_text;
        let p_bg = theme.btn_primary_bg;
        let p_hover = theme.btn_primary_hover;
        let p_active = theme.btn_primary_active;
        let p_text = theme.btn_primary_text;

        div()
            .id("plugin_form_modal_backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(PluginFormModalEvent::Cancel)),
            )
            .child(
                div()
                    .id("plugin_form_modal")
                    .debug_selector(|| "plugin_form_modal".to_string())
                    .track_focus(&self.focus_handle)
                    .w(px(460.0))
                    .max_w(relative(0.92))
                    .p(Spacing::LG)
                    .rounded(Radius::XL)
                    .bg(theme.bg_elevated)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(Spacing::MD)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        match event.keystroke.key.as_str() {
                            "escape" => {
                                cx.stop_propagation();
                                cx.emit(PluginFormModalEvent::Cancel);
                            }
                            "enter" => {
                                cx.stop_propagation();
                                this.submit(cx);
                            }
                            _ => {}
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(Spacing::XXS)
                            .child(
                                div()
                                    .text_size(FontSize::TITLE)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(self.spec.title.clone()),
                            )
                            .when_some(self.spec.description.as_ref(), |this, desc| {
                                this.child(
                                    div()
                                        .text_size(FontSize::SM)
                                        .line_height(LineHeight::SM)
                                        .text_color(theme.text_secondary)
                                        .child(desc.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(Spacing::SM)
                            .children(field_rows),
                    )
                    .when_some(self.validation_error.as_ref(), |this, err| {
                        this.child(
                            div()
                                .text_size(FontSize::CAPTION)
                                .text_color(theme.text_danger)
                                .child(err.clone()),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap(Spacing::SM)
                            .child(
                                div()
                                    .id("plugin_form_cancel")
                                    .debug_selector(|| "plugin_form_cancel".to_string())
                                    .h(ControlHeight::LG)
                                    .px(px(14.0))
                                    .rounded(Radius::MD)
                                    .bg(btn_bg)
                                    .hover(move |s| s.bg(btn_hover))
                                    .active(move |s| s.bg(btn_active))
                                    .text_color(btn_text)
                                    .text_size(FontSize::SM)
                                    .font_weight(FontWeight::MEDIUM)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(PluginFormModalEvent::Cancel);
                                    }))
                                    .child(cancel_label),
                            )
                            .child(
                                div()
                                    .id("plugin_form_submit")
                                    .debug_selector(|| "plugin_form_submit".to_string())
                                    .h(ControlHeight::LG)
                                    .px(px(14.0))
                                    .rounded(Radius::MD)
                                    .bg(p_bg)
                                    .hover(move |s| s.bg(p_hover))
                                    .active(move |s| s.bg(p_active))
                                    .text_color(p_text)
                                    .text_size(FontSize::SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit(cx);
                                    }))
                                    .child(submit_label),
                            ),
                    ),
            )
    }
}
