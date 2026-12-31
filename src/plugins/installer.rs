//! Hardened local `.zip` and registry-backed plugin installation and uninstallation.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};

use crate::http::{DownloadOptions, DownloadProgress, download_to_file_streaming};
use crate::updater::archive::extract_zip_directory_safely;

use super::manifest::{
    LoadedPluginSpec, PLUGIN_MANIFEST_FILE, PluginManifest, is_valid_identifier,
};
use super::registry::RegistryPluginEntry;

const MAX_PLUGIN_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB

fn locate_manifest_root(staging_dir: &Path) -> Result<PathBuf> {
    if staging_dir.join(PLUGIN_MANIFEST_FILE).is_file() {
        return Ok(staging_dir.to_path_buf());
    }
    let mut subdirs = Vec::new();
    for entry in fs::read_dir(staging_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            subdirs.push(path);
        }
    }
    if subdirs.len() == 1 && subdirs[0].join(PLUGIN_MANIFEST_FILE).is_file() {
        return Ok(subdirs.remove(0));
    }
    bail!(
        "Plugin archive must contain '{}' at the archive root or inside a single top-level folder",
        PLUGIN_MANIFEST_FILE
    )
}

fn commit_plugin_dir(manifest_root: &Path, plugins_root: &Path, id: &str) -> Result<PathBuf> {
    let target = plugins_root.join(id);
    if !target.exists() {
        fs::rename(manifest_root, &target)
            .with_context(|| format!("Failed to move staged plugin into '{}'", target.display()))?;
        return Ok(target);
    }

    let backup_parent = tempfile::Builder::new()
        .prefix(".inviscid-plugin-backup-")
        .tempdir_in(plugins_root)
        .context("Failed to create plugin upgrade backup dir")?;
    let backup_path = backup_parent.path().join(id);

    fs::rename(&target, &backup_path).with_context(|| {
        format!(
            "Failed to move existing plugin '{}' aside for upgrade",
            target.display()
        )
    })?;

    if let Err(err) = fs::rename(manifest_root, &target) {
        let _ = fs::rename(&backup_path, &target);
        return Err(err).with_context(|| {
            format!(
                "Failed to install upgraded plugin into '{}'; restored previous version",
                target.display()
            )
        });
    }

    Ok(target)
}

/// Validates and installs a `.zip` plugin package into `plugins_root/<id>/` atomically.
pub fn install_plugin_from_zip(zip_path: &Path, plugins_root: &Path) -> Result<LoadedPluginSpec> {
    fs::create_dir_all(plugins_root).with_context(|| {
        format!(
            "Failed to create plugins directory '{}'",
            plugins_root.display()
        )
    })?;

    let staging = tempfile::Builder::new()
        .prefix(".inviscid-plugin-stage-")
        .tempdir_in(plugins_root)
        .context("Failed to create staging directory for plugin install")?;

    extract_zip_directory_safely(zip_path, staging.path(), MAX_PLUGIN_ARCHIVE_BYTES)
        .with_context(|| format!("Failed to extract plugin archive '{}'", zip_path.display()))?;

    let manifest_root = locate_manifest_root(staging.path())?;
    let validated = PluginManifest::load_from_dir(&manifest_root)
        .context("Plugin archive failed manifest validation")?;

    let target = commit_plugin_dir(&manifest_root, plugins_root, &validated.manifest.id)?;
    PluginManifest::load_from_dir(&target).with_context(|| {
        format!(
            "Failed to reload installed plugin from '{}'",
            target.display()
        )
    })
}

