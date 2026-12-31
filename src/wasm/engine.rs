use anyhow::{Context, Result, anyhow, bail};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use crate::config::AppConfig;
use crate::sync::{Condvar, Mutex};

pub(super) const TREE_SITTER_MAX_MEMORY_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB
pub(super) const TREE_SITTER_DISK_CACHE_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB
const PLUGIN_DISK_CACHE_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
const MAX_PLUGIN_WASM_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
const MODULE_CACHE_CAPACITY: usize = 4;

const EPOCH_TICK_MS: u64 = 50;

const MIN_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_MEMORY_BYTES: usize = 256 * 1024 * 1024;
const MAX_MEMORY_BYTES: usize = 1024 * 1024 * 1024;
const DEFAULT_TABLE_ELEMENTS: usize = 2_000_000;
const DEFAULT_INSTANCES: usize = 16;
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_TIMEOUT_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EngineProfile {
    TreeSitter,
    Plugin,
}

/// Builds a Wasmtime `Engine` configured for the requested sandbox profile.
pub(super) fn build_engine(
    profile: EngineProfile,
    cache: Option<&wasmtime::Cache>,
) -> Result<wasmtime::Engine> {
    let mut wt_config = wasmtime::Config::new();
    wt_config.wasm_simd(true);
    wt_config.wasm_bulk_memory(true);
    // Single-pass regalloc keeps cold-compile peak memory and compile latency bounded while
    // keeping fast compile times for both Tree-sitter lex tables and heavy WASI tools.
    wt_config.cranelift_regalloc_algorithm(wasmtime::RegallocAlgorithm::SinglePass);

    match profile {
        EngineProfile::TreeSitter => {
            wt_config.cranelift_opt_level(wasmtime::OptLevel::Speed);
            wt_config.memory_reservation(TREE_SITTER_MAX_MEMORY_BYTES);
            // Enforce the 128 MiB reservation as a hard linear memory cap rather than only
            // reserving virtual address space.
            wt_config.memory_may_move(false);
        }
        EngineProfile::Plugin => {
            // GHC-compiled Pandoc WASM contains 745k+ functions and relies on WebAssembly Exception
            // Handling; OptLevel::None without address maps keeps cold compile practical.
            wt_config.cranelift_opt_level(wasmtime::OptLevel::None);
            wt_config.generate_address_map(false);
            wt_config.wasm_exceptions(true);
            wt_config.epoch_interruption(true);
        }
    }

    wt_config.cache(cache.cloned());
    wasmtime::Engine::new(&wt_config).map_err(|e| anyhow!("{e}"))
}

pub(super) fn init_disk_cache(dir: &Path, soft_limit_bytes: u64) -> Option<wasmtime::Cache> {
    if let Err(err) = std::fs::create_dir_all(dir) {
        crate::notifications::warn(
            "wasm",
            format!(
                "Failed to create wasmtime cache directory {:?}: {}",
                dir, err
            ),
        );
        return None;
    }
    let mut cache_cfg = wasmtime::CacheConfig::new();
    cache_cfg.with_directory(dir);
    cache_cfg.with_files_total_size_soft_limit(soft_limit_bytes);
    match wasmtime::Cache::new(cache_cfg) {
        Ok(cache) => Some(cache),
        Err(err) => {
            crate::notifications::warn(
                "wasm",
                format!(
                    "Failed to initialize wasmtime disk cache at {:?}: {}",
                    dir, err
                ),
            );
            None
        }
    }
}

/// Resource and timeout limits enforced per plugin execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxLimits {
    pub memory_bytes: usize,
    pub table_elements: usize,
    pub instances: usize,
    pub timeout: Duration,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            memory_bytes: DEFAULT_MEMORY_BYTES,
            table_elements: DEFAULT_TABLE_ELEMENTS,
            instances: DEFAULT_INSTANCES,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

impl SandboxLimits {
    pub fn from_manifest(memory_mb: Option<u32>, timeout_secs: Option<u32>) -> Self {
        let memory_bytes = memory_mb
            .map(|mb| (mb as usize).saturating_mul(1024 * 1024))
            .unwrap_or(DEFAULT_MEMORY_BYTES)
            .clamp(MIN_MEMORY_BYTES, MAX_MEMORY_BYTES);
        let timeout = Duration::from_secs(
            timeout_secs
                .map(u64::from)
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(1, MAX_TIMEOUT_SECS),
        );
        Self {
            memory_bytes,
            table_elements: DEFAULT_TABLE_ELEMENTS,
            instances: DEFAULT_INSTANCES,
            timeout,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_millis(EPOCH_TICK_MS));
        self
    }

