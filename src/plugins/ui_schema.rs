//! Declarative UI node and form specifications exchanged with WASM plugins.

use std::collections::HashSet;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

pub const MAX_UI_DEPTH: usize = 16;
pub const MAX_UI_NODES: usize = 512;
pub const MAX_TEXT_LEN: usize = 16_384;
pub const MAX_FORM_FIELDS: usize = 20;

/// Semantic text/badge color tone mapped to native host theme tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextTone {
    #[default]
    Default,
    Muted,
    Accent,
    Success,
    Warning,
    Danger,
}

/// Declarative, sandbox-safe UI tree returned by plugin sidebar panels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiNode {
    Column {
        #[serde(default)]
        children: Vec<UiNode>,
        #[serde(default)]
        gap: Option<u32>,
    },
    Row {
        #[serde(default)]
        children: Vec<UiNode>,
        #[serde(default)]
        gap: Option<u32>,
    },
    Heading {
        text: String,
        #[serde(default)]
        level: Option<u8>,
    },
    Text {
        text: String,
        #[serde(default)]
        tone: TextTone,
    },
    Badge {
        text: String,
        #[serde(default)]
        tone: TextTone,
    },
    Divider,
    Markdown {
        content: String,
    },
    KeyValue {
        key: String,
        value: String,
    },
    Button {
        id: String,
        label: String,
        #[serde(default)]
        primary: bool,
        #[serde(default)]
        action_id: Option<String>,
        #[serde(default)]
        payload: Option<serde_json::Value>,
    },
    ListItem {
        id: String,
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        badge: Option<String>,
        #[serde(default)]
        action_id: Option<String>,
        #[serde(default)]
        payload: Option<serde_json::Value>,
    },
}

fn check_text_len(label: &str, text: &str) -> Result<()> {
    if text.len() > MAX_TEXT_LEN {
        bail!("UI {label} exceeds maximum length of {MAX_TEXT_LEN} bytes");
    }
    Ok(())
}

fn validate_node_rec(node: &UiNode, depth: usize, count: &mut usize) -> Result<()> {
    if depth > MAX_UI_DEPTH {
        bail!("UI tree depth exceeds maximum of {MAX_UI_DEPTH}");
    }
    *count += 1;
    if *count > MAX_UI_NODES {
        bail!("UI tree node count exceeds maximum of {MAX_UI_NODES}");
    }

    match node {
        UiNode::Column { children, .. } | UiNode::Row { children, .. } => {
            for child in children {
                validate_node_rec(child, depth + 1, count)?;
            }
        }
        UiNode::Heading { text, .. } | UiNode::Text { text, .. } | UiNode::Badge { text, .. } => {
            check_text_len("text", text)?;
        }
        UiNode::Divider => {}
        UiNode::Markdown { content } => check_text_len("markdown content", content)?,
        UiNode::KeyValue { key, value } => {
            check_text_len("key", key)?;
            check_text_len("value", value)?;
        }
        UiNode::Button { id, label, .. } => {
            if id.trim().is_empty() {
                bail!("UI button id must not be empty");
            }
            check_text_len("button id", id)?;
            check_text_len("button label", label)?;
        }
        UiNode::ListItem {
            id,
            title,
            subtitle,
            badge,
            ..
        } => {
            if id.trim().is_empty() {
                bail!("UI list_item id must not be empty");
            }
            check_text_len("list_item id", id)?;
            check_text_len("list_item title", title)?;
            if let Some(sub) = subtitle {
                check_text_len("list_item subtitle", sub)?;
            }
            if let Some(b) = badge {
                check_text_len("list_item badge", b)?;
            }
        }
    }
    Ok(())
}

/// Validates depth, total node count, and text bounds of a plugin UI tree.
pub fn validate_ui_node(root: &UiNode) -> Result<()> {
    let mut count = 0usize;
    validate_node_rec(root, 1, &mut count)
}

/// Input widget type supported by declarative plugin forms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormFieldKind {
    #[default]
    Text,
    Select,
    Toggle,
}

/// Single field in a manifest pre-form or two-phase command `prompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormFieldDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: FormFieldKind,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub required: bool,
}

/// Modal form definition returned by a plugin command or built from manifest fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormSpec {
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub submit_label: Option<String>,
    pub fields: Vec<FormFieldDef>,
}

