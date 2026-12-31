//! Online plugin registry index parsing, validation, and fetching.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::manifest::{PluginRuntimeKind, is_valid_identifier};

pub const REGISTRY_SCHEMA_VERSION: u32 = 1;
pub const OFFICIAL_REGISTRY_URL: &str =
    "https://raw.githubusercontent.com/KiraKiraAyu/Inviscid/main/plugins-registry.json";
const MAX_REGISTRY_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(15);

/// Validated remote plugin registry index document (`plugins-registry.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRegistryIndex {
    pub schema_version: u32,
    #[serde(default)]
    pub plugins: Vec<RegistryPluginEntry>,
}

/// One downloadable plugin entry inside a [`PluginRegistryIndex`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryPluginEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: Option<String>,
    pub download_url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
    pub runtime: PluginRuntimeKind,
    #[serde(default)]
    pub permissions: Vec<String>,
}

fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_download_url(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Registry download_url must not be empty");
    }
    let parsed = gpui::http_client::Url::parse(trimmed)
        .with_context(|| format!("Invalid registry download_url '{trimmed}'"))?;
    match parsed.scheme() {
        "https" => Ok(()),
        #[cfg(test)]
        "http" if matches!(parsed.host_str(), Some("127.0.0.1" | "localhost")) => Ok(()),
        other => bail!("Registry download_url must use https (got scheme '{other}')"),
    }
}

/// Parses and validates a plugin registry JSON document.
pub fn parse_and_validate_registry(raw_json: &str) -> Result<PluginRegistryIndex> {
    let mut index: PluginRegistryIndex =
        serde_json::from_str(raw_json).context("Failed to parse plugin registry JSON")?;
    if index.schema_version != REGISTRY_SCHEMA_VERSION {
        bail!(
            "Unsupported plugin registry schema_version {} (expected {})",
            index.schema_version,
            REGISTRY_SCHEMA_VERSION
        );
    }

    let mut seen_ids = HashSet::new();
    for entry in &mut index.plugins {
        if !is_valid_identifier(&entry.id) {
            bail!("Registry entry has invalid plugin id '{}'", entry.id);
        }
        if !seen_ids.insert(entry.id.clone()) {
            bail!("Registry contains duplicate plugin id '{}'", entry.id);
        }
        if entry.name.trim().is_empty() {
            bail!("Registry entry '{}' must have a non-empty name", entry.id);
        }
        if entry.version.trim().is_empty() {
            bail!(
                "Registry entry '{}' must have a non-empty version",
                entry.id
            );
        }
        validate_download_url(&entry.download_url)?;
        let normalized_sha = entry.sha256.trim().to_ascii_lowercase();
        if !is_valid_sha256_hex(&normalized_sha) {
            bail!(
                "Registry entry '{}' has invalid sha256 digest (expected 64 hex chars)",
                entry.id
            );
        }
        entry.sha256 = normalized_sha;
    }

    Ok(index)
}

/// Fetches and validates a plugin registry JSON document from `url`.
pub fn fetch_registry_sync(url: &str) -> Result<PluginRegistryIndex> {
    let normalized = url.trim().trim_end_matches('/');
    if normalized.is_empty() {
        bail!("Plugin registry URL must not be empty");
    }
    let bytes = crate::http::fetch_bytes_sync(normalized, REGISTRY_TIMEOUT, MAX_REGISTRY_BYTES)
        .with_context(|| format!("Fetching plugin registry from '{normalized}'"))?;
    let text = String::from_utf8(bytes)
        .with_context(|| format!("Plugin registry from '{normalized}' is not valid UTF-8"))?;
    parse_and_validate_registry(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example_registry_json() {
        let raw = include_str!("../../examples/plugins/registry.example.json");
        let index = parse_and_validate_registry(raw).unwrap();
        assert_eq!(index.schema_version, REGISTRY_SCHEMA_VERSION);
        assert_eq!(index.plugins.len(), 1);
        assert_eq!(index.plugins[0].id, "pandoc");
        assert_eq!(index.plugins[0].runtime, PluginRuntimeKind::WasiCommand);
    }

    #[test]
    fn rejects_bad_schema_duplicate_id_and_insecure_url() {
        assert!(parse_and_validate_registry(r#"{"schema_version":2,"plugins":[]}"#).is_err());

        let dup = r#"{
            "schema_version": 1,
            "plugins": [
                {"id":"a","name":"A","version":"1.0","download_url":"https://example.com/a.zip","sha256":"0000000000000000000000000000000000000000000000000000000000000000","runtime":"protocol_v1"},
                {"id":"a","name":"A2","version":"1.0","download_url":"https://example.com/a2.zip","sha256":"0000000000000000000000000000000000000000000000000000000000000000","runtime":"protocol_v1"}
            ]
        }"#;
        assert!(
            parse_and_validate_registry(dup)
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );

        let insecure = r#"{
            "schema_version": 1,
            "plugins": [
                {"id":"a","name":"A","version":"1.0","download_url":"http://example.com/a.zip","sha256":"0000000000000000000000000000000000000000000000000000000000000000","runtime":"protocol_v1"}
            ]
        }"#;
        assert!(
            parse_and_validate_registry(insecure)
                .unwrap_err()
                .to_string()
                .contains("https")
        );

        let bad_sha = r#"{
            "schema_version": 1,
            "plugins": [
                {"id":"a","name":"A","version":"1.0","download_url":"https://example.com/a.zip","sha256":"xyz","runtime":"protocol_v1"}
            ]
        }"#;
        assert!(
            parse_and_validate_registry(bad_sha)
                .unwrap_err()
                .to_string()
                .contains("sha256")
        );
    }
}
