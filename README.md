<p align="center">
    <img src="./assets/images/Inviscid.svg" alt="Inviscid logo" width="128" height="128">
</p>

<h1 align="center">Inviscid</h1>

<p align="center">
    <strong>Small, Powerful and High-Performance Markdown editor made with Rust GPUI.</strong>
</p>

<p align="center">
    English | <a href="./README.zh-CN.md">简体中文</a>
</p>

![Screenshot](docs/assets/screenshot.png)

## Features

- Deeply optimized binary size — lightweight and compact, with zero Electron or WebView runtime overhead
- WYSIWYG Live Preview and raw Source modes with instant shortcut toggling (`Ctrl+E` / `Cmd+E`)
- High-performance engine for fast loading and smooth editing on massive documents up to tens of millions of lines
- Native LaTeX math and Mermaid diagram rendering
- On-demand Tree-sitter grammar loading, extensible to syntax highlighting for over a hundred languages
- Purpose-built optimizations for CJK (Chinese/Japanese/Korean) IME compatibility and mixed CJK/ASCII typography
- Built-in light and dark themes with custom `.toml` theme support
- Standalone PDF and HTML export
- Optional collocated mode: treat a directory containing `index.md` and its linked assets as a single self-contained document

## Installation

### Prebuilt Binaries

Download prebuilt packages for **Windows**, **macOS**, and **Linux** from [GitHub Releases](https://github.com/KiraKiraAyu/Inviscid/releases).

### Building from Source

#### Prerequisites

- **Rust**: 1.99+ (Rust 2024 Edition)
- **Platform dependencies**:
  - **Windows**: Windows 10/11 SDK (DirectX / Vulkan via `blade-graphics`)
  - **macOS**: Xcode Command Line Tools
  - **Linux**: Vulkan loader, X11/Wayland development headers, and `pkg-config`

#### Build and Run

```bash
# Prepare the local GPUI dependency on a fresh checkout or after patch updates
python patches/gpui/prepare.py

# Run in release mode
cargo run --release

# Run unit and integration tests
cargo test
```

## Configuration

| File / Directory    | Purpose                                 | Default Location (Windows)           | Default Location (macOS / Linux)     |
| :------------------ | :-------------------------------------- | :----------------------------------- | :----------------------------------- |
| `config.toml`       | User preferences & custom keybindings   | `%APPDATA%\inviscid\config.toml`     | `~/.config/inviscid/config.toml`     |
| `state.toml`        | Open tabs & recent workspaces           | `%LOCALAPPDATA%\inviscid\state.toml` | `~/.local/share/inviscid/state.toml` |
| `themes/*.toml`     | Custom user themes                      | `%APPDATA%\inviscid\themes\`         | `~/.config/inviscid/themes/`         |
| `grammars/` (cache) | Grammars & queries fetched from the CDN | `%LOCALAPPDATA%\inviscid\grammars\`  | `~/.local/share/inviscid/grammars/`  |

### Custom Themes

Drop any `.toml` file into the `themes/` directory to register a new theme or override a built-in one at startup. Omitted color fields automatically inherit from the baseline palette (`Catppuccin Mocha`):

```toml
name = "My Custom Theme"

[colors]
bg_primary = "#1a1b26"
bg_secondary = "#16161e"
text_primary = "#c0caf5"
accent = "#7aa2f7"
```

## License

This project is licensed under the [GNU General Public License v3.0 (GPL-3.0)](LICENSE).
