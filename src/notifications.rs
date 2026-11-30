//! Process-wide bounded notification and diagnostic message bus.
//!
//! Any subsystem — including early startup code before any window opens and
//! background worker threads without a GPUI `App` context — can emit structured
//! messages via [`info`], [`warn`], [`error`], or [`emit`].
//!
//! Memory usage is strictly bounded:
//! - History is stored in a fixed-capacity ring buffer ([`MAX_HISTORY_ENTRIES`]).
//! - Individual message payloads are truncated to [`MAX_MESSAGE_BYTES`] on a
//!   valid UTF-8 boundary.
//! - Consecutive identical `(level, source, message)` emissions within
//!   [`COALESCE_WINDOW_SECS`] increment `repeat_count` in place instead of
//!   allocating new entries.

pub mod ticker;

use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::SharedString;
use serde::{Deserialize, Serialize};

use crate::sync::{Mutex, VersionReceiver, VersionedNotifier};

/// Maximum number of messages retained in memory by the default history ring buffer.
pub const MAX_HISTORY_ENTRIES: usize = 200;

/// Maximum UTF-8 byte length kept for a single notification message.
pub const MAX_MESSAGE_BYTES: usize = 512;

/// Time window in which consecutive identical messages are coalesced into a single entry.
const COALESCE_WINDOW_SECS: u64 = 5;

/// Severity level for an application message or diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MessageLevel {
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl MessageLevel {
    #[inline]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERR",
        }
    }
}

/// User-configured minimum severity displayed in the bottom status bar toast ticker.
///
/// Filtering affects only toast playback; all emitted messages remain recorded
/// in the bounded history store so users can inspect them in the Message History window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastLevelSetting {
    Disabled,
    #[default]
    Info,
    Warn,
    Error,
}

impl ToastLevelSetting {
    /// Returns `true` when a message of `level` should be played as a toast.
    #[inline]
    pub const fn allows(self, level: MessageLevel) -> bool {
        match self {
            Self::Disabled => false,
            Self::Info => true,
            Self::Warn => matches!(level, MessageLevel::Warn | MessageLevel::Error),
            Self::Error => matches!(level, MessageLevel::Error),
        }
    }
}

