# GPUI Patches

This directory contains reproducible source pins and an ordered patch series for the GPUI `0.3.0` crates used by Inviscid.

`prepare.py` verifies and materializes five locally patched GPUI 0.3.0 crates under `vendor`. Cargo uses those package roots through `[patch.crates-io]`.

## 1. Quick Start

### Prerequisites

- Python 3.11+
- Git
- Standard Inviscid build toolchain (Rust 1.99+)

### Bootstrap & Build

Run the preparation script from the workspace root before your initial build or whenever the patch changes:

```sh
# Fetch and verify the pinned GPUI 0.3.0 crates, then apply the local patches
python patches/gpui/prepare.py

# Build and run Inviscid
cargo run --release
```

### Offline / Air-Gapped Environments

If the `.crate` archive is already present in Cargo's local cache or network access is restricted:

```sh
# Reuse verified archives from Cargo's cache without internet access
python patches/gpui/prepare.py --offline

# Or supply an explicit archive path for the gpui crate
python patches/gpui/prepare.py --archive /path/to/gpui-0.3.0.crate
```

### Self-Test Preparation Tool

```sh
python -m unittest discover -s patches/gpui -p test_prepare.py
```

## 2. Renderer Upload Change

The original performance issue occurred in GPUI 0.2.2. In text-intensive documents spanning multiple font atlas textures, its DirectX 11 renderer re-mapped the dynamic instance buffer for every primitive draw batch.

A single preview frame often triggered **~150 D3D11 `Map()` / `Unmap()` calls**. The driver synchronization overhead dominated frame submission time, creating noticeable micro-stutter and high P99 frame times during continuous scrolling.

## 3. Architecture & Patch Details

GPUI 0.3.0 split its platform backends and renderers into separate crates. Each patch now uses the path relative to its pinned crate.

The pinned GPUI source uses `std::mem::DropGuard`, which is stable starting with Rust 1.100. The preparer supplies an equivalent local guard so the project continues to build with its declared Rust 1.99 minimum. It also applies the string-prefix compatibility adjustment required by Rust 1.99 in `gpui-macros`.

The upload optimization and measurements below are historical results for the 0.2.2 patch set. The 0.3.0 series no longer carries `windows-frame-upload.patch`.

## 4. Benchmark & Validation

The measurements were collected on Windows on 2026-11-08, comparing upstream GPUI 0.2.2 with patched GPUI 0.2.2 under identical workloads. They are historical results and do not measure GPUI 0.3.0.

### Submission Latency & Resource Utilization

| Metric                           | Upstream GPUI | Patched GPUI  | Delta      |
| :------------------------------- | :------------ | :------------ | :--------- |
| **D3D11 Buffer Maps / Frame**    | 149           | **3**         | **-98.0%** |
| **Anchor Scroll Submission P99** | 1.857 ms      | **0.142 ms**  | **-92.3%** |
| **Wheel Scroll Submission P99**  | 2.626 ms      | **0.811 ms**  | **-69.1%** |
| **Peak Working Set (Anchor)**    | 293.8 MiB     | **189.0 MiB** | **-35.7%** |
| **Peak Working Set (Wheel)**     | 341.4 MiB     | **224.6 MiB** | **-34.2%** |

> **Note on P95 latency**: Wheel scroll P95 increased slightly from 0.317 ms to 0.586 ms due to initial cold-cache SRV creation, which stabilizes once the view cache warms up.

### Historical Correctness & Test Suite

- **Pixel Equivalence**: Byte-for-byte identical BGRA frame buffer outputs across 8 distinct layout tests (Source Mode, Live Preview, CJK typography, styled headings, emoji, math rendering).
- **Inviscid Test Suite**: All 572 application unit and integration tests passed on the 0.2.2 patch set.

## 5. IME Key Ownership

`windows-ime-input.patch` applies to `gpui_platform_windows` and fixes the Windows input boundary independently of the renderer.
The Windows message loop can deliver `VK_PROCESSKEY` after the IME has cleared or committed its preedit.
For example, cancelling the final preedit letter with Backspace can also delete committed text.

