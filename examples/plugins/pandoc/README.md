# Pandoc Plugin for Inviscid

This example manifest wires the official WASI build of **Pandoc** (`pandoc.wasm`, Pandoc 3.10.2+) into Inviscid as a local `wasi_command` plugin.

## Setup

1. Download `pandoc.wasm` from the official Pandoc releases page (`jgm/pandoc` GitHub Releases, version 3.10.2 or newer for standard Wasmtime exception handling compatibility).
2. Create the platform plugin directory and copy both `plugin.toml` and `pandoc.wasm` into it:
   - **Windows**: `%LOCALAPPDATA%\inviscid\plugins\pandoc\`
   - **macOS**: `~/Library/Application Support/inviscid/plugins/pandoc/`
   - **Linux**: `~/.local/share/inviscid/plugins/pandoc/`
   - Or override the root directory with the `INVISCID_PLUGINS_DIR` environment variable.
3. In Inviscid, open **Inviscid → Reload Plugins** (or restart Inviscid).
4. The new formats (**Export as Word (.docx)...**, **EPUB**, **LaTeX**, **OpenDocument**, **PowerPoint**, **Rich Text**) appear directly in the **File** menu beneath HTML and PDF.

## Notes

- **Lazy compilation**: `pandoc.wasm` is never compiled at startup; the first export compiles it into `%LOCALAPPDATA%\inviscid\plugins-cache\` (or platform cache dir) and reuses the cached artifact on subsequent exports.
- **Mermaid diagrams**: Exporters configured with `preprocess_mermaid = "png"` automatically render fenced ` ```mermaid ` blocks into PNG images inside the isolated `/work/.inviscid_mermaid/` staging directory before invoking Pandoc.
- **Relative images & collocated bundles**: With `doc_dir_read = true`, Inviscid mounts only the active document's parent directory (which is the bundle directory in collocated mode) read-only at `/doc`.
- **Custom Word template**: Place `reference.docx` inside the plugin directory (which is mounted read-only at `/plugin` when `plugin_dir_read = true`) and add `"--reference-doc=/plugin/reference.docx"` to `args` (or bind it through `[plugins.settings.pandoc]`).

## Configuration (`config.toml`)

```toml
[plugins]
enabled = true
disabled = []
extra_dirs = []

[plugins.settings.pandoc]
# Accessible in manifest args via ${setting.<key>}
reference_doc = "/plugin/reference.docx"
```

## Writing Custom `protocol_v1` Plugins

Plugins targeting custom commands, structured exports, and future extension points can declare `runtime = "protocol_v1"` and export:

- `memory`
- `inviscid_alloc(len: u32) -> u32`
- `inviscid_dealloc(ptr: u32, len: u32)`
- `inviscid_invoke(req_ptr: u32, req_len: u32) -> u64` (returns `(resp_ptr << 32) | resp_len`)
- Optional `_initialize()` (for WASI Preview 1 modules)

Guests may optionally import `"inviscid"::"host_call"(req_ptr: u32, req_len: u32) -> u64` to invoke permission-gated host APIs (`log`, `notify`, `read_doc_asset`).
