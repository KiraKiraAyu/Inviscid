# Changelog

All notable changes to Inviscid will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/),
and this project adheres to [Semantic Versioning](https://semver.org/).

## [0.1.2] - 2026-12-10

### Added

- Support inline image mixed-flow layout in Live Preview, including syntax disclosure rendering, table cell integration, selection, and hit testing.
- Added editor rounded corner appearance settings (canvas and undocked edge rounding) and removed outer margins on undocked editor edges.

### Changed

- Polished the editor overlay scrollbar: inset thumb positioning behind rounded canvas corners, aligned click and drag hit testing, subtle neutral brightness changes on hover/drag without widening, and hover cursor feedback.
- Streamed large GIF frames on demand with supersampled downsampling to reduce memory usage during animation playback.

### Fixed

- Fixed bounded image cache eviction during painting by deferring eviction until the end of the frame, and cleared reused GIF frame scratch buffers before decoding.
- Fixed inline Markdown parsing to follow CommonMark balanced-bracket and delimiter-stack rules.
- Fixed inline math shaping, line wrapping, and hit testing by modeling inline math expressions as atomic inline objects.
- Fixed undo history for IME composition so each composition session is grouped into a single undo step.
- Fixed `Select All` unexpectedly scrolling the editor viewport.
- Fixed mixed-font line baseline alignment across platforms by anchoring line baselines to the primary font.
- Fixed macOS title bar traffic light positioning.
- Unified `Check for Updates` localization strings across locales.

## [0.1.1] - 2026-12-03

### Added

- Support opening standalone Markdown files directly without opening a workspace folder, with an **Open Containing Folder as Workspace** action in the tab and editor context menu.
- CommonMark backslash escape support in Live Preview and HTML export, including escaped pipes (`\|`) inside table cells ([#4](https://github.com/KiraKiraAyu/Inviscid/issues/4)).

### Fixed

- Fixed opening `.md` files from macOS Finder / "Open With" not opening the target file ([#1](https://github.com/KiraKiraAyu/Inviscid/issues/1)).
- Fixed IME candidate window positioning when typing inside Markdown tables ([#2](https://github.com/KiraKiraAyu/Inviscid/issues/2)).
- Fixed viewport flicker and unexpected scroll jumps when clicking into or editing inside tall wrapped blocks and long tables ([#2](https://github.com/KiraKiraAyu/Inviscid/issues/2)).
- Fixed blockquote rendering, navigation, and editing for bare `>` and spaced `> ` blank separator lines: continuous blockquotes no longer break apart, arrow navigation no longer expands phantom blank lines, `Enter` continues paragraphs inside the quote, and `Backspace` removes inner formatting and quote layers one level at a time ([#3](https://github.com/KiraKiraAyu/Inviscid/issues/3)).
- Fixed cursor visibility and blinking issues when refocusing the editor or loading background tabs.
- Fixed newly opened tabs occasionally rendering Mermaid diagrams with the wrong light/dark theme.

## [0.1.0] - 2026-12-01

Initial public release of Inviscid.
