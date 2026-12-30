use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use wasmtime::{Caller, Linker, Memory, Store, StoreLimits, TypedFunc};
use wasmtime_wasi::WasiCtxBuilder;
use wasmtime_wasi::p1::{self, WasiP1Ctx};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;

use super::engine::{PluginRuntime, SandboxLimits, configure_store_deadline};

const MAX_PROTOCOL_PAYLOAD_BYTES: usize = 64 * 1024 * 1024; // 64 MiB
const MAX_HOST_CALL_REQ_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
const MAX_HOST_CALL_RESP_BYTES: usize = 32 * 1024 * 1024; // 32 MiB
const MAX_STDERR_BYTES: usize = 512 * 1024; // 512 KiB

/// Host-side dispatcher invoked whenever a `protocol_v1` guest calls `inviscid::host_call`.
pub trait ProtocolHostHandler: Send {
    fn handle_host_call(&mut self, request: serde_json::Value) -> Result<serde_json::Value>;
}

/// Response returned from a `protocol_v1` plugin invocation.
#[derive(Clone, Debug)]
pub struct ProtocolInvokeResult {
    pub response: serde_json::Value,
    pub stderr: Vec<u8>,
}

struct ProtocolStoreState {
    wasi: WasiP1Ctx,
    limits: StoreLimits,
    handler: Box<dyn ProtocolHostHandler>,
    in_host_call: bool,
}

#[inline]
fn pack_ptr_len(ptr: u32, len: u32) -> u64 {
    ((ptr as u64) << 32) | (len as u64)
}

#[inline]
fn unpack_ptr_len(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xffff_ffff) as u32)
}

fn read_guest_bytes(
    memory: &Memory,
    store: &impl wasmtime::AsContext,
    ptr: u32,
    len: u32,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let start = ptr as usize;
    let length = len as usize;
    if length > max_bytes {
        bail!("Guest payload ({length} bytes) exceeds maximum ({max_bytes} bytes)");
    }
    let end = start
        .checked_add(length)
        .ok_or_else(|| anyhow!("Guest pointer/length overflow"))?;
    let data = memory.data(store);
    if end > data.len() {
        bail!(
            "Guest memory slice [{start}..{end}] is out of bounds (memory size {})",
            data.len()
        );
    }
    Ok(data[start..end].to_vec())
}

fn write_guest_bytes(
    memory: &Memory,
    store: &mut impl wasmtime::AsContextMut,
    alloc: &TypedFunc<u32, u32>,
    bytes: &[u8],
) -> Result<(u32, u32)> {
    let len = u32::try_from(bytes.len()).context("Payload exceeds u32 length")?;
    let ptr = alloc
        .call(&mut *store, len)
        .map_err(|e| anyhow!("{e}"))
        .context("Guest inviscid_alloc trapped")?;
    let start = ptr as usize;
    let end = start
        .checked_add(bytes.len())
        .ok_or_else(|| anyhow!("Guest allocation pointer overflow"))?;
    let data = memory.data_mut(&mut *store);
    if end > data.len() {
        bail!(
            "Guest inviscid_alloc returned out-of-bounds slice [{start}..{end}] (memory size {})",
            data.len()
        );
    }
    data[start..end].copy_from_slice(bytes);
    Ok((ptr, len))
}

