use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::http::{
    HttpStatusError, HttpWorkerPool, fetch_bytes_sync, fetch_bytes_sync_with_on_start,
};
use crate::sync::{Condvar, Mutex};

use super::builtins::{GrammarSpec, resolve_grammar_spec};
use super::queries::sanitize_remote_highlights_scm;
use super::registry::{
    LoadedGrammar, clear_global_loading, get_global_config_snapshot, is_global_loaded,
    mark_global_failed_if_loading, mark_global_loaded, mark_global_remote_failure,
    notify_syntax_mutation,
};

const MAX_WASM_SIZE: u64 = 16 * 1024 * 1024; // 16 MiB safety cap
const MAX_SCM_SIZE: u64 = 512 * 1024; // 512 KiB safety cap
const MISSING_GRAMMAR_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const TYPING_PREFIX_MIN_GAP: Duration = Duration::from_millis(10);

/// Configured CDN source for remote Tree-sitter grammar packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrammarSource {
    #[default]
    JsDelivr,
    Unpkg,
    Offline,
    Custom,
}

impl GrammarSource {
    pub const JSDELIVR_URL: &'static str = "https://cdn.jsdelivr.net/npm";
    pub const UNPKG_URL: &'static str = "https://unpkg.com";
    pub const OFFLINE_URL: &'static str = "";
    pub const DEFAULT_URL: &'static str = Self::JSDELIVR_URL;

    /// Resolves the effective grammar base URL for this source and custom URL.
    #[inline]
    pub fn resolve_url<'a>(self, custom_url: &'a str) -> &'a str {
        match self {
            Self::JsDelivr => Self::JSDELIVR_URL,
            Self::Unpkg => Self::UNPKG_URL,
            Self::Offline => Self::OFFLINE_URL,
            Self::Custom => custom_url,
        }
    }

    /// Infers the matching source from a legacy `grammar_base_url` string.
    pub fn from_legacy_url(url: &str) -> Self {
        let normalized = normalize_grammar_base_url(url);
        if normalized == Self::JSDELIVR_URL {
            Self::JsDelivr
        } else if normalized == Self::UNPKG_URL {
            Self::Unpkg
        } else if normalized.is_empty() {
            Self::Offline
        } else {
            Self::Custom
        }
    }
}

/// Trims surrounding whitespace and trailing slashes from a grammar CDN base URL.
pub fn normalize_grammar_base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// Returns the expiry time for a valid 404 entry for the normalized CDN base URL.
pub(super) fn cached_missing_grammar_expiry(
    cache_dir: &Path,
    canonical_id: &str,
    base_url: &str,
    now: SystemTime,
) -> Option<SystemTime> {
    let entry = fs::read_to_string(cache_dir.join(canonical_id).join(".missing")).ok()?;
    let (timestamp, cached_url) = entry.split_once('\n')?;
    if cached_url != base_url {
        return None;
    }
    let timestamp = UNIX_EPOCH.checked_add(Duration::from_secs(timestamp.parse().ok()?))?;
    let expiry = timestamp.checked_add(MISSING_GRAMMAR_TTL)?;
    (timestamp <= now && now < expiry).then_some(expiry)
}

fn cache_missing_grammar(
    cache_dir: &Path,
    canonical_id: &str,
    base_url: &str,
    now: SystemTime,
) -> Option<SystemTime> {
    let timestamp = now.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let path = cache_dir.join(canonical_id).join(".missing");
    crate::fs::atomic_write(&path, format!("{timestamp}\n{base_url}")).ok()?;
    (UNIX_EPOCH + Duration::from_secs(timestamp)).checked_add(MISSING_GRAMMAR_TTL)
}

fn locate_in_dir(canonical_id: &str, dir: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let id_dir = dir.join(canonical_id);
    let wasm_filename = format!("tree-sitter-{canonical_id}.wasm");
    let wasm_path = [
        id_dir.join("grammar.wasm"),
        id_dir.join(&wasm_filename),
        dir.join(&wasm_filename),
    ]
    .into_iter()
    .find(|p| p.is_file())?;

    let scm_path = [
        id_dir.join("highlights.scm"),
        dir.join(format!("{canonical_id}.scm")),
    ]
    .into_iter()
    .find(|p| p.is_file());

    Some((wasm_path, scm_path))
}