/// Wall-clock local hour/minute/second captured at emission time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalHms {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalHms {
    pub fn now() -> Self {
        #[cfg(target_os = "windows")]
        {
            // SAFETY: `GetLocalTime` is a pure Win32 call that initializes the
            // caller-owned `SYSTEMTIME` struct without side effects.
            let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
            Self {
                hour: (st.wHour % 24) as u8,
                minute: (st.wMinute % 60) as u8,
                second: (st.wSecond % 60) as u8,
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            Self::from_epoch_secs(current_unix_epoch_secs())
        }
    }

    #[cfg(any(test, not(target_os = "windows")))]
    pub(crate) fn from_epoch_secs(epoch_secs: u64) -> Self {
        let secs_of_day = epoch_secs % 86_400;
        Self {
            hour: (secs_of_day / 3_600) as u8,
            minute: ((secs_of_day % 3_600) / 60) as u8,
            second: (secs_of_day % 60) as u8,
        }
    }

    pub fn format_hms(self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

/// A single recorded message entry inside [`NotificationStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationEntry {
    pub id: u64,
    pub level: MessageLevel,
    pub source: &'static str,
    pub message: SharedString,
    pub timestamp_epoch_secs: u64,
    pub local_hms: LocalHms,
    pub repeat_count: u32,
}

struct StoreInner {
    entries: VecDeque<NotificationEntry>,
    max_entries: usize,
    next_id: u64,
    boot_messages_claimed: bool,
}

/// Thread-safe, fixed-capacity ring buffer of application messages with change notifications.
pub struct NotificationStore {
    inner: Mutex<StoreInner>,
    notifier: VersionedNotifier,
}

impl Default for NotificationStore {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationStore {
    pub fn new() -> Self {
        Self::with_capacity(MAX_HISTORY_ENTRIES)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        let max_entries = max_entries.max(1);
        Self {
            inner: Mutex::new(StoreInner {
                entries: VecDeque::with_capacity(max_entries.min(256)),
                max_entries,
                next_id: 1,
                boot_messages_claimed: false,
            }),
            notifier: VersionedNotifier::new(),
        }
    }

    /// Pushes a message into the ring buffer, coalescing rapid consecutive duplicates.
    pub fn push(&self, level: MessageLevel, source: &'static str, message: impl Into<String>) -> u64 {
        let now_epoch = current_unix_epoch_secs();
        let local_hms = LocalHms::now();
        self.push_with_timestamp(level, source, message.into(), now_epoch, local_hms)
    }

    pub(crate) fn push_with_timestamp(
        &self,
        level: MessageLevel,
        source: &'static str,
        raw_message: String,
        timestamp_epoch_secs: u64,
        local_hms: LocalHms,
    ) -> u64 {
        let normalized = truncate_message(raw_message.trim(), MAX_MESSAGE_BYTES);
        if normalized.is_empty() {
            return 0;
        }
        let message: SharedString = normalized.into();

        let id = {
            let mut inner = self.inner.lock();
            if let Some(last) = inner.entries.back_mut()
                && last.level == level
                && last.source == source
                && last.message == message
                && timestamp_epoch_secs.saturating_sub(last.timestamp_epoch_secs)
                    <= COALESCE_WINDOW_SECS
            {
                last.repeat_count = last.repeat_count.saturating_add(1);
                last.timestamp_epoch_secs = timestamp_epoch_secs;
                last.local_hms = local_hms;
                last.id
            } else {
                let id = inner.next_id;
                inner.next_id = inner.next_id.saturating_add(1);
                if inner.entries.len() >= inner.max_entries {
                    inner.entries.pop_front();
                }
                inner.entries.push_back(NotificationEntry {
                    id,
                    level,
                    source,
                    message,
                    timestamp_epoch_secs,
                    local_hms,
                    repeat_count: 1,
                });
                id
            }
        };

        self.notifier.notify();
        id
    }

    /// Returns entries with `id > after_id` in chronological (oldest-first) order.
    pub fn entries_since(&self, after_id: u64) -> Vec<NotificationEntry> {
        let inner = self.inner.lock();
        inner
            .entries
            .iter()
            .filter(|entry| entry.id > after_id)
            .cloned()
            .collect()
    }

    /// Returns all currently stored entries in chronological (oldest-first) order,
    /// matching standard terminal output flow.
    pub fn snapshot(&self) -> Vec<NotificationEntry> {
        let inner = self.inner.lock();
        inner.entries.iter().cloned().collect()
    }

    /// Returns the starting cursor for a newly mounted window's toast ticker.
    ///
    /// The first window opened in a process receives `0` so any startup warnings/errors
    /// emitted before UI initialization still play. Subsequent windows start from the
    /// current latest id so old history is not replayed.
    pub fn claim_initial_cursor(&self) -> u64 {
        let mut inner = self.inner.lock();
        if !inner.boot_messages_claimed {
            inner.boot_messages_claimed = true;
            0
        } else {
            inner.next_id.saturating_sub(1)
        }
    }

    /// Empties all stored history entries.
    pub fn clear(&self) {
        let changed = {
            let mut inner = self.inner.lock();
            let had_any = !inner.entries.is_empty();
            inner.entries.clear();
            had_any
        };
        if changed {
            self.notifier.notify();
        }
    }

    /// Subscribes to change notifications whenever entries are pushed or cleared.
    pub fn subscribe(&self) -> VersionReceiver {
        self.notifier.subscribe()
    }
}

static GLOBAL_STORE: LazyLock<NotificationStore> = LazyLock::new(NotificationStore::new);

/// Returns the process-wide notification store.
#[inline]
pub fn global_store() -> &'static NotificationStore {
    &GLOBAL_STORE
}

/// Emits a message into the global notification bus.
///
/// In debug builds (outside unit tests), the message is also mirrored to `stderr`
/// for terminal diagnostics.
pub fn emit(level: MessageLevel, source: &'static str, message: impl Into<String>) -> u64 {
    let message = message.into();
    #[cfg(all(debug_assertions, not(test)))]
    {
        eprintln!("[{}] [{}] {}", level.badge_label(), source, message);
    }
    global_store().push(level, source, message)
}

#[inline]
pub fn info(source: &'static str, message: impl Into<String>) -> u64 {
    emit(MessageLevel::Info, source, message)
}

#[inline]
pub fn warn(source: &'static str, message: impl Into<String>) -> u64 {
    emit(MessageLevel::Warn, source, message)
}

#[inline]
pub fn error(source: &'static str, message: impl Into<String>) -> u64 {
    emit(MessageLevel::Error, source, message)
}

/// Collapses line breaks to spaces for compact single-line toast presentation.
pub fn single_line_preview(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(160));
    let mut prev_space = false;
    for ch in text.chars() {
        if matches!(ch, '\n' | '\r' | '\t') {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = ch == ' ';
        }
    }
    out.trim().to_string()
}

