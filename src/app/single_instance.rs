use std::path::{Path, PathBuf};

use futures::channel::mpsc::UnboundedReceiver;
use gpui::{App, Global};
use serde::{Deserialize, Serialize};

#[cfg(not(target_os = "macos"))]
use futures::channel::mpsc::UnboundedSender;

#[cfg(not(target_os = "macos"))]
const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;

/// Payload forwarded from a secondary launch process to the primary instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchPayload {
    pub paths: Vec<String>,
}

/// Result of attempting to acquire the single-instance lock for this profile.
pub enum SingleInstanceOutcome {
    Primary(SingleInstanceGuard, UnboundedReceiver<LaunchPayload>),
    Forwarded,
}

/// Keeps the single-instance IPC endpoint alive while the primary instance runs.
pub struct SingleInstanceGuard {
    #[cfg(not(target_os = "macos"))]
    inner: Option<GuardInner>,
}

impl Global for SingleInstanceGuard {}

impl SingleInstanceGuard {
    #[cfg(not(target_os = "macos"))]
    fn inert() -> Self {
        Self { inner: None }
    }

    #[cfg(target_os = "macos")]
    fn inert() -> Self {
        Self {}
    }

    /// Synchronously stops the listener thread and releases the OS IPC endpoint.
    pub fn release(&mut self) {
        #[cfg(not(target_os = "macos"))]
        if let Some(inner) = self.inner.take() {
            inner.release();
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Releases the global [`SingleInstanceGuard`] if one is installed in `cx`.
pub fn release(cx: &mut App) {
    if cx.has_global::<SingleInstanceGuard>() {
        cx.global_mut::<SingleInstanceGuard>().release();
    }
}

/// Resolves relative paths against `cwd` while leaving absolute paths untouched.
pub(crate) fn absolutize_paths(paths: &[PathBuf], cwd: Option<&Path>) -> Vec<PathBuf> {
    paths
        .iter()
        .map(|path| {
            if path.is_absolute() {
                path.clone()
            } else if let Some(base) = cwd {
                base.join(path)
            } else {
                path.clone()
            }
        })
        .collect()
}

/// Converts CLI paths into a [`LaunchPayload`] with relative paths resolved against the current
/// working directory of the launching process.
pub fn paths_to_payload(paths: &[PathBuf]) -> LaunchPayload {
    let cwd = std::env::current_dir().ok();
    let resolved = absolutize_paths(paths, cwd.as_deref());
    LaunchPayload {
        paths: resolved
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    }
}

#[cfg(not(target_os = "macos"))]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(not(target_os = "macos"))]
fn default_endpoint_id() -> String {
    #[cfg(feature = "foreground-benchmark")]
    let scope_bytes: Vec<u8> = if let Some(profile) =
        std::env::var_os("INVISCID_BENCH_PROFILE").filter(|p| !p.is_empty())
    {
        PathBuf::from(profile)
            .to_string_lossy()
            .into_owned()
            .into_bytes()
    } else {
        default_state_scope_bytes()
    };

    #[cfg(not(feature = "foreground-benchmark"))]
    let scope_bytes: Vec<u8> = default_state_scope_bytes();

    let channel = if cfg!(debug_assertions) {
        "dev"
    } else {
        "prod"
    };
    let hash = fnv1a_64(&scope_bytes);
    format!("inviscid-{channel}-{hash:016x}")
}

#[cfg(not(target_os = "macos"))]
fn default_state_scope_bytes() -> Vec<u8> {
    crate::config::AppConfig::state_path()
        .map(|p| p.to_string_lossy().into_owned().into_bytes())
        .unwrap_or_else(|| b"default".to_vec())
}

/// Acquires the single-instance lock for the current user/profile, or forwards `initial_cli_paths`
/// to the already-running primary instance.
pub fn acquire_or_forward(initial_cli_paths: &[PathBuf]) -> SingleInstanceOutcome {
    #[cfg(target_os = "macos")]
    {
        let _ = initial_cli_paths;
        let (_tx, rx) = futures::channel::mpsc::unbounded();
        SingleInstanceOutcome::Primary(SingleInstanceGuard::inert(), rx)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let endpoint_id = default_endpoint_id();
        let payload = paths_to_payload(initial_cli_paths);
        acquire_or_forward_at(&endpoint_id, payload)
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn acquire_or_forward_at(
    endpoint_id: &str,
    payload: LaunchPayload,
) -> SingleInstanceOutcome {
    platform::acquire_or_forward_at(endpoint_id, payload)
}

#[cfg(target_os = "windows")]
use self::win_impl as platform;
#[cfg(target_os = "windows")]
use self::win_impl::GuardInner;

#[cfg(all(unix, not(target_os = "macos")))]
use self::unix_impl as platform;
#[cfg(all(unix, not(target_os = "macos")))]
use self::unix_impl::GuardInner;

#[cfg(target_os = "windows")]
mod win_impl {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_WRITE,
        FILE_READ_ATTRIBUTES, FILE_SHARE_NONE, FlushFileBuffers, OPEN_EXISTING,
        PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::PCWSTR;

    const MAX_ACQUIRE_ATTEMPTS: usize = 3;
    const CLIENT_RETRY_BUDGET: Duration = Duration::from_millis(2000);
    const RELEASE_WAKE_BUDGET: Duration = Duration::from_millis(500);
    const PIPE_BUFFER_SIZE: u32 = 64 * 1024;
    const READ_CHUNK_SIZE: usize = 4096;

    struct OwnedHandle(HANDLE);

    // Win32 pipe handles can be transferred to and closed on the listener thread.
    unsafe impl Send for OwnedHandle {}

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub(super) struct GuardInner {
        pipe_name_wide: Vec<u16>,
        shutdown: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl GuardInner {
        pub(super) fn release(mut self) {
            self.shutdown.store(true, Ordering::Release);
            wake_pipe_listener(&self.pipe_name_wide);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn pipe_name_wide(endpoint_id: &str) -> Vec<u16> {
        format!(r"\\.\pipe\{endpoint_id}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    fn wake_pipe_listener(pipe_name: &[u16]) {
        let deadline = Instant::now() + RELEASE_WAKE_BUDGET;
        loop {
            let result = unsafe {
                CreateFileW(
                    PCWSTR(pipe_name.as_ptr()),
                    FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            match result {
                Ok(handle) => {
                    drop(OwnedHandle(handle));
                    return;
                }
                Err(err) if err.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let now = Instant::now();
                    if now >= deadline {
                        return;
                    }
                    let remaining_ms =
                        deadline.saturating_duration_since(now).as_millis().min(100) as u32;
                    unsafe {
                        let _ = WaitNamedPipeW(PCWSTR(pipe_name.as_ptr()), remaining_ms.max(1));
                    }
                }
                Err(_) => return,
            }
        }
    }

    fn write_all_pipe(handle: HANDLE, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let mut written: u32 = 0;
            let ok = unsafe { WriteFile(handle, Some(data), Some(&mut written), None) }.is_ok();
            if !ok || written == 0 {
                return false;
            }
            data = &data[written as usize..];
        }
        unsafe { FlushFileBuffers(handle).is_ok() }
    }

    enum ForwardResult {
        Forwarded,
        ServerGone,
        Failed,
    }

    fn try_forward_payload(pipe_name: &[u16], payload: &LaunchPayload) -> ForwardResult {
        let encoded = match serde_json::to_vec(payload) {
            Ok(bytes) if bytes.len() <= MAX_PAYLOAD_BYTES => bytes,
            _ => return ForwardResult::Failed,
        };

        let deadline = Instant::now() + CLIENT_RETRY_BUDGET;
        loop {
            let result = unsafe {
                CreateFileW(
                    PCWSTR(pipe_name.as_ptr()),
                    FILE_GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            match result {
                Ok(handle) => {
                    let handle = OwnedHandle(handle);
                    let mut server_pid: u32 = 0;
                    let has_pid =
                        unsafe { GetNamedPipeServerProcessId(handle.0, &mut server_pid) }.is_ok();
                    unsafe {
                        if has_pid && server_pid != 0 {
                            let _ = AllowSetForegroundWindow(server_pid);
                        } else {
                            let _ = AllowSetForegroundWindow(ASFW_ANY);
                        }
                    }
                    let wrote = write_all_pipe(handle.0, &encoded);
                    drop(handle);
                    return if wrote {
                        ForwardResult::Forwarded
                    } else {
                        ForwardResult::Failed
                    };
                }
                Err(err) if err.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let now = Instant::now();
                    if now >= deadline {
                        return ForwardResult::Failed;
                    }
                    let remaining_ms =
                        deadline.saturating_duration_since(now).as_millis().min(200) as u32;
                    unsafe {
                        let _ = WaitNamedPipeW(PCWSTR(pipe_name.as_ptr()), remaining_ms.max(1));
                    }
                }
                Err(err) if err.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                    return ForwardResult::ServerGone;
                }
                Err(_) => return ForwardResult::Failed,
            }
        }
    }

    fn read_client_payload(pipe: HANDLE) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; READ_CHUNK_SIZE];
        loop {
            let mut bytes_read: u32 = 0;
            let read_result =
                unsafe { ReadFile(pipe, Some(&mut chunk), Some(&mut bytes_read), None) };
            match read_result {
                Ok(()) => {
                    if bytes_read == 0 {
                        break;
                    }
                    let remaining = MAX_PAYLOAD_BYTES.saturating_sub(buf.len());
                    let take = (bytes_read as usize).min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < bytes_read as usize {
                        break;
                    }
                }
                Err(err) if err.code() == ERROR_BROKEN_PIPE.to_hresult() => break,
                Err(_) => break,
            }
        }
        buf
    }

    fn run_listener(
        pipe: OwnedHandle,
        shutdown: Arc<AtomicBool>,
        tx: UnboundedSender<LaunchPayload>,
    ) {
        loop {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            let connect_result = unsafe { ConnectNamedPipe(pipe.0, None) };
            let connected = match connect_result {
                Ok(()) => true,
                Err(err) if err.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                Err(_) => false,
            };
            if !connected {
                break;
            }
            if shutdown.load(Ordering::Acquire) {
                unsafe {
                    let _ = DisconnectNamedPipe(pipe.0);
                }
                break;
            }

            let raw = read_client_payload(pipe.0);
            unsafe {
                let _ = DisconnectNamedPipe(pipe.0);
            }

            if !raw.is_empty()
                && let Ok(payload) = serde_json::from_slice::<LaunchPayload>(&raw)
            {
                let _ = tx.unbounded_send(payload);
            }
        }
    }

    pub(super) fn acquire_or_forward_at(
        endpoint_id: &str,
        payload: LaunchPayload,
    ) -> SingleInstanceOutcome {
        let pipe_name = pipe_name_wide(endpoint_id);
        for _ in 0..MAX_ACQUIRE_ATTEMPTS {
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(pipe_name.as_ptr()),
                    PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    0,
                    PIPE_BUFFER_SIZE,
                    0,
                    None,
                )
            };

            if handle != INVALID_HANDLE_VALUE {
                let owned_pipe = OwnedHandle(handle);
                let (tx, rx) = futures::channel::mpsc::unbounded();
                let shutdown = Arc::new(AtomicBool::new(false));
                let thread_shutdown = Arc::clone(&shutdown);
                match thread::Builder::new()
                    .name("inviscid-single-instance".into())
                    .spawn(move || run_listener(owned_pipe, thread_shutdown, tx))
                {
                    Ok(thread) => {
                        let guard = SingleInstanceGuard {
                            inner: Some(GuardInner {
                                pipe_name_wide: pipe_name,
                                shutdown,
                                thread: Some(thread),
                            }),
                        };
                        return SingleInstanceOutcome::Primary(guard, rx);
                    }
                    Err(_) => {
                        let (_tx, rx) = futures::channel::mpsc::unbounded();
                        return SingleInstanceOutcome::Primary(SingleInstanceGuard::inert(), rx);
                    }
                }
            }

            let last_err = windows::core::Error::from_thread();
            if last_err.code() == ERROR_ACCESS_DENIED.to_hresult()
                || last_err.code() == ERROR_PIPE_BUSY.to_hresult()
            {
                match try_forward_payload(&pipe_name, &payload) {
                    ForwardResult::Forwarded => return SingleInstanceOutcome::Forwarded,
                    ForwardResult::ServerGone => continue,
                    ForwardResult::Failed => break,
                }
            }
            break;
        }

        let (_tx, rx) = futures::channel::mpsc::unbounded();
        SingleInstanceOutcome::Primary(SingleInstanceGuard::inert(), rx)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod unix_impl {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};

    const MAX_ACQUIRE_ATTEMPTS: usize = 3;

    pub(super) struct GuardInner {
        socket_path: PathBuf,
        shutdown: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl GuardInner {
        pub(super) fn release(mut self) {
            self.shutdown.store(true, Ordering::Release);
            let _ = UnixStream::connect(&self.socket_path);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }

    fn socket_path(endpoint_id: &str) -> PathBuf {
        let base_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        base_dir.join(format!("{endpoint_id}.sock"))
    }

    fn run_listener(
        listener: UnixListener,
        shutdown: Arc<AtomicBool>,
        tx: UnboundedSender<LaunchPayload>,
    ) {
        for stream in listener.incoming() {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            let Ok(mut stream) = stream else {
                break;
            };
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            let mut raw = Vec::new();
            if stream
                .by_ref()
                .take(MAX_PAYLOAD_BYTES as u64)
                .read_to_end(&mut raw)
                .is_ok()
                && !raw.is_empty()
                && let Ok(payload) = serde_json::from_slice::<LaunchPayload>(&raw)
            {
                let _ = tx.unbounded_send(payload);
            }
        }
    }

    pub(super) fn acquire_or_forward_at(
        endpoint_id: &str,
        payload: LaunchPayload,
    ) -> SingleInstanceOutcome {
        let path = socket_path(endpoint_id);
        for _ in 0..MAX_ACQUIRE_ATTEMPTS {
            match UnixListener::bind(&path) {
                Ok(listener) => {
                    let (tx, rx) = futures::channel::mpsc::unbounded();
                    let shutdown = Arc::new(AtomicBool::new(false));
                    let thread_shutdown = Arc::clone(&shutdown);
                    match thread::Builder::new()
                        .name("inviscid-single-instance".into())
                        .spawn(move || run_listener(listener, thread_shutdown, tx))
                    {
                        Ok(thread) => {
                            let guard = SingleInstanceGuard {
                                inner: Some(GuardInner {
                                    socket_path: path,
                                    shutdown,
                                    thread: Some(thread),
                                }),
                            };
                            return SingleInstanceOutcome::Primary(guard, rx);
                        }
                        Err(_) => {
                            let _ = std::fs::remove_file(&path);
                            let (_tx, rx) = futures::channel::mpsc::unbounded();
                            return SingleInstanceOutcome::Primary(
                                SingleInstanceGuard::inert(),
                                rx,
                            );
                        }
                    }
                }
                Err(err) if err.kind() == ErrorKind::AddrInUse => {
                    match UnixStream::connect(&path) {
                        Ok(mut stream) => {
                            if let Ok(encoded) = serde_json::to_vec(&payload)
                                && encoded.len() <= MAX_PAYLOAD_BYTES
                                && stream.write_all(&encoded).is_ok()
                                && stream.flush().is_ok()
                            {
                                return SingleInstanceOutcome::Forwarded;
                            }
                            break;
                        }
                        Err(connect_err)
                            if matches!(
                                connect_err.kind(),
                                ErrorKind::ConnectionRefused | ErrorKind::NotFound
                            ) =>
                        {
                            let _ = std::fs::remove_file(&path);
                            continue;
                        }
                        Err(_) => break,
                    }
                }
                Err(_) => break,
            }
        }

        let (_tx, rx) = futures::channel::mpsc::unbounded();
        SingleInstanceOutcome::Primary(SingleInstanceGuard::inert(), rx)
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn unique_endpoint_id(label: &str) -> String {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("inviscid-test-{label}-{pid}-{id}-{nanos}")
    }

    fn recv_with_timeout(
        rx: &mut UnboundedReceiver<LaunchPayload>,
        timeout: Duration,
    ) -> LaunchPayload {
        futures::executor::block_on(async {
            let start = std::time::Instant::now();
            loop {
                if let Ok(msg) = rx.try_recv() {
                    return msg;
                }
                assert!(
                    start.elapsed() < timeout,
                    "timed out waiting for forwarded LaunchPayload"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    }

    #[test]
    fn absolutize_paths_resolves_relative_and_preserves_absolute() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let abs = base.join("existing.md");
        let rel = PathBuf::from("sub/note.md");

        let resolved = absolutize_paths(&[abs.clone(), rel.clone()], Some(base));
        assert_eq!(resolved, vec![abs.clone(), base.join(&rel)]);

        let without_cwd = absolutize_paths(&[abs.clone(), rel.clone()], None);
        assert_eq!(without_cwd, vec![abs, rel]);
    }

    #[test]
    fn forward_paths_to_running_primary_instance() {
        let endpoint = unique_endpoint_id("forward");
        let (mut guard, mut rx) =
            match acquire_or_forward_at(&endpoint, LaunchPayload { paths: vec![] }) {
                SingleInstanceOutcome::Primary(guard, rx) => (guard, rx),
                SingleInstanceOutcome::Forwarded => panic!("expected primary instance"),
            };

        let payload = LaunchPayload {
            paths: vec![
                r"C:\notes\first.md".to_string(),
                r"C:\notes\中文 空格.md".to_string(),
            ],
        };
        let outcome = acquire_or_forward_at(&endpoint, payload.clone());
        assert!(matches!(outcome, SingleInstanceOutcome::Forwarded));

        let received = recv_with_timeout(&mut rx, Duration::from_secs(2));
        assert_eq!(received, payload);
        guard.release();
    }

    #[test]
    fn forward_empty_payload_to_primary_instance() {
        let endpoint = unique_endpoint_id("empty");
        let (mut guard, mut rx) =
            match acquire_or_forward_at(&endpoint, LaunchPayload { paths: vec![] }) {
                SingleInstanceOutcome::Primary(guard, rx) => (guard, rx),
                SingleInstanceOutcome::Forwarded => panic!("expected primary instance"),
            };

        let payload = LaunchPayload { paths: vec![] };
        let outcome = acquire_or_forward_at(&endpoint, payload.clone());
        assert!(matches!(outcome, SingleInstanceOutcome::Forwarded));

        let received = recv_with_timeout(&mut rx, Duration::from_secs(2));
        assert_eq!(received, payload);
        guard.release();
    }

    #[test]
    fn concurrent_secondary_instances_all_deliver() {
        let endpoint = unique_endpoint_id("concurrent");
        let (mut guard, mut rx) =
            match acquire_or_forward_at(&endpoint, LaunchPayload { paths: vec![] }) {
                SingleInstanceOutcome::Primary(guard, rx) => (guard, rx),
                SingleInstanceOutcome::Forwarded => panic!("expected primary instance"),
            };

        let mut handles = Vec::new();
        for i in 0..4 {
            let ep = endpoint.clone();
            handles.push(std::thread::spawn(move || {
                let payload = LaunchPayload {
                    paths: vec![format!("note-{i}.md")],
                };
                assert!(matches!(
                    acquire_or_forward_at(&ep, payload),
                    SingleInstanceOutcome::Forwarded
                ));
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        let mut received: Vec<String> = (0..4)
            .map(|_| recv_with_timeout(&mut rx, Duration::from_secs(3)))
            .flat_map(|p| p.paths)
            .collect();
        received.sort();
        assert_eq!(
            received,
            vec!["note-0.md", "note-1.md", "note-2.md", "note-3.md"]
        );
        guard.release();
    }

    #[test]
    fn release_allows_new_primary_to_acquire() {
        let endpoint = unique_endpoint_id("release");
        let mut first_guard =
            match acquire_or_forward_at(&endpoint, LaunchPayload { paths: vec![] }) {
                SingleInstanceOutcome::Primary(guard, _rx) => guard,
                SingleInstanceOutcome::Forwarded => panic!("expected first primary instance"),
            };
        first_guard.release();

        let mut second_guard =
            match acquire_or_forward_at(&endpoint, LaunchPayload { paths: vec![] }) {
                SingleInstanceOutcome::Primary(guard, _rx) => guard,
                SingleInstanceOutcome::Forwarded => {
                    panic!("expected second primary after release")
                }
            };
        second_guard.release();
    }
}