/// Lightweight metadata probe checking whether a `.wasm` grammar exists in `dirs` without
/// reading file contents into memory.
pub(crate) fn has_grammar_in_dirs_by_id(canonical_id: &str, dirs: &[&Path]) -> bool {
    dirs.iter()
        .any(|dir| locate_in_dir(canonical_id, dir).is_some())
}

/// Searches `dirs` in priority order for `<canonical_id>/grammar.wasm`,
/// `<canonical_id>/tree-sitter-<canonical_id>.wasm`, or `tree-sitter-<canonical_id>.wasm`,
/// along with an optional `<canonical_id>/highlights.scm` or `<canonical_id>.scm`.
pub fn find_grammar_in_dirs_by_id(
    canonical_id: &str,
    dirs: &[&Path],
) -> Option<(Vec<u8>, Option<String>)> {
    for dir in dirs {
        if let Some((wasm_path, scm_path)) = locate_in_dir(canonical_id, dir)
            && let Ok(wasm_bytes) = fs::read(&wasm_path)
        {
            let custom_scm = scm_path.and_then(|p| fs::read_to_string(p).ok());
            return Some((wasm_bytes, custom_scm));
        }
    }
    None
}

static SYNTAX_WORKER_POOL: OnceLock<HttpWorkerPool> = OnceLock::new();

fn syntax_worker_pool() -> &'static HttpWorkerPool {
    SYNTAX_WORKER_POOL.get_or_init(|| HttpWorkerPool::with_name_prefix(4, "inviscid-syntax"))
}

pub(crate) fn spawn_local_grammar_loader(canonical_id: String) {
    let (_, cache_dir) = get_global_config_snapshot();
    syntax_worker_pool().spawn(move || {
        let Some(cache_root) = cache_dir else {
            mark_global_failed_if_loading(&canonical_id);
            return;
        };
        let Some((wasm_bytes, custom_scm)) =
            find_grammar_in_dirs_by_id(&canonical_id, &[cache_root.as_path()])
        else {
            mark_global_failed_if_loading(&canonical_id);
            return;
        };

        match LoadedGrammar::from_wasm_bytes_with_id(
            &canonical_id,
            &wasm_bytes,
            custom_scm.as_deref(),
        ) {
            Ok(grammar) => {
                mark_global_loaded(grammar);
                notify_syntax_mutation();
            }
            Err(err) => {
                crate::notifications::warn(
                    "syntax",
                    format!("Failed to load local grammar '{}': {:#}", canonical_id, err),
                );
                mark_global_failed_if_loading(&canonical_id);
            }
        }
    });
}

pub(crate) struct ScheduledRemoteFetch {
    pub(crate) scheduled_at: Instant,
    pub(crate) due_at: Instant,
    pub(crate) cancel_token: Arc<AtomicBool>,
}

pub(crate) struct DebouncedLoaderInner {
    pub(crate) scheduled: HashMap<String, ScheduledRemoteFetch>,
    pub(crate) shutdown: bool,
}