/// Truncates `raw` to at most `max_bytes` UTF-8 bytes, appending `"…"` when shortened.
pub(crate) fn truncate_message(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    const ELLIPSIS: &str = "…";
    let budget = max_bytes.saturating_sub(ELLIPSIS.len());
    let mut end = budget.min(raw.len());
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&raw[..end]);
    out.push_str(ELLIPSIS);
    out
}

fn current_unix_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_toast_level_setting_filtering_and_default() {
        assert_eq!(ToastLevelSetting::default(), ToastLevelSetting::Info);

        assert!(!ToastLevelSetting::Disabled.allows(MessageLevel::Info));
        assert!(!ToastLevelSetting::Disabled.allows(MessageLevel::Warn));
        assert!(!ToastLevelSetting::Disabled.allows(MessageLevel::Error));

        assert!(ToastLevelSetting::Info.allows(MessageLevel::Info));
        assert!(ToastLevelSetting::Info.allows(MessageLevel::Warn));
        assert!(ToastLevelSetting::Info.allows(MessageLevel::Error));

        assert!(!ToastLevelSetting::Warn.allows(MessageLevel::Info));
        assert!(ToastLevelSetting::Warn.allows(MessageLevel::Warn));
        assert!(ToastLevelSetting::Warn.allows(MessageLevel::Error));

        assert!(!ToastLevelSetting::Error.allows(MessageLevel::Info));
        assert!(!ToastLevelSetting::Error.allows(MessageLevel::Warn));
        assert!(ToastLevelSetting::Error.allows(MessageLevel::Error));
    }

    #[test]
    fn test_store_ring_buffer_strictly_bounded() {
        let store = NotificationStore::with_capacity(5);
        for i in 0..25 {
            store.push_with_timestamp(
                MessageLevel::Info,
                "test",
                format!("msg {i}"),
                1000 + i * 10,
                LocalHms::from_epoch_secs(1000 + i * 10),
            );
        }

        let snap = store.snapshot();
        assert_eq!(snap.len(), 5);
        assert_eq!(snap[0].message.as_ref(), "msg 20");
        assert_eq!(snap[4].message.as_ref(), "msg 24");
    }

    #[test]
    fn test_store_coalesces_consecutive_duplicates_within_window() {
        let store = NotificationStore::with_capacity(10);
        let hms = LocalHms {
            hour: 12,
            minute: 30,
            second: 0,
        };
        let id1 = store.push_with_timestamp(MessageLevel::Error, "editor", "disk full".into(), 100, hms);
        let id2 = store.push_with_timestamp(MessageLevel::Error, "editor", "disk full".into(), 103, hms);
        assert_eq!(id1, id2);

        let snap = store.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].repeat_count, 2);

        // Outside coalesce window: allocates a fresh entry.
        let id3 = store.push_with_timestamp(MessageLevel::Error, "editor", "disk full".into(), 110, hms);
        assert!(id3 > id1);
        assert_eq!(store.snapshot().len(), 2);
    }

    #[test]
    fn test_truncate_message_respects_utf8_boundaries() {
        let chinese = "错误".repeat(200); // 1200 bytes
        let truncated = truncate_message(&chinese, MAX_MESSAGE_BYTES);
        assert!(truncated.len() <= MAX_MESSAGE_BYTES);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn test_clear_empties_store() {
        let store = NotificationStore::with_capacity(10);
        store.push(MessageLevel::Info, "app", "hello");
        store.push(MessageLevel::Error, "editor", "boom");
        assert_eq!(store.snapshot().len(), 2);

        store.clear();
        assert!(store.snapshot().is_empty());
    }

    #[test]
    fn test_claim_initial_cursor_replays_only_for_first_window() {
        let store = NotificationStore::with_capacity(10);
        let id = store.push(MessageLevel::Warn, "config", "boot warning");
        assert_eq!(store.claim_initial_cursor(), 0);
        assert_eq!(store.claim_initial_cursor(), id);
    }
}
