<p align="center">
    <img src="./assets/images/Inviscid.svg" alt="Inviscid logo" width="128" height="128">
</p>

<h1 align="center">Inviscid</h1>

<p align="center">
    <strong>Small, Powerful and High-Performance Markdown editor made with Rust GPUI.</strong>
</p>

<p align="center">
    <a href="./README.md">English</a> | 简体中文
</p>

![Screenshot](docs/assets/screenshot.png)

## 特性

- 应用体积经过深度优化，轻量小巧，无 Electron 或 WebView 运行时开销
- 支持所见即所得（即时渲染）与源码模式及快捷键切换
- 性能强大，支持多达数千万行级别的超大文档快速加载与流畅编辑
- 支持 LaTeX 公式与 Mermaid 图表渲染
- 动态加载语言语法包，可扩展至支持上百种语言代码块语法高亮
- 针对 CJK（中/日/韩）输入法兼容与中英混排做了专门优化
- 内置多套浅/深颜色主题，支持自定义颜色主题
- 支持导出 PDF / HTML
- 支持同置模式：将包含 `index.md` 及其关联资源的目录直接视为一篇独立文档

## 安装与构建

### 预编译发行包

前往 [GitHub Releases](https://github.com/KiraKiraAyu/Inviscid/releases) 下载适用于 **Windows**、**macOS** 和 **Linux** 的预编译版本。

### 从源码构建

#### 环境要求

- **Rust**：1.99+（Rust 2024 Edition）
- **平台依赖**：
  - **Windows**：Windows 10/11 SDK（通过 `blade-graphics` 调用 DirectX / Vulkan）
  - **macOS**：Xcode Command Line Tools
  - **Linux**：Vulkan Loader、X11/Wayland 开发头文件及 `pkg-config`

#### 编译与运行

```bash
# 首次检出或补丁更新后，准备本地 GPUI 依赖
python patches/gpui/prepare.py

# 以 Release 模式编译并运行
cargo run --release

# 运行单元与集成测试
cargo test
```

## 配置文件与自定义主题

| 文件 / 目录         | 用途                          | 默认路径（Windows）                  | 默认路径（macOS / Linux）            |
| :------------------ | :---------------------------- | :----------------------------------- | :----------------------------------- |
| `config.toml`       | 用户偏好设置与自定义快捷键    | `%APPDATA%\inviscid\config.toml`     | `~/.config/inviscid/config.toml`     |
| `state.toml`        | 已打开标签页与最近工作区历史  | `%LOCALAPPDATA%\inviscid\state.toml` | `~/.local/share/inviscid/state.toml` |
| `themes/*.toml`     | 用户自定义主题                | `%APPDATA%\inviscid\themes\`         | `~/.config/inviscid/themes/`         |
| `grammars/`（缓存） | 从 CDN 下载的语法包与高亮查询 | `%LOCALAPPDATA%\inviscid\grammars\`  | `~/.local/share/inviscid/grammars/`  |

### 自定义主题

将 `.toml` 文件放入 `themes/` 目录即可在启动时注册新主题或覆盖同名内置主题。未显式指定的颜色字段会自动回退继承自默认基准调色板（`Catppuccin Mocha`）：

```toml
name = "My Custom Theme"

[colors]
bg_primary = "#1a1b26"
bg_secondary = "#16161e"
text_primary = "#c0caf5"
accent = "#7aa2f7"
```

## 开源协议

本项目采用 [GNU General Public License v3.0（GPL-3.0）](LICENSE) 开源协议。