pub struct DebouncedGrammarLoader {
    pub(crate) inner: Arc<(Mutex<DebouncedLoaderInner>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Default for DebouncedGrammarLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DebouncedGrammarLoader {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.inner;
            let mut guard = lock.lock();
            guard.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl DebouncedGrammarLoader {
    pub fn new() -> Self {
        let inner = Arc::new((
            Mutex::new(DebouncedLoaderInner {
                scheduled: HashMap::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let coordinator = inner.clone();
        let handle = std::thread::Builder::new()
            .name("inviscid-syntax-debouncer".to_string())
            .spawn(move || {
                Self::coordinator_loop(coordinator);
            })
            .expect("Failed to spawn syntax debouncer thread");

        Self {
            inner,
            thread: Some(handle),
        }
    }

    pub fn schedule_remote_fetch(&self, canonical_id: &str) {
        let cancelled = {
            let (lock, cvar) = &*self.inner;
            let mut inner = lock.lock();
            let now = Instant::now();
            let due_at = now + Duration::from_millis(300);

            // Cancel superseded typing prefixes (e.g. `has` -> `hask` -> `haskell`) only when a
            // real keystroke gap elapsed, so same-frame polyglot scans never cancel `c`/`cpp` or
            // unrelated languages.
            let mut cancelled = Vec::new();
            for (id, item) in inner.scheduled.iter() {
                if id == canonical_id {
                    continue;
                }
                let is_prefix_extension = canonical_id.starts_with(id);
                let is_typing_gap = now.duration_since(item.scheduled_at) >= TYPING_PREFIX_MIN_GAP;
                if is_prefix_extension && is_typing_gap {
                    item.cancel_token.store(true, Ordering::Relaxed);
                    cancelled.push(id.clone());
                }
            }
            for id in &cancelled {
                inner.scheduled.remove(id);
            }

            if let Some(existing) = inner.scheduled.get_mut(canonical_id) {
                existing.scheduled_at = now;
                existing.due_at = due_at;
            } else {
                inner.scheduled.insert(
                    canonical_id.to_string(),
                    ScheduledRemoteFetch {
                        scheduled_at: now,
                        due_at,
                        cancel_token: Arc::new(AtomicBool::new(false)),
                    },
                );
            }

            cvar.notify_one();
            cancelled
        };

        for id in cancelled {
            clear_global_loading(&id);
        }
    }

    fn coordinator_loop(inner: Arc<(Mutex<DebouncedLoaderInner>, Condvar)>) {
        let (lock, cvar) = &*inner;
        let mut guard = lock.lock();
        loop {
            if guard.shutdown {
                break;
            }

            let now = Instant::now();
            let mut ready = Vec::new();
            let mut next_wake: Option<Duration> = None;

            for (id, item) in guard.scheduled.iter() {
                if item.cancel_token.load(Ordering::Relaxed) {
                    continue;
                }
                if now >= item.due_at {
                    ready.push((id.clone(), item.cancel_token.clone()));
                } else {
                    let remaining = item.due_at - now;
                    next_wake = Some(next_wake.map_or(remaining, |w| w.min(remaining)));
                }
            }

            guard
                .scheduled
                .retain(|_, item| !item.cancel_token.load(Ordering::Relaxed) && item.due_at > now);

            if !ready.is_empty() {
                drop(guard);
                for (id, cancel_token) in ready {
                    dispatch_remote_loader(id, cancel_token);
                }
                guard = lock.lock();
                continue;
            }

            match next_wake {
                Some(dur) => {
                    let _ = cvar.wait_for(&mut guard, dur);
                }
                None => {
                    cvar.wait(&mut guard);
                }
            }
        }
    }
}

fn dispatch_remote_loader(canonical_id: String, cancel_token: Arc<AtomicBool>) {
    if is_global_loaded(&canonical_id) {
        return;
    }
    let (base_url, cache_dir) = get_global_config_snapshot();

    if base_url.is_empty() {
        mark_global_remote_failure(&canonical_id, &base_url, None);
        return;
    }

    let ct = cancel_token.clone();
    syntax_worker_pool().spawn_front_cancelable(cancel_token, move || {
        if ct.load(Ordering::Relaxed) || is_global_loaded(&canonical_id) {
            return;
        }

        match fetch_remote_grammar_by_id_cancelable(&base_url, &canonical_id, Some(&ct), || {
            if !ct.load(Ordering::Relaxed) {
                notify_remote_download_started(crate::notifications::global_store(), &canonical_id);
            }
        }) {
            Ok((wasm_bytes, remote_scm, grammar)) => {
                if ct.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(ref cache_root) = cache_dir {
                    let lang_cache_dir = cache_root.join(&canonical_id);
                    let wasm_path =
                        lang_cache_dir.join(format!("tree-sitter-{}.wasm", canonical_id));
                    if let Err(e) = crate::fs::atomic_write(&wasm_path, &wasm_bytes) {
                        crate::notifications::warn(
                            "syntax",
                            format!(
                                "Failed to cache grammar '{}' to {:?}: {}",
                                canonical_id, wasm_path, e
                            ),
                        );
                    }
                    if let Some(ref scm_text) = remote_scm {
                        let scm_path = lang_cache_dir.join("highlights.scm");
                        if let Err(e) = crate::fs::atomic_write(&scm_path, scm_text.as_bytes()) {
                            crate::notifications::warn(
                                "syntax",
                                format!(
                                    "Failed to cache highlights.scm for '{}' to {:?}: {}",
                                    canonical_id, scm_path, e
                                ),
                            );
                        }
                    }
                }
                mark_global_loaded(grammar);
                notify_syntax_mutation();
            }
            Err(err) => {
                if ct.load(Ordering::Relaxed) {
                    return;
                }
                let missing_until = if is_http_not_found(&err) {
                    cache_dir.as_deref().and_then(|cache_root| {
                        cache_missing_grammar(
                            cache_root,
                            &canonical_id,
                            &base_url,
                            SystemTime::now(),
                        )
                    })
                } else {
                    notify_remote_download_error(
                        crate::notifications::global_store(),
                        &canonical_id,
                        &format!("{err:#}"),
                    );
                    None
                };
                mark_global_remote_failure(&canonical_id, &base_url, missing_until);
            }
        }
    });
}

pub(crate) fn notify_remote_download_started(
    store: &crate::notifications::NotificationStore,
    canonical_id: &str,
) {
    let msg = crate::i18n::tf(
        crate::i18n::TextKey::ToastGrammarDownloading,
        &[("lang", canonical_id)],
    );
    push_syntax_notification(store, crate::notifications::MessageLevel::Info, msg);
}

pub(crate) fn notify_remote_download_error(
    store: &crate::notifications::NotificationStore,
    canonical_id: &str,
    err_msg: &str,
) {
    if err_msg.contains("failed to parse dylink") {
        let msg = crate::i18n::tf(
            crate::i18n::TextKey::ToastGrammarIncompatible,
            &[("lang", canonical_id)],
        );
        push_syntax_notification(store, crate::notifications::MessageLevel::Warn, msg);
    } else if !err_msg.contains("HTTP 404") && !err_msg.contains("cancelled") {
        let msg = crate::i18n::tf(
            crate::i18n::TextKey::ToastGrammarDownloadFailed,
            &[("lang", canonical_id), ("error", err_msg)],
        );
        push_syntax_notification(store, crate::notifications::MessageLevel::Warn, msg);
    }
}

fn push_syntax_notification(
    store: &crate::notifications::NotificationStore,
    level: crate::notifications::MessageLevel,
    message: String,
) {
    #[cfg(all(debug_assertions, not(test)))]
    if std::ptr::eq(store, crate::notifications::global_store()) {
        eprintln!("[{}] [syntax] {}", level.badge_label(), message);
    }
    store.push(level, "syntax", message);
}

fn fetch_remote_grammar_by_id_cancelable(
    base_url: &str,
    canonical_id: &str,
    cancel_token: Option<&AtomicBool>,
    on_download_start: impl FnOnce(),
) -> Result<(Vec<u8>, Option<String>, LoadedGrammar)> {
    let normalized = normalize_grammar_base_url(base_url);
    if normalized.is_empty() {
        bail!("Grammar not found locally and remote downloading is disabled");
    }

    if let Some(token) = cancel_token
        && token.load(Ordering::Relaxed)
    {
        bail!("Grammar download cancelled for '{}'", canonical_id);
    }

    let mut on_download_start = Some(on_download_start);
    let mut fetch_wasm = |url: &str| {
        fetch_bytes_sync_with_on_start(url, Duration::from_secs(8), MAX_WASM_SIZE, |status| {
            if status == 200
                && let Some(on_start) = on_download_start.take()
            {
                on_start();
            }
        })
    };

    if let Some(spec) = resolve_grammar_spec(canonical_id) {
        let download_url = build_grammar_download_url(&normalized, spec).ok_or_else(|| {
            anyhow!("Grammar not found locally and remote downloading is disabled")
        })?;
        let wasm_bytes = fetch_wasm(&download_url)
            .with_context(|| format!("Fetching built-in grammar from '{}'", download_url))?;
        let grammar = LoadedGrammar::from_wasm_bytes(spec, &wasm_bytes, None)
            .with_context(|| format!("Compiling grammar downloaded from '{}'", download_url))?;
        return Ok((wasm_bytes, None, grammar));
    }

    let pkg_name = format!("tree-sitter-{}", canonical_id.replace('_', "-"));
    let wasm_filename = format!("tree-sitter-{}.wasm", canonical_id);
    let candidate_roots = [
        format!("{}/{}@latest", normalized, pkg_name),
        format!("{}/@tree-sitter-grammars/{}@latest", normalized, pkg_name),
    ];

    let mut last_missing = None;
    let mut last_error = None;
    for pkg_root in candidate_roots {
        if let Some(token) = cancel_token
            && token.load(Ordering::Relaxed)
        {
            bail!("Grammar download cancelled for '{}'", canonical_id);
        }

        let wasm_url = format!("{}/{}", pkg_root, wasm_filename);
        let wasm_bytes = match fetch_wasm(&wasm_url) {
            Ok(bytes) => bytes,
            Err(e) => {
                let err = e.context(format!("Fetching wasm binary from '{}'", wasm_url));
                if is_http_not_found(&err) {
                    last_missing = Some(err);
                } else {
                    last_error = Some(err);
                }
                continue;
            }
        };

        if let Some(token) = cancel_token
            && token.load(Ordering::Relaxed)
        {
            bail!("Grammar download cancelled for '{}'", canonical_id);
        }

        let scm_url = format!("{}/queries/highlights.scm", pkg_root);
        let remote_scm = fetch_bytes_sync(&scm_url, Duration::from_secs(5), MAX_SCM_SIZE)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|raw| sanitize_remote_highlights_scm(&raw));

        match LoadedGrammar::from_wasm_bytes_with_fallback(
            canonical_id,
            &wasm_bytes,
            remote_scm.as_deref(),
        ) {
            Ok((grammar, used_remote_scm)) => {
                let kept_scm = used_remote_scm.then_some(remote_scm).flatten();
                return Ok((wasm_bytes, kept_scm, grammar));
            }
            Err(e) => {
                last_error = Some(e.context(format!("Loading remote grammar from '{}'", wasm_url)));
            }
        }
    }

    // A missing candidate cannot establish that the grammar is absent if another probe failed.
    Err(last_error
        .or(last_missing)
        .unwrap_or_else(|| anyhow!("No remote grammar package found for '{}'", canonical_id)))
}

fn is_http_not_found(err: &anyhow::Error) -> bool {
    err.downcast_ref::<HttpStatusError>()
        .is_some_and(|err| err.status == 404)
}

/// Builds the download URL for `spec` from `base_url`, or returns `None` if `base_url` is empty
/// (offline mode).
pub fn build_grammar_download_url(base_url: &str, spec: GrammarSpec) -> Option<String> {
    let normalized = normalize_grammar_base_url(base_url);
    if normalized.is_empty() {
        return None;
    }
    Some(format!("{}/{}", normalized, spec.cdn_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_grammar_cache_persists_and_expires_per_base_url() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path();
        let base_url = normalize_grammar_base_url(" https://example.com/npm/// ");
        let other_url = "https://other.example/npm";
        let now = UNIX_EPOCH + Duration::from_secs(1234);
        let expiry = now + MISSING_GRAMMAR_TTL;
        let cached_expiry =
            |url, time| cached_missing_grammar_expiry(cache_dir, "batch", url, time);

        assert_eq!(cached_expiry(&base_url, now), None);
        assert_eq!(
            cache_missing_grammar(cache_dir, "batch", &base_url, now),
            Some(expiry)
        );
        assert_eq!(
            fs::read_to_string(cache_dir.join("batch/.missing")).unwrap(),
            "1234\nhttps://example.com/npm"
        );

        assert_eq!(cached_expiry(&base_url, now), Some(expiry));
        assert_eq!(cached_expiry(other_url, now), None);
        assert_eq!(
            cached_expiry(&base_url, expiry - Duration::from_secs(1)),
            Some(expiry)
        );
        assert_eq!(cached_expiry(&base_url, expiry), None);

        let new_expiry = expiry + MISSING_GRAMMAR_TTL;
        assert_eq!(
            cache_missing_grammar(cache_dir, "batch", other_url, expiry),
            Some(new_expiry)
        );
        assert_eq!(cached_expiry(other_url, expiry), Some(new_expiry));
        assert_eq!(cached_expiry(&base_url, expiry), None);
    }

    #[test]
    fn remote_wasm_probes_distinguish_missing_grammars_and_notify_once() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;

        let cases: &[(&[&str], bool, usize)] = &[
            (&["404 Not Found", "404 Not Found"], true, 0),
            (&["500 Internal Server Error", "404 Not Found"], false, 0),
            (
                &["200 OK", "404 Not Found", "200 OK", "404 Not Found"],
                false,
                1,
            ),
        ];

        for &(responses, missing, expected_starts) in cases {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let (done_tx, done_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                for status in responses {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = [0; 1024];
                    assert_ne!(stream.read(&mut request).unwrap(), 0);
                    // The 200 responses deliberately contain invalid WASM to exercise the fallback.
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx"
                    )
                    .unwrap();
                }
                done_tx.send(()).unwrap();
            });

            let mut starts = 0;
            let result =
                fetch_remote_grammar_by_id_cancelable(&base_url, "batch", None, || starts += 1);
            let Err(err) = result else {
                panic!("the fixture serves no usable WASM");
            };
            assert_eq!(starts, expected_starts, "{err:#}");
            assert_eq!(is_http_not_found(&err), missing, "{err:#}");
            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            server.join().unwrap();
        }
    }
}
