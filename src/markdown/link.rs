use std::path::{Component, Path, PathBuf};

/// Parsed destination of a Markdown hyperlink clicked inside the editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// In-document heading anchor (`#section`). Excludes the leading `#`.
    Fragment(String),
    /// Relative local file link (`./other.md`, `notes/a.md#sec`, `../b.md`).
    RelativeFile {
        path: String,
        fragment: Option<String>,
    },
    /// External web or mail URL allowed for system browser opening.
    ExternalUrl(String),
    /// Explicit URI scheme or non-relative path that must not be opened automatically.
    UnsafeOrUnsupportedScheme(String),
}

/// Classifies a raw Markdown hyperlink target into a concrete navigation action.
///
/// External browser safety remains enforced by [`crate::platform::is_safe_browser_url`];
/// this function only routes pure `#fragment` anchors and relative local file paths away
/// from the system shell.
pub fn classify_link_target(raw_url: &str) -> Option<LinkTarget> {
    let clean = raw_url.trim();
    if clean.is_empty() {
        return None;
    }

    if let Some(fragment) = clean.strip_prefix('#') {
        return Some(LinkTarget::Fragment(fragment.to_string()));
    }

    if clean.starts_with("www.") {
        return Some(LinkTarget::ExternalUrl(format!("https://{clean}")));
    }

    if crate::platform::is_safe_browser_url(clean) {
        return Some(LinkTarget::ExternalUrl(clean.to_string()));
    }

    if clean.bytes().any(|b| b.is_ascii_control())
        || clean.starts_with('/')
        || clean.starts_with('\\')
        || has_explicit_scheme_or_drive(clean)
    {
        return Some(LinkTarget::UnsafeOrUnsupportedScheme(clean.to_string()));
    }

    let (before_fragment, fragment) = match clean.split_once('#') {
        Some((p, f)) => (p, Some(f.to_string())),
        None => (clean, None),
    };
    let path_part = before_fragment
        .split_once('?')
        .map_or(before_fragment, |(p, _)| p);

    if path_part.is_empty() {
        return Some(LinkTarget::Fragment(fragment.unwrap_or_default()));
    }

    Some(LinkTarget::RelativeFile {
        path: path_part.to_string(),
        fragment,
    })
}

/// Resolves a relative link path against `current_doc`'s parent directory without
/// returning Windows verbatim `\\?\` paths from `canonicalize()`.
///
/// Returns `None` if `raw_path` is empty, absolute, rooted, or contains a drive/UNC prefix.
pub fn resolve_relative_link_path(raw_path: &str, current_doc: &Path) -> Option<PathBuf> {
    let clean = raw_path.trim();
    if clean.is_empty()
        || clean.bytes().any(|b| b.is_ascii_control())
        || clean.starts_with('/')
        || clean.starts_with('\\')
        || has_explicit_scheme_or_drive(clean)
    {
        return None;
    }

    let base_dir = current_doc.parent()?;
    let direct = join_and_normalize_relative(base_dir, clean)?;
    if direct.exists() {
        return Some(direct);
    }

    if clean.contains('%')
        && let Some(decoded) = crate::http::percent_decode_utf8(clean)
        && !decoded.is_empty()
        && !decoded.starts_with('/')
        && !decoded.starts_with('\\')
        && !has_explicit_scheme_or_drive(&decoded)
        && let Some(decoded_path) = join_and_normalize_relative(base_dir, &decoded)
        && decoded_path.exists()
    {
        return Some(decoded_path);
    }

    Some(direct)
}

fn has_explicit_scheme_or_drive(clean: &str) -> bool {
    let before_delim = clean.split(['/', '\\', '?', '#']).next().unwrap_or(clean);
    before_delim.contains(':')
}

fn join_and_normalize_relative(base_dir: &Path, raw: &str) -> Option<PathBuf> {
    let rel = Path::new(raw);
    if rel.is_absolute() || rel.has_root() {
        return None;
    }

    let mut normalized = base_dir.to_path_buf();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_fragments_relative_files_external_urls_and_unsafe_schemes() {
        assert_eq!(classify_link_target("   "), None);
        assert_eq!(
            classify_link_target("#摘要"),
            Some(LinkTarget::Fragment("摘要".to_string()))
        );
        assert_eq!(
            classify_link_target("  #  "),
            Some(LinkTarget::Fragment(String::new()))
        );
        assert_eq!(
            classify_link_target("./other.md#heading"),
            Some(LinkTarget::RelativeFile {
                path: "./other.md".to_string(),
                fragment: Some("heading".to_string()),
            })
        );
        assert_eq!(
            classify_link_target("../docs/guide.md?v=1#intro"),
            Some(LinkTarget::RelativeFile {
                path: "../docs/guide.md".to_string(),
                fragment: Some("intro".to_string()),
            })
        );
        assert_eq!(
            classify_link_target("sub/note.md"),
            Some(LinkTarget::RelativeFile {
                path: "sub/note.md".to_string(),
                fragment: None,
            })
        );
        assert_eq!(
            classify_link_target("https://example.com#frag"),
            Some(LinkTarget::ExternalUrl(
                "https://example.com#frag".to_string()
            ))
        );
        assert_eq!(
            classify_link_target("www.example.com"),
            Some(LinkTarget::ExternalUrl(
                "https://www.example.com".to_string()
            ))
        );
        assert_eq!(
            classify_link_target("mailto:a@b.com"),
            Some(LinkTarget::ExternalUrl("mailto:a@b.com".to_string()))
        );

        for unsafe_target in [
            "javascript:alert(1)",
            "file:///C:/secret.txt",
            "cmd:/c dir",
            "vbscript:msgbox",
            "//example.com/path",
            "\\\\server\\share\\a.md",
            "/etc/passwd",
            "C:\\Users\\a.md",
        ] {
            assert!(
                matches!(
                    classify_link_target(unsafe_target),
                    Some(LinkTarget::UnsafeOrUnsupportedScheme(_))
                ),
                "expected UnsafeOrUnsupportedScheme for {unsafe_target:?}"
            );
        }
    }

    #[test]
    fn resolves_relative_and_percent_encoded_paths() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("docs");
        let sub = docs.join("sub dir");
        std::fs::create_dir_all(&sub).unwrap();
        let current = docs.join("index.md");
        let sibling = docs.join("other.md");
        let nested = sub.join("my note.md");
        std::fs::write(&current, "# Index").unwrap();
        std::fs::write(&sibling, "# Other").unwrap();
        std::fs::write(&nested, "# Nested").unwrap();

        assert_eq!(
            resolve_relative_link_path("./other.md", &current),
            Some(sibling.clone())
        );
        assert_eq!(
            resolve_relative_link_path("sub%20dir/my%20note.md", &current),
            Some(nested)
        );
        assert_eq!(
            resolve_relative_link_path("../docs/./other.md", &current),
            Some(sibling)
        );
        assert_eq!(resolve_relative_link_path("/abs/path.md", &current), None);
        assert_eq!(
            resolve_relative_link_path("file:///tmp/a.md", &current),
            None
        );
        assert_eq!(
            resolve_relative_link_path("C:\\Windows\\a.md", &current),
            None
        );
    }
}