The patch routes processed keys to `TranslateMessage` before decoding application actions,
with the original message unchanged and without holding a window-state borrow during translation.
It also prevents processed keys from becoming application KeyUp/system-key events. Active
compositions retain the existing platform ownership behavior. No editor clock, timeout, or
pending swallow token is involved, so the next independent key is handled normally.

The Win32 contract is documented in [ImmGetVirtualKey](https://learn.microsoft.com/en-us/windows/win32/api/imm/nf-imm-immgetvirtualkey)
and [WM_KEYDOWN](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-keydown).

Four platform regression tests cover processed keys after cancellation/commit, active
composition editing/navigation, and the next independent key. Application tests cover both
cancellation APIs, explicit/fallback UTF-16 ranges, CJK/emoji, and normal Backspace after cancellation.
These tests simulate the input contract and do not replace a manual Rime session.

## 6. Text Baseline & Image Cache Prepaint

- `windows-text-baseline.patch`: Keeps DirectWrite line metrics anchored to the requested font. The Apple platform already contains the CoreText behavior on GPUI 0.3.0. `linux-text-baseline.patch` adjusts the shared cosmic-text line layout in `gpui_renderer_wgpu`, including both the paragraph-separator and ordinary text paths. The preparation script applies these crate-relative diffs directly to the pinned archive and stops if any diff no longer applies.
- `image-cache-prepaint.patch`: Propagates `window.with_image_cache(...)` across prepaint in `ImageCacheElement::prepaint` (`gpui/src/elements/image_cache.rs`) so virtualized elements route image loads through the scoped `ImageCache` (upstream GPUI 0.3.0 already propagates the cache in `Div::prepaint`).
- `windows-clipboard-image.patch`: Adds `CF_DIB`/`CF_DIBV5` bitmap decoding and deterministic clipboard format priority in `gpui_platform_windows/src/clipboard.rs`. GPUI 0.3.0 exposes `CF_HDROP` paths as `ClipboardEntry::ExternalPaths`; the app filters these for supported image files and retains the `gpui:file_paths` metadata path for compatibility.
- `inline-atomic-objects.patch`: Adds `InlineAtom` and `WindowTextSystem::shape_text_with_atoms` (`gpui/src/text_system.rs`, `gpui/src/text_system/line_layout.rs`, `gpui/src/text_system/line.rs`) to reserve exact horizontal advances for atomic inline elements during shaping, wrapping, hit-testing, and painting.
- `inline-hard-breaks.patch`: Treats the zero-width U+2028 atom used for Markdown `<br>` as a mandatory wrap boundary. A source line remains one `WrappedLine` for painting and hit-testing, including in table cells.
- `text-align-and-row-heights.patch`: Adds `WrappedLine::paint_with_row_heights` and `paint_background_with_row_heights` for per-visual-row heights, fixes wrapped/aligned background, underline, and strikethrough row origins and end coordinates, and clamps horizontal alignment slack in `aligned_origin_x` to match clipped quad layout.

The Linux platform crate pins `zed-xim 0.3.0`, which Cargo cannot resolve from the crates.io index. `linux-xim.patch` selects the published `zed-xim 0.4.0-zed` release. Linux builds enable X11 and Wayland, and `font-kit` remains enabled for Apple builds.

## 7. Maintenance & Upstream Strategy

- **Single Source of Truth**: Never edit generated `vendor` packages manually. `prepare.py` verifies each crate archive, checks every ordered patch with `git apply --check`, then records source and patch hashes in `.inviscid-patch.json`. It refuses to overwrite modified or unmanaged directories. Update the tracked patch, then regenerate the packages.
- **Patch Status**: Patches are plain crate-relative unified diffs. Windows input, Windows text metrics, and Linux WGPU text metrics have separate patch files.
- **Upstream Strategy**: Retire each remaining patch when the pinned upstream release contains an equivalent fix. Remove the preparation tooling and Cargo overrides when no patches remain.