impl PluginRuntime {
    /// Invokes a `protocol_v1` plugin module via the bidirectional JSON ABI:
    /// - Optional export: `_initialize()`
    /// - Required exports: `memory`, `inviscid_alloc(u32) -> u32`, `inviscid_dealloc(u32, u32)`,
    ///   `inviscid_invoke(u32, u32) -> u64` (returns `(resp_ptr << 32) | resp_len`)
    /// - Optional import: `"inviscid"::"host_call"(u32, u32) -> u64`
    ///
    /// Also links minimal WASI Preview 1 (no mounts, no env, captured stderr) so plugins
    /// compiled for `wasm32-wasip1` can run seamlessly.
    pub fn invoke_protocol_v1(
        &self,
        wasm_path: &Path,
        request: &serde_json::Value,
        limits: &SandboxLimits,
        cancel: Option<Arc<AtomicBool>>,
        host_handler: Box<dyn ProtocolHostHandler>,
    ) -> Result<ProtocolInvokeResult> {
        let module = self.load_module(wasm_path)?;
        let req_bytes =
            serde_json::to_vec(request).context("Failed to serialize plugin request JSON")?;
        if req_bytes.len() > MAX_PROTOCOL_PAYLOAD_BYTES {
            bail!(
                "Serialized plugin request ({} bytes) exceeds maximum ({MAX_PROTOCOL_PAYLOAD_BYTES} bytes)",
                req_bytes.len()
            );
        }

        let stderr_pipe = MemoryOutputPipe::new(MAX_STDERR_BYTES);
        let mut wasi_builder = WasiCtxBuilder::new();
        wasi_builder.allow_blocking_current_thread(true);
        wasi_builder.stderr(stderr_pipe.clone());

        let state = ProtocolStoreState {
            wasi: wasi_builder.build_p1(),
            limits: limits.to_store_limits(),
            handler: host_handler,
            in_host_call: false,
        };

        let mut store = Store::new(&self.runtime_engine, state);
        store.limiter(|s| &mut s.limits);
        configure_store_deadline(&mut store, limits, cancel);

        let mut linker = Linker::<ProtocolStoreState>::new(&self.runtime_engine);
        p1::add_to_linker_sync(&mut linker, |s| &mut s.wasi)
            .map_err(|e| anyhow!("{e}"))
            .context("Failed to register WASI Preview 1 imports for protocol_v1")?;

        linker
            .func_wrap(
                "inviscid",
                "host_call",
                |mut caller: Caller<'_, ProtocolStoreState>,
                 req_ptr: u32,
                 req_len: u32|
                 -> wasmtime::Result<u64> {
                    if caller.data().in_host_call {
                        return Err(wasmtime::Error::msg("reentrant host_call is forbidden"));
                    }
                    let Some(wasmtime::Extern::Memory(memory)) = caller.get_export("memory") else {
                        return Err(wasmtime::Error::msg("guest must export 'memory'"));
                    };
                    let alloc: TypedFunc<u32, u32> = caller
                        .get_export("inviscid_alloc")
                        .and_then(|e| e.into_func())
                        .ok_or_else(|| wasmtime::Error::msg("guest must export 'inviscid_alloc'"))?
                        .typed(&caller)?;

                    let raw_req =
                        read_guest_bytes(&memory, &caller, req_ptr, req_len, MAX_HOST_CALL_REQ_BYTES)
                            .map_err(|e| wasmtime::Error::msg(format!("{e:#}")))?;
                    let req_json: serde_json::Value = serde_json::from_slice(&raw_req)
                        .map_err(|e| wasmtime::Error::msg(format!("invalid host_call JSON: {e}")))?;

                    caller.data_mut().in_host_call = true;
                    let outcome = caller.data_mut().handler.handle_host_call(req_json);
                    caller.data_mut().in_host_call = false;

                    let envelope = match outcome {
                        Ok(data) => serde_json::json!({ "ok": true, "data": data }),
                        Err(err) => serde_json::json!({ "ok": false, "error": format!("{err:#}") }),
                    };
                    let resp_bytes = serde_json::to_vec(&envelope).map_err(|e| {
                        wasmtime::Error::msg(format!("failed to serialize host_call response: {e}"))
                    })?;
                    if resp_bytes.len() > MAX_HOST_CALL_RESP_BYTES {
                        return Err(wasmtime::Error::msg(format!(
                            "host_call response ({} bytes) exceeds limit ({MAX_HOST_CALL_RESP_BYTES})",
                            resp_bytes.len()
                        )));
                    }

                    let (resp_ptr, resp_len) =
                        write_guest_bytes(&memory, &mut caller, &alloc, &resp_bytes)
                            .map_err(|e| wasmtime::Error::msg(format!("{e:#}")))?;
                    Ok(pack_ptr_len(resp_ptr, resp_len))
                },
            )
            .map_err(|e| anyhow!("{e}"))
            .context("Failed to register inviscid::host_call")?;

        let _epoch_lease = self.acquire_epoch_lease();

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| {
                format!(
                    "Failed to instantiate protocol_v1 plugin '{}'",
                    wasm_path.display()
                )
            })?;