/// Downloads a registry plugin archive with streaming SHA-256 verification and installs it.
pub fn install_plugin_from_registry<F>(
    entry: &RegistryPluginEntry,
    plugins_root: &Path,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<LoadedPluginSpec>
where
    F: FnMut(DownloadProgress),
{
    let download_dir = tempfile::Builder::new()
        .prefix("inviscid-plugin-dl-")
        .tempdir()
        .context("Failed to create temp directory for plugin download")?;
    let archive_path = download_dir.path().join(format!("{}.zip", entry.id));

    let dl = download_to_file_streaming(
        &entry.download_url,
        &archive_path,
        &DownloadOptions {
            max_bytes: MAX_PLUGIN_ARCHIVE_BYTES,
            expected_bytes: entry.size,
            cancel_token: cancel,
            ..Default::default()
        },
        on_progress,
    )
    .with_context(|| format!("Failed to download plugin '{}'", entry.id))?;

    if !dl.sha256_hex.eq_ignore_ascii_case(&entry.sha256) {
        bail!(
            "SHA-256 mismatch for plugin '{}' (expected {}, got {})",
            entry.id,
            entry.sha256,
            dl.sha256_hex
        );
    }

    // Validate archive manifest ID matches the registry entry BEFORE committing to plugins_root.
    fs::create_dir_all(plugins_root).with_context(|| {
        format!(
            "Failed to create plugins directory '{}'",
            plugins_root.display()
        )
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".inviscid-plugin-stage-")
        .tempdir_in(plugins_root)
        .context("Failed to create staging directory for plugin install")?;
    extract_zip_directory_safely(&archive_path, staging.path(), MAX_PLUGIN_ARCHIVE_BYTES)
        .with_context(|| format!("Failed to extract plugin archive for '{}'", entry.id))?;
    let manifest_root = locate_manifest_root(staging.path())?;
    let validated = PluginManifest::load_from_dir(&manifest_root)
        .context("Downloaded plugin archive failed manifest validation")?;
    if validated.manifest.id != entry.id {
        bail!(
            "Plugin archive id '{}' does not match registry entry id '{}'",
            validated.manifest.id,
            entry.id
        );
    }

    let target = commit_plugin_dir(&manifest_root, plugins_root, &validated.manifest.id)?;
    PluginManifest::load_from_dir(&target)
}

/// Safely removes `plugins_root/<plugin_id>` after verifying path containment.
pub fn uninstall_plugin(plugin_id: &str, plugins_root: &Path) -> Result<()> {
    if !is_valid_identifier(plugin_id) {
        bail!("Invalid plugin id '{plugin_id}'");
    }
    let canonical_root = fs::canonicalize(plugins_root).with_context(|| {
        format!(
            "Failed to resolve plugins directory '{}'",
            plugins_root.display()
        )
    })?;
    let target = plugins_root.join(plugin_id);
    if !target.exists() {
        bail!(
            "Plugin '{plugin_id}' is not installed in '{}'",
            plugins_root.display()
        );
    }
    let canonical_target = fs::canonicalize(&target)
        .with_context(|| format!("Failed to resolve plugin directory '{}'", target.display()))?;
    if canonical_target.parent() != Some(canonical_root.as_path()) {
        bail!(
            "Refusing to remove '{}': not a direct child of '{}'",
            canonical_target.display(),
            canonical_root.display()
        );
    }
    fs::remove_dir_all(&canonical_target).with_context(|| {
        format!(
            "Failed to remove plugin directory '{}'",
            canonical_target.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::digest::{SHA256, digest};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn build_zip(path: &Path, entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        let bytes = cursor.into_inner();
        fs::write(path, &bytes).unwrap();
        bytes
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        digest(&SHA256, bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn sample_manifest(id: &str, version: &str) -> String {
        format!(
            r#"
api_version = 1
id = "{id}"
name = "Sample {id}"
version = "{version}"
runtime = "protocol_v1"
entrypoint = "plugin.wasm"
"#
        )
    }

    #[test]
    fn installs_flat_and_nested_zip_and_uninstalls_safely() {
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");

        // Flat layout
        let flat_zip = temp.path().join("flat.zip");
        build_zip(
            &flat_zip,
            &[
                ("plugin.toml", sample_manifest("flat", "1.0.0").as_bytes()),
                ("plugin.wasm", b"\0asm\x01\x00\x00\x00"),
            ],
        );
        let spec = install_plugin_from_zip(&flat_zip, &plugins_root).unwrap();
        assert_eq!(spec.manifest.id, "flat");
        assert!(plugins_root.join("flat/plugin.toml").is_file());

        // Nested layout
        let nested_zip = temp.path().join("nested.zip");
        build_zip(
            &nested_zip,
            &[
                (
                    "nested-pkg/plugin.toml",
                    sample_manifest("nested", "1.0.0").as_bytes(),
                ),
                ("nested-pkg/plugin.wasm", b"\0asm\x01\x00\x00\x00"),
            ],
        );
        let spec2 = install_plugin_from_zip(&nested_zip, &plugins_root).unwrap();
        assert_eq!(spec2.manifest.id, "nested");
        assert!(plugins_root.join("nested/plugin.wasm").is_file());

        // Upgrade flat 1.0.0 -> 2.0.0
        let upgrade_zip = temp.path().join("upgrade.zip");
        build_zip(
            &upgrade_zip,
            &[
                ("plugin.toml", sample_manifest("flat", "2.0.0").as_bytes()),
                ("plugin.wasm", b"\0asm\x01\x00\x00\x00"),
            ],
        );
        let upgraded = install_plugin_from_zip(&upgrade_zip, &plugins_root).unwrap();
        assert_eq!(upgraded.manifest.version, "2.0.0");

        // Invalid upgrade preserves existing 2.0.0
        let bad_upgrade_zip = temp.path().join("bad_upgrade.zip");
        build_zip(
            &bad_upgrade_zip,
            &[
                ("plugin.toml", b"api_version = 99\nid = \"flat\""),
                ("plugin.wasm", b"\0asm\x01\x00\x00\x00"),
            ],
        );
        assert!(install_plugin_from_zip(&bad_upgrade_zip, &plugins_root).is_err());
        let still_ok = PluginManifest::load_from_dir(&plugins_root.join("flat")).unwrap();
        assert_eq!(still_ok.manifest.version, "2.0.0");

        // Uninstall removes cleanly
        uninstall_plugin("flat", &plugins_root).unwrap();
        assert!(!plugins_root.join("flat").exists());
        assert!(uninstall_plugin("../escape", &plugins_root).is_err());
    }

    #[test]
    fn rejects_zip_slip_archive() {
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");
        let slip_zip = temp.path().join("slip.zip");
        build_zip(
            &slip_zip,
            &[
                ("../evil.txt", b"boom"),
                ("plugin.toml", sample_manifest("slip", "1.0.0").as_bytes()),
                ("plugin.wasm", b"\0asm\x01\x00\x00\x00"),
            ],
        );
        assert!(install_plugin_from_zip(&slip_zip, &plugins_root).is_err());
        assert!(!temp.path().join("evil.txt").exists());
    }

    #[test]
    fn installs_from_registry_with_sha256_check_and_rejects_mismatch() {
        let temp = tempfile::tempdir().unwrap();
        let plugins_root = temp.path().join("plugins");
        let zip_path = temp.path().join("reg.zip");
        let zip_bytes = build_zip(
            &zip_path,
            &[
                ("plugin.toml", sample_manifest("regpkg", "1.2.3").as_bytes()),
                ("plugin.wasm", b"\0asm\x01\x00\x00\x00"),
            ],
        );
        let good_sha = sha256_hex(&zip_bytes);

        let serve_once = |body: Vec<u8>| -> (String, std::thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/reg.zip", listener.local_addr().unwrap());
            let handle = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
                let _ = stream.flush();
            });
            (url, handle)
        };

        // 1. Mismatched SHA-256 fails without installing
        let (bad_url, bad_srv) = serve_once(zip_bytes.clone());
        let bad_entry = RegistryPluginEntry {
            id: "regpkg".to_string(),
            name: "Reg".to_string(),
            version: "1.2.3".to_string(),
            description: String::new(),
            author: String::new(),
            homepage: None,
            download_url: bad_url,
            sha256: "f".repeat(64),
            size: Some(zip_bytes.len() as u64),
            runtime: super::super::manifest::PluginRuntimeKind::ProtocolV1,
            permissions: Vec::new(),
        };
        let err = install_plugin_from_registry(
            &bad_entry,
            &plugins_root,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap_err();
        bad_srv.join().unwrap();
        assert!(format!("{err:#}").contains("SHA-256"));
        assert!(!plugins_root.join("regpkg").exists());

        // 2. Matching SHA-256 installs cleanly
        let (ok_url, ok_srv) = serve_once(zip_bytes.clone());
        let ok_entry = RegistryPluginEntry {
            download_url: ok_url,
            sha256: good_sha,
            ..bad_entry
        };
        let installed = install_plugin_from_registry(
            &ok_entry,
            &plugins_root,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .unwrap();
        ok_srv.join().unwrap();
        assert_eq!(installed.manifest.id, "regpkg");
        assert_eq!(installed.manifest.version, "1.2.3");
    }
}
