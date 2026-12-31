# Wasmtime Patches

This directory contains a reproducible source pin and patch series for `wasmtime-internal-cranelift` `48.0.3` used by Inviscid.

`prepare.py` verifies and materializes the patched crate under `vendor/wasmtime-internal-cranelift`. Cargo uses that package root through `[patch.crates-io]`.

## 1. Quick Start

### Prerequisites

- Python 3.11+
- Git
- Standard Inviscid build toolchain (Rust 1.99+)

### Bootstrap & Build

Run the preparation script from the workspace root before your initial build or whenever the patch changes:

```sh
python patches/wasmtime/prepare.py
```

### Offline / Air-Gapped Environments

```sh
python patches/wasmtime/prepare.py --offline
```

### Self-Test Preparation Tool

```sh
python -m unittest discover -s patches/wasmtime -p test_prepare.py
```

## 2. Patch Details

### `sparse-wasm-entities.patch`

Official GHC-compiled `pandoc.wasm` (3.15, 64.3 MB) contains **745,593 defined functions**. Many tiny stubs directly call RTS helpers located near the end of the function index space (`DefinedFuncIndex` ~720,000–745,000).

In `wasmtime-internal-cranelift 48.0.3` (`src/func_environ.rs`), `FuncEnvironment::new` allocates a fresh `WasmEntities::default()` per compiled function. Its `sig_refs`, `defined_func_refs`, and `imported_func_refs` fields use dense `SecondaryMap` vectors, so referencing a callee near `#743,969` resizes `defined_func_refs` to ~3 MB of `PackedOption::none()` per function and drops it immediately. Across 745,593 functions that causes **~2.2 TB** of allocation/zeroing churn (~3,476 CPU-seconds and >4 GB RAM even under `OptLevel::None`).

Switching those three module-wide sparse maps in `WasmEntities` to `cranelift_codegen::FxHashMap` (while keeping dense `memories` and `tables` as `SecondaryMap`) eliminates the O(N²) per-function allocation with no extra crate dependencies. Lookups use `.get(&key)` followed by `.insert(key, val.clone())` rather than `Entry::or_insert_with` because `make_defined_func_ref` re-borrows `self` to populate `sig_refs`.

## 3. Upstream Strategy

Retire this patch and remove the `wasmtime-internal-cranelift` override from `Cargo.toml` and CI once an upgraded Wasmtime release switches `WasmEntities::{sig_refs, defined_func_refs, imported_func_refs}` to a sparse map or reuses them across functions without per-function dense allocation.