    pub fn with_memory_bytes(mut self, memory_bytes: usize) -> Self {
        self.memory_bytes = memory_bytes.clamp(64 * 1024, MAX_MEMORY_BYTES);
        self
    }

    pub(super) fn to_store_limits(self) -> wasmtime::StoreLimits {
        wasmtime::StoreLimitsBuilder::new()
            .memory_size(self.memory_bytes)
            .table_elements(self.table_elements)
            .instances(self.instances)
            .trap_on_grow_failure(false)
            .build()
    }

    pub(super) fn timeout_ticks(self) -> u64 {
        let tick_ms = u128::from(EPOCH_TICK_MS);
        let ticks = self.timeout.as_millis().div_ceil(tick_ms).max(1);
        u64::try_from(ticks).unwrap_or(u64::MAX)
    }
}

pub(super) fn configure_store_deadline<T: 'static>(
    store: &mut wasmtime::Store<T>,
    limits: &SandboxLimits,
    cancel: Option<Arc<AtomicBool>>,
) {
    let max_ticks = limits.timeout_ticks();
    let timeout = limits.timeout;
    let mut elapsed_ticks: u64 = 0;

    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |_store_ctx| {
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(wasmtime::Error::msg("Plugin execution cancelled"));
        }
        elapsed_ticks = elapsed_ticks.saturating_add(1);
        if elapsed_ticks >= max_ticks {
            return Err(wasmtime::Error::msg(format!(
                "Plugin execution timed out after {:.1}s",
                timeout.as_secs_f32()
            )));
        }
        Ok(wasmtime::UpdateDeadline::Continue(1))
    });
}

struct EpochClockInner {
    active_runs: usize,
    shutdown: bool,
}

struct EpochClock {
    engine: wasmtime::Engine,
    state: Arc<(Mutex<EpochClockInner>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl EpochClock {
    fn new(engine: wasmtime::Engine) -> Self {
        Self {
            engine,
            state: Arc::new((
                Mutex::new(EpochClockInner {
                    active_runs: 0,
                    shutdown: false,
                }),
                Condvar::new(),
            )),
            thread: Mutex::new(None),
        }
    }

    fn ensure_thread_started(&self) {
        let mut handle_guard = self.thread.lock();
        if handle_guard.is_some() {
            return;
        }
        let state = self.state.clone();
        let engine = self.engine.clone();
        let spawned = std::thread::Builder::new()
            .name("inviscid-wasm-epoch".to_string())
            .spawn(move || {
                let (lock, cvar) = &*state;
                let mut guard = lock.lock();
                loop {
                    if guard.shutdown {
                        break;
                    }
                    if guard.active_runs == 0 {
                        cvar.wait(&mut guard);
                        continue;
                    }
                    let _ = cvar.wait_for(&mut guard, Duration::from_millis(EPOCH_TICK_MS));
                    if guard.shutdown {
                        break;
                    }
                    if guard.active_runs > 0 {
                        engine.increment_epoch();
                    }
                }
            });
        match spawned {
            Ok(handle) => *handle_guard = Some(handle),
            Err(err) => {
                crate::notifications::warn(
                    "wasm",
                    format!("Failed to spawn WASM epoch clock thread: {err}"),
                );
            }
        }
    }

    fn acquire_lease(&self) -> EpochLease<'_> {
        self.ensure_thread_started();
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock();
        guard.active_runs = guard.active_runs.saturating_add(1);
        cvar.notify_one();
        EpochLease { clock: self }
    }
}

impl Drop for EpochClock {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock();
            guard.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.lock().take() {
            let _ = handle.join();
        }
    }
}

pub(super) struct EpochLease<'a> {
    clock: &'a EpochClock,
}

impl Drop for EpochLease<'_> {
    fn drop(&mut self) {
        let (lock, _) = &*self.clock.state;
        let mut guard = lock.lock();
        guard.active_runs = guard.active_runs.saturating_sub(1);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ModuleCacheKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Default)]
struct ModuleLruCache {
    entries: HashMap<ModuleCacheKey, wasmtime::Module>,
    order: VecDeque<ModuleCacheKey>,
}

