use anyhow::{Context, Result, anyhow};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use wasmtime::{Linker, Store, StoreLimits};
use wasmtime_wasi::p1::{self, WasiP1Ctx};
use wasmtime_wasi::p2::pipe::{MemoryInputPipe, MemoryOutputPipe};
use wasmtime_wasi::{FsPerms, I32Exit, WasiCtxBuilder};

use super::engine::{PluginRuntime, SandboxLimits, configure_store_deadline};

const MAX_WASI_STDOUT_BYTES: usize = 64 * 1024 * 1024; // 64 MiB
const MAX_WASI_STDERR_BYTES: usize = 512 * 1024; // 512 KiB

/// Access level granted to a preopened WASI directory mount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WasiMountAccess {
    ReadOnly,
    ReadWrite,
}

/// Directory exposed to a WASI command guest under a POSIX virtual path.
#[derive(Clone, Debug)]
pub struct WasiMount {
    pub host_path: PathBuf,
    pub guest_path: String,
    pub access: WasiMountAccess,
}

/// Specification for executing a WASI Preview 1 command (`_start`) module.
#[derive(Clone, Debug)]
pub struct WasiCommandSpec {
    pub wasm_path: PathBuf,
    /// Full argv vector passed to the guest, including `argv[0]`.
    pub args: Vec<String>,
    pub stdin: Vec<u8>,
    pub mounts: Vec<WasiMount>,
    pub env: Vec<(String, String)>,
    pub limits: SandboxLimits,
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Output captured from a completed WASI Preview 1 command invocation.
#[derive(Clone, Debug)]
pub struct WasiCommandOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

struct WasiStoreState {
    wasi: WasiP1Ctx,
    limits: StoreLimits,
}

impl PluginRuntime {
    /// Executes a WASI Preview 1 command module (`_start`) inside a sandboxed store with
    /// explicit mounts, isolated environment, bounded stdio pipes, hard memory limits,
    /// and epoch-based timeout/cancellation enforcement.
    pub fn run_wasi_command(&self, spec: &WasiCommandSpec) -> Result<WasiCommandOutput> {
        let module = self.load_module(&spec.wasm_path)?;

        let stdout_pipe = MemoryOutputPipe::new(MAX_WASI_STDOUT_BYTES);
        let stderr_pipe = MemoryOutputPipe::new(MAX_WASI_STDERR_BYTES);

        let mut builder = WasiCtxBuilder::new();
        builder.allow_blocking_current_thread(true);
        if !spec.args.is_empty() {
            builder.args(&spec.args);
        }
        if !spec.env.is_empty() {
            builder.envs(&spec.env);
        }
        builder.stdin(MemoryInputPipe::new(spec.stdin.clone()));
        builder.stdout(stdout_pipe.clone());
        builder.stderr(stderr_pipe.clone());

        for mount in &spec.mounts {
            let perms = match mount.access {
                WasiMountAccess::ReadOnly => FsPerms::ReadOnly,
                WasiMountAccess::ReadWrite => FsPerms::ReadWrite,
            };
            builder
                .preopened_dir(&mount.host_path, &mount.guest_path, perms)
                .map_err(|e| anyhow!("{e}"))
                .with_context(|| {
                    format!(
                        "Failed to preopen '{}' as '{}' ({:?})",
                        mount.host_path.display(),
                        mount.guest_path,
                        mount.access
                    )
                })?;
        }

        let state = WasiStoreState {
            wasi: builder.build_p1(),
            limits: spec.limits.to_store_limits(),
        };

        let mut store = Store::new(&self.runtime_engine, state);
        store.limiter(|s| &mut s.limits);
        configure_store_deadline(&mut store, &spec.limits, spec.cancel.clone());

        let mut linker = Linker::<WasiStoreState>::new(&self.runtime_engine);
        p1::add_to_linker_sync(&mut linker, |s| &mut s.wasi)
            .map_err(|e| anyhow!("{e}"))
            .context("Failed to register WASI Preview 1 host imports")?;

        let _epoch_lease = self.acquire_epoch_lease();

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| {
                format!(
                    "Failed to instantiate WASI module '{}'",
                    spec.wasm_path.display()
                )
            })?;

        let start = instance
            .get_typed_func::<(), ()>(&mut store, "_start")
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| {
                format!(
                    "WASI module '{}' does not export '_start()'",
                    spec.wasm_path.display()
                )
            })?;

        let call_res = start.call(&mut store, ());
        drop(store);

        let stdout = stdout_pipe.contents().to_vec();
        let stderr = stderr_pipe.contents().to_vec();

        let exit_code = match call_res {
            Ok(()) => 0,
            Err(err) => {
                if let Some(exit) = err.downcast_ref::<I32Exit>() {
                    exit.0
                } else {
                    let stderr_text = String::from_utf8_lossy(&stderr);
                    let suffix = if stderr_text.trim().is_empty() {
                        String::new()
                    } else {
                        format!("\nstderr:\n{}", stderr_text.trim())
                    };
                    return Err(anyhow!(
                        "WASI plugin '{}' trapped: {err:#}{suffix}",
                        spec.wasm_path.display()
                    ));
                }
            }
        };