/// Validates a list of form field definitions (shared by manifests and dynamic prompts).
pub fn validate_form_fields(fields: &[FormFieldDef]) -> Result<()> {
    if fields.is_empty() || fields.len() > MAX_FORM_FIELDS {
        bail!("Form must declare between 1 and {MAX_FORM_FIELDS} fields");
    }
    let mut seen = HashSet::new();
    for field in fields {
        if !super::manifest::is_valid_identifier(&field.id) {
            bail!("Invalid form field id '{}'", field.id);
        }
        if !seen.insert(field.id.clone()) {
            bail!("Duplicate form field id '{}'", field.id);
        }
        if field.label.trim().is_empty() {
            bail!("Form field '{}' must have a non-empty label", field.id);
        }
        check_text_len("form field label", &field.label)?;
        if let Some(ph) = &field.placeholder {
            check_text_len("form placeholder", ph)?;
        }
        if field.kind == FormFieldKind::Select {
            if field.options.is_empty() {
                bail!(
                    "Select form field '{}' must declare at least one option",
                    field.id
                );
            }
            for opt in &field.options {
                check_text_len("form select option", opt)?;
            }
        }
    }
    Ok(())
}

/// Validates a complete [`FormSpec`].
pub fn validate_form_spec(spec: &FormSpec) -> Result<()> {
    if spec.title.trim().is_empty() {
        bail!("Form title must not be empty");
    }
    check_text_len("form title", &spec.title)?;
    if let Some(desc) = &spec.description {
        check_text_len("form description", desc)?;
    }
    validate_form_fields(&spec.fields)
}

/// Truncates a status bar item label to at most `max_chars` Unicode scalar values.
pub fn truncate_status_text(text: &str, max_chars: usize) -> String {
    let single_line = text.replace(['\r', '\n'], " ");
    let mut chars = single_line.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars >= 1 {
        let mut out: String = collected.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ui_tree_bounds() {
        let ok = UiNode::Column {
            gap: Some(8),
            children: vec![
                UiNode::Heading {
                    text: "Summary".to_string(),
                    level: Some(2),
                },
                UiNode::KeyValue {
                    key: "Words".to_string(),
                    value: "42".to_string(),
                },
                UiNode::Button {
                    id: "refresh".to_string(),
                    label: "Refresh".to_string(),
                    primary: true,
                    action_id: Some("refresh".to_string()),
                    payload: None,
                },
            ],
        };
        assert!(validate_ui_node(&ok).is_ok());

        // Depth overflow
        let mut deep = UiNode::Divider;
        for _ in 0..(MAX_UI_DEPTH + 1) {
            deep = UiNode::Column {
                children: vec![deep],
                gap: None,
            };
        }
        assert!(
            validate_ui_node(&deep)
                .unwrap_err()
                .to_string()
                .contains("depth")
        );

        // Node count overflow
        let wide = UiNode::Column {
            gap: None,
            children: (0..MAX_UI_NODES).map(|_| UiNode::Divider).collect(),
        };
        assert!(
            validate_ui_node(&wide)
                .unwrap_err()
                .to_string()
                .contains("node count")
        );

        // Text length overflow
        let long = UiNode::Text {
            text: "a".repeat(MAX_TEXT_LEN + 1),
            tone: TextTone::Muted,
        };
        assert!(
            validate_ui_node(&long)
                .unwrap_err()
                .to_string()
                .contains("length")
        );
    }

    #[test]
    fn validates_form_spec_constraints() {
        let valid = FormSpec {
            title: "Configure Export".to_string(),
            description: Some("Choose options".to_string()),
            submit_label: Some("Run".to_string()),
            fields: vec![
                FormFieldDef {
                    id: "target".to_string(),
                    label: "Target".to_string(),
                    kind: FormFieldKind::Select,
                    default: Some(serde_json::json!("a4")),
                    placeholder: None,
                    options: vec!["a4".to_string(), "letter".to_string()],
                    required: true,
                },
                FormFieldDef {
                    id: "toc".to_string(),
                    label: "Include TOC".to_string(),
                    kind: FormFieldKind::Toggle,
                    default: Some(serde_json::json!(true)),
                    placeholder: None,
                    options: Vec::new(),
                    required: false,
                },
            ],
        };
        assert!(validate_form_spec(&valid).is_ok());

        let mut bad_select = valid.clone();
        bad_select.fields[0].options.clear();
        assert!(
            validate_form_spec(&bad_select)
                .unwrap_err()
                .to_string()
                .contains("option")
        );

        let mut dup_id = valid.clone();
        dup_id.fields[1].id = "target".to_string();
        assert!(
            validate_form_spec(&dup_id)
                .unwrap_err()
                .to_string()
                .contains("Duplicate")
        );
    }

    #[test]
    fn truncates_status_text_cleanly() {
        assert_eq!(truncate_status_text("OK", 32), "OK");
        let long = "a".repeat(40);
        let trunc = truncate_status_text(&long, 32);
        assert_eq!(trunc.chars().count(), 32);
        assert!(trunc.ends_with('…'));
    }
}