impl ModuleLruCache {
    fn get(&mut self, key: &ModuleCacheKey) -> Option<wasmtime::Module> {
        let module = self.entries.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
        Some(module)
    }

    fn insert(&mut self, key: ModuleCacheKey, module: wasmtime::Module) {
        self.order.retain(|k| k != &key);
        self.entries.insert(key.clone(), module);
        self.order.push_back(key);
        while self.order.len() > MODULE_CACHE_CAPACITY {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

/// Shared runtime host for general WASM plugins (`wasi_command` and `protocol_v1`).
///
/// Uses an ephemeral compile `Engine` backed by Wasmtime's disk cache so Cranelift scratch buffers
/// are returned to the OS immediately after compilation, while keeping a bounded LRU cache of
/// loaded `Module` handles for fast repeated invocations.
pub struct PluginRuntime {
    pub(super) runtime_engine: wasmtime::Engine,
    cache: Option<wasmtime::Cache>,
    compile_lock: Mutex<()>,
    epoch_clock: EpochClock,
    modules: Mutex<ModuleLruCache>,
}

impl PluginRuntime {
    pub fn new_default() -> Result<Self> {
        let cache_dir = if cfg!(test) {
            None
        } else {
            AppConfig::plugins_cache_dir().map(|dir| dir.join(".wasmtime-cache"))
        };
        Self::new_with_cache_dir(cache_dir.as_deref())
    }

    pub fn new_with_cache_dir(cache_dir: Option<&Path>) -> Result<Self> {
        let cache = cache_dir.and_then(|dir| init_disk_cache(dir, PLUGIN_DISK_CACHE_BYTES));
        let runtime_engine = build_engine(EngineProfile::Plugin, cache.as_ref())
            .context("Failed to create Wasmtime plugin runtime engine")?;
        let epoch_clock = EpochClock::new(runtime_engine.clone());
        Ok(Self {
            runtime_engine,
            cache,
            compile_lock: Mutex::new(()),
            epoch_clock,
            modules: Mutex::new(ModuleLruCache::default()),
        })
    }

    pub(super) fn acquire_epoch_lease(&self) -> EpochLease<'_> {
        self.epoch_clock.acquire_lease()
    }

    pub fn clear_module_cache(&self) {
        self.modules.lock().clear();
    }

    fn precompile_to_cache(&self, wasm_bytes: &[u8]) -> Result<()> {
        let Some(cache) = &self.cache else {
            return Ok(());
        };
        let _guard = self.compile_lock.lock();
        let compile_engine = build_engine(EngineProfile::Plugin, Some(cache))
            .context("Failed to create ephemeral plugin compile engine")?;
        let compiled = wasmtime::Module::from_binary(&compile_engine, wasm_bytes)
            .map_err(|e| anyhow!("{e}"))
            .context("Plugin WebAssembly validation or compilation failed")?;
        drop(compiled);
        drop(compile_engine);
        Ok(())
    }

    /// Loads and caches a plugin `.wasm` module from disk, compiling lazily on first use.
    pub fn load_module(&self, wasm_path: &Path) -> Result<wasmtime::Module> {
        let meta = std::fs::metadata(wasm_path)
            .with_context(|| format!("Failed to stat plugin WASM '{}'", wasm_path.display()))?;
        if !meta.is_file() {
            bail!(
                "Plugin WASM '{}' is not a regular file",
                wasm_path.display()
            );
        }
        if meta.len() > MAX_PLUGIN_WASM_BYTES {
            bail!(
                "Plugin WASM '{}' ({} bytes) exceeds maximum allowed size ({} bytes)",
                wasm_path.display(),
                meta.len(),
                MAX_PLUGIN_WASM_BYTES
            );
        }

        let key = ModuleCacheKey {
            path: wasm_path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        if let Some(cached) = self.modules.lock().get(&key) {
            return Ok(cached);
        }

        let wasm_bytes = std::fs::read(wasm_path)
            .with_context(|| format!("Failed to read plugin WASM '{}'", wasm_path.display()))?;
        self.precompile_to_cache(&wasm_bytes)
            .with_context(|| format!("Precompiling plugin WASM '{}'", wasm_path.display()))?;
        let module = wasmtime::Module::from_binary(&self.runtime_engine, &wasm_bytes)
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| format!("Failed to load plugin WASM '{}'", wasm_path.display()))?;
        self.modules.lock().insert(key, module.clone());
        Ok(module)
    }
}