        if let Ok(init_fn) = instance.get_typed_func::<(), ()>(&mut store, "_initialize") {
            init_fn
                .call(&mut store, ())
                .map_err(|e| anyhow!("{e}"))
                .with_context(|| {
                    format!(
                        "protocol_v1 plugin '{}' failed in '_initialize()'",
                        wasm_path.display()
                    )
                })?;
        }

        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| anyhow!("protocol_v1 plugin must export 'memory'"))?;
        let alloc = instance
            .get_typed_func::<u32, u32>(&mut store, "inviscid_alloc")
            .map_err(|e| anyhow!("{e}"))
            .context("protocol_v1 plugin must export 'inviscid_alloc(u32) -> u32'")?;
        let dealloc = instance
            .get_typed_func::<(u32, u32), ()>(&mut store, "inviscid_dealloc")
            .map_err(|e| anyhow!("{e}"))
            .context("protocol_v1 plugin must export 'inviscid_dealloc(u32, u32)'")?;
        let invoke = instance
            .get_typed_func::<(u32, u32), u64>(&mut store, "inviscid_invoke")
            .map_err(|e| anyhow!("{e}"))
            .context("protocol_v1 plugin must export 'inviscid_invoke(u32, u32) -> u64'")?;

        let (req_ptr, req_len) = write_guest_bytes(&memory, &mut store, &alloc, &req_bytes)?;
        let invoke_res = invoke.call(&mut store, (req_ptr, req_len));
        let _ = dealloc.call(&mut store, (req_ptr, req_len));

        let packed = match invoke_res {
            Ok(v) => v,
            Err(err) => {
                drop(store);
                let stderr = stderr_pipe.contents();
                let stderr_text = String::from_utf8_lossy(&stderr);
                let suffix = if stderr_text.trim().is_empty() {
                    String::new()
                } else {
                    format!("\nstderr:\n{}", stderr_text.trim())
                };
                return Err(anyhow!(
                    "protocol_v1 plugin '{}' trapped: {err:#}{suffix}",
                    wasm_path.display()
                ));
            }
        };

        let (resp_ptr, resp_len) = unpack_ptr_len(packed);
        let resp_bytes = read_guest_bytes(
            &memory,
            &store,
            resp_ptr,
            resp_len,
            MAX_PROTOCOL_PAYLOAD_BYTES,
        )
        .context("Failed to read protocol_v1 response")?;
        let _ = dealloc.call(&mut store, (resp_ptr, resp_len));

        drop(store);
        let stderr = stderr_pipe.contents().to_vec();
        let response: serde_json::Value =
            serde_json::from_slice(&resp_bytes).context("Guest returned invalid JSON response")?;

        Ok(ProtocolInvokeResult { response, stderr })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EchoHostHandler {
        calls: usize,
    }

    impl ProtocolHostHandler for EchoHostHandler {
        fn handle_host_call(&mut self, request: serde_json::Value) -> Result<serde_json::Value> {
            self.calls += 1;
            let op = request["op"].as_str().unwrap_or("");
            if op == "ping" {
                Ok(serde_json::json!({ "reply": "pong", "n": self.calls }))
            } else {
                bail!("unsupported op: {op}")
            }
        }
    }

    fn write_wat(dir: &Path, name: &str, source: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, wat::parse_str(source).unwrap()).unwrap();
        path
    }

    #[test]
    fn protocol_v1_roundtrips_bidirectional_host_call() {
        let dir = tempfile::tempdir().unwrap();
        // Simple bump allocator + inviscid_invoke that calls host_call({"op":"ping"}) and
        // returns the host's response envelope unchanged.
        let wasm_path = write_wat(
            dir.path(),
            "proto.wasm",
            r#"
            (module
                (import "inviscid" "host_call"
                    (func $host_call (param i32 i32) (result i64)))
                (memory (export "memory") 1)
                (global $bump (mut i32) (i32.const 1024))
                (data (i32.const 0) "{\"op\":\"ping\"}")

                (func (export "inviscid_alloc") (param $len i32) (result i32)
                    (local $ptr i32)
                    (local.set $ptr (global.get $bump))
                    (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
                    (local.get $ptr)
                )
                (func (export "inviscid_dealloc") (param i32 i32))
                (func (export "inviscid_invoke") (param $req_ptr i32) (param $req_len i32) (result i64)
                    (call $host_call (i32.const 0) (i32.const 13))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let result = runtime
            .invoke_protocol_v1(
                &wasm_path,
                &serde_json::json!({"api_version": 1, "kind": "command"}),
                &SandboxLimits::default(),
                None,
                Box::new(EchoHostHandler { calls: 0 }),
            )
            .unwrap();

        assert_eq!(result.response["ok"], true);
        assert_eq!(result.response["data"]["reply"], "pong");
        assert_eq!(result.response["data"]["n"], 1);
    }

    #[test]
    fn protocol_v1_rejects_out_of_bounds_return_pointer() {
        let dir = tempfile::tempdir().unwrap();
        let wasm_path = write_wat(
            dir.path(),
            "oob.wasm",
            r#"
            (module
                (memory (export "memory") 1)
                (func (export "inviscid_alloc") (param i32) (result i32) (i32.const 0))
                (func (export "inviscid_dealloc") (param i32 i32))
                (func (export "inviscid_invoke") (param i32 i32) (result i64)
                    ;; ptr = 65530, len = 100 -> past 64 KiB memory
                    (i64.or (i64.shl (i64.const 65530) (i64.const 32)) (i64.const 100))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let err = runtime
            .invoke_protocol_v1(
                &wasm_path,
                &serde_json::json!({}),
                &SandboxLimits::default(),
                None,
                Box::new(EchoHostHandler { calls: 0 }),
            )
            .unwrap_err();
        assert!(format!("{err:#}").contains("out of bounds"), "got: {err:#}");
    }

    #[test]
    fn protocol_v1_rejects_reentrant_host_call() {
        let dir = tempfile::tempdir().unwrap();
        // inviscid_alloc re-enters host_call when host tries to allocate response buffer.
        let wasm_path = write_wat(
            dir.path(),
            "reentrant.wasm",
            r#"
            (module
                (import "inviscid" "host_call"
                    (func $host_call (param i32 i32) (result i64)))
                (memory (export "memory") 1)
                (global $entered (mut i32) (i32.const 0))
                (data (i32.const 0) "{\"op\":\"ping\"}")

                (func (export "inviscid_alloc") (param $len i32) (result i32)
                    (if (i32.eq (global.get $entered) (i32.const 1))
                        (then
                            (drop (call $host_call (i32.const 0) (i32.const 13)))))
                    (i32.const 1024)
                )
                (func (export "inviscid_dealloc") (param i32 i32))
                (func (export "inviscid_invoke") (param i32 i32) (result i64)
                    (global.set $entered (i32.const 1))
                    (call $host_call (i32.const 0) (i32.const 13))
                )
            )
            "#,
        );

        let runtime = PluginRuntime::new_with_cache_dir(None).unwrap();
        let err = runtime
            .invoke_protocol_v1(
                &wasm_path,
                &serde_json::json!({}),
                &SandboxLimits::default(),
                None,
                Box::new(EchoHostHandler { calls: 0 }),
            )
            .unwrap_err();
        assert!(format!("{err:#}").contains("reentrant"), "got: {err:#}");
    }
}