        Ok(WasiCommandOutput {
            exit_code,
            stdout,
            stderr,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wat(dir: &std::path::Path, name: &str, source: &str) -> PathBuf {
        let bytes = wat::parse_str(source).expect("valid wat fixture");
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write wasm fixture");
        path
    }

    #[test]
    fn wasi_command_captures_stdout_stderr_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let wasm_path = write_wat(
            dir.path(),
            "stdio.wasm",
            r#"
            (module
                (import "wasi_snapshot_preview1" "fd_write"
                    (func $fd_write (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "proc_exit"
                    (func $proc_exit (param i32)))
                (memory (export "memory") 1)
                (data (i32.const 16) "hello-stdout")
                (data (i32.const 32) "hello-stderr")
                (func (export "_start")
                    ;; iov for stdout at offset 0
                    (i32.store (i32.const 0) (i32.const 16))
                    (i32.store (i32.const 4) (i32.const 12))
                    (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 64)))
                    ;; iov for stderr at offset 0
                    (i32.store (i32.const 0) (i32.const 32))
                    (i32.store (i32.const 4) (i32.const 12))
                    (drop (call $fd_write (i32.const 2) (i32.const 0) (i32.const 1) (i32.const 64)))
                    (call $proc_exit (i32.const 42))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let out = runtime
            .run_wasi_command(&WasiCommandSpec {
                wasm_path,
                args: vec!["stdio.wasm".to_string()],
                stdin: Vec::new(),
                mounts: Vec::new(),
                env: Vec::new(),
                limits: SandboxLimits::default(),
                cancel: None,
            })
            .unwrap();

        assert_eq!(out.exit_code, 42);
        assert_eq!(out.stdout, b"hello-stdout");
        assert_eq!(out.stderr, b"hello-stderr");
    }

    #[test]
    fn wasi_command_enforces_readonly_and_readwrite_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let work_dir = dir.path().join("work");
        let doc_dir = dir.path().join("doc");
        std::fs::create_dir_all(&work_dir).unwrap();
        std::fs::create_dir_all(&doc_dir).unwrap();
        std::fs::write(doc_dir.join("asset.txt"), b"ASSET-DATA").unwrap();

        // Preopen fd 3 = /work (RW), fd 4 = /doc (RO).
        // Opens /doc/asset.txt for reading, copies into /work/output.bin, and attempts to open
        // /doc/forbidden.txt for creation (expects non-zero WASI errno).
        let wasm_path = write_wat(
            dir.path(),
            "fs.wasm",
            r#"
            (module
                (import "wasi_snapshot_preview1" "path_open"
                    (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_read"
                    (func $fd_read (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_write"
                    (func $fd_write (param i32 i32 i32 i32) (result i32)))
                (import "wasi_snapshot_preview1" "fd_close"
                    (func $fd_close (param i32) (result i32)))
                (import "wasi_snapshot_preview1" "proc_exit"
                    (func $proc_exit (param i32)))
                (memory (export "memory") 1)
                (data (i32.const 100) "asset.txt")
                (data (i32.const 120) "output.bin")
                (data (i32.const 140) "forbidden.txt")
                (func (export "_start") (local $in_fd i32) (local $out_fd i32) (local $nread i32) (local $ro_err i32)
                    ;; Open /doc/asset.txt (fd=4, rights=FD_READ=2)
                    (if (i32.ne (call $path_open (i32.const 4) (i32.const 0) (i32.const 100) (i32.const 9)
                                                (i32.const 0) (i64.const 2) (i64.const 2) (i32.const 0) (i32.const 200))
                                (i32.const 0))
                        (then (call $proc_exit (i32.const 10))))
                    (local.set $in_fd (i32.load (i32.const 200)))

                    ;; Read into buffer at 300 (max 64)
                    (i32.store (i32.const 0) (i32.const 300))
                    (i32.store (i32.const 4) (i32.const 64))
                    (if (i32.ne (call $fd_read (local.get $in_fd) (i32.const 0) (i32.const 1) (i32.const 204))
                                (i32.const 0))
                        (then (call $proc_exit (i32.const 11))))
                    (local.set $nread (i32.load (i32.const 204)))
                    (drop (call $fd_close (local.get $in_fd)))

                    ;; Create /work/output.bin (fd=3, oflags=CREAT|TRUNC=9, rights=FD_WRITE=64)
                    (if (i32.ne (call $path_open (i32.const 3) (i32.const 0) (i32.const 120) (i32.const 10)
                                                (i32.const 9) (i64.const 64) (i64.const 64) (i32.const 0) (i32.const 208))
                                (i32.const 0))
                        (then (call $proc_exit (i32.const 12))))
                    (local.set $out_fd (i32.load (i32.const 208)))

                    ;; Write read bytes to /work/output.bin
                    (i32.store (i32.const 0) (i32.const 300))
                    (i32.store (i32.const 4) (local.get $nread))
                    (if (i32.ne (call $fd_write (local.get $out_fd) (i32.const 0) (i32.const 1) (i32.const 212))
                                (i32.const 0))
                        (then (call $proc_exit (i32.const 13))))
                    (drop (call $fd_close (local.get $out_fd)))

                    ;; Attempting to create /doc/forbidden.txt MUST fail on ReadOnly mount
                    (local.set $ro_err (call $path_open (i32.const 4) (i32.const 0) (i32.const 140) (i32.const 13)
                                                        (i32.const 9) (i64.const 64) (i64.const 64) (i32.const 0) (i32.const 216)))
                    (if (i32.eq (local.get $ro_err) (i32.const 0))
                        (then (call $proc_exit (i32.const 14))))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let out = runtime
            .run_wasi_command(&WasiCommandSpec {
                wasm_path,
                args: vec!["fs.wasm".to_string()],
                stdin: Vec::new(),
                mounts: vec![
                    WasiMount {
                        host_path: work_dir.clone(),
                        guest_path: "/work".to_string(),
                        access: WasiMountAccess::ReadWrite,
                    },
                    WasiMount {
                        host_path: doc_dir.clone(),
                        guest_path: "/doc".to_string(),
                        access: WasiMountAccess::ReadOnly,
                    },
                ],
                env: Vec::new(),
                limits: SandboxLimits::default(),
                cancel: None,
            })
            .unwrap();

        assert_eq!(out.exit_code, 0);
        assert_eq!(
            std::fs::read(work_dir.join("output.bin")).unwrap(),
            b"ASSET-DATA"
        );
        assert!(!doc_dir.join("forbidden.txt").exists());
    }

    #[test]
    fn plugin_runtime_supports_wasm_exception_handling() {
        let dir = tempfile::tempdir().unwrap();
        let wasm_path = write_wat(
            dir.path(),
            "eh.wasm",
            r#"
            (module
                (import "wasi_snapshot_preview1" "proc_exit"
                    (func $proc_exit (param i32)))
                (memory (export "memory") 1)
                (tag $e (param i32))
                (func (export "_start")
                    (block $catch (result i32)
                        (try_table (result i32) (catch $e $catch)
                            (throw $e (i32.const 7))
                            (i32.const 0)
                        )
                    )
                    (call $proc_exit)
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let out = runtime
            .run_wasi_command(&WasiCommandSpec {
                wasm_path,
                args: vec!["eh.wasm".to_string()],
                stdin: Vec::new(),
                mounts: Vec::new(),
                env: Vec::new(),
                limits: SandboxLimits::default(),
                cancel: None,
            })
            .unwrap();
        assert_eq!(out.exit_code, 7);
    }

    #[test]
    fn wasi_command_interrupts_infinite_loop_on_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let wasm_path = write_wat(
            dir.path(),
            "spin.wasm",
            r#"
            (module
                (func (export "_start")
                    (loop $l (br $l))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let start = std::time::Instant::now();
        let err = runtime
            .run_wasi_command(&WasiCommandSpec {
                wasm_path,
                args: vec!["spin.wasm".to_string()],
                stdin: Vec::new(),
                mounts: Vec::new(),
                env: Vec::new(),
                limits: SandboxLimits::default()
                    .with_timeout(std::time::Duration::from_millis(200)),
                cancel: None,
            })
            .unwrap_err();
        let elapsed = start.elapsed();
        assert!(format!("{err:#}").contains("timed out"), "got: {err:#}");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "timeout took {elapsed:?}"
        );
    }

    #[test]
    fn wasi_command_enforces_store_memory_limits() {
        let dir = tempfile::tempdir().unwrap();
        let wasm_path = write_wat(
            dir.path(),
            "oom.wasm",
            r#"
            (module
                (import "wasi_snapshot_preview1" "proc_exit"
                    (func $proc_exit (param i32)))
                (memory (export "memory") 1)
                (func (export "_start")
                    ;; Try growing by 64 pages (4 MiB) when limit is 1 MiB -> must return -1.
                    (if (i32.ne (memory.grow (i32.const 64)) (i32.const -1))
                        (then (call $proc_exit (i32.const 1))))
                    (call $proc_exit (i32.const 0))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let out = runtime
            .run_wasi_command(&WasiCommandSpec {
                wasm_path,
                args: vec!["oom.wasm".to_string()],
                stdin: Vec::new(),
                mounts: Vec::new(),
                env: Vec::new(),
                limits: SandboxLimits::default().with_memory_bytes(1024 * 1024),
                cancel: None,
            })
            .unwrap();
        assert_eq!(out.exit_code, 0);
    }
}
