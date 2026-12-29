# Changelog

All notable changes to Inviscid will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/),
and this project adheres to [Semantic Versioning](https://semver.org/).

## [0.1.5] - 2026-12-29

### Added

- Moved application menus (`Inviscid`, `File`, `Edit`, `View`, `Theme`) to the native macOS menu bar with standard macOS items (`Services`, `Hide`, `Hide Others`, `Show All`, and `Window` menu controls), including synced checkmarks and export availability.

### Changed

- Moved the Exit button from "File" to under "Inviscid".
- Removed the in-window hamburger/text menu bar on macOS so the workspace selector sits directly beside the traffic lights in windowed mode, and matched its left and top edge insets (`6px`) in fullscreen mode.
- Changed the default macOS shortcut for `Replace in Document` to `Cmd+Alt+F` (keeping `Ctrl+H` on Windows and Linux) to follow platform conventions and avoid conflicting with the system `Hide` shortcut (`Cmd+H`).
- Renamed the `Editor Width` setting label and its `Full` preset to `Max Width` and `Unlimited` across all locales to match actual behavior.

### Fixed

- Fixed scrolling jitter during the loading of extremely large documents and preserved outline viewport highlight across streaming chunks.
- Fixed excessively high memory when opening extremely large documents.
- Fixed live rendering degrading to raw source code display with no way to recover.
- Fixed macOS Settings window traffic-light buttons not being vertically centered in the titlebar.
- Fixed a Linux `Read`/`Write` `by_ref` ambiguity in the single-instance listener.

## [0.1.4] - 2026-12-24

### Added

- Added a Tab Width setting (`Auto` / `Fixed`) in Appearance preferences.
- Added allowlisted inline HTML parsing and rendering in Live Preview ([#8](https://github.com/KiraKiraAyu/Inviscid/issues/8)), including rendering HTML hard breaks (`<br>`) in prose and table cells as well as previewing and navigating to empty HTML anchors ([#13](https://github.com/KiraKiraAyu/Inviscid/pull/13)).
- Supported in-document anchor links and relative file links ([#7](https://github.com/KiraKiraAyu/Inviscid/issues/7)).
- Supported CJK-friendly emphasis (`*`, `**`) and GFM strikethrough (`~~`) flanking rules per `tats-u/markdown-cjk-friendly`, allowing markers directly adjacent to CJK punctuation (such as `「」`, `（）`, `“”`) and CJK characters to open and close without requiring extra spaces (while preserving standard CommonMark behavior for `_`/`__` and non-CJK text).

### Changed

- Tightened horizontal tab padding and refined minor UI styling.

### Fixed

- Routed external file opens to the already running instance via single-instance IPC instead of spawning duplicate windows.
- Displayed `Inviscid` instead of `inviscid.exe` in Windows Default Apps (Works on next update or re-installation).
- Only showed link cursor and underline styling while holding `Ctrl`/`Cmd`.
- Fixed cursor not automatically displayed when switching content searches.
- Fixed click-to-caret and link hover offsets inside Markdown table cells containing inline styles (bold, italic, inline code, strikethrough, links) by reusing the painted cell geometry and shared per-row metrics instead of separate fallback calculations.
- Fixed inline math positioning, baseline alignment, and row-height calculation inside tables and wrapped paragraphs so tall formulas expand only the visual row that contains them and stay aligned with surrounding text without overlapping adjacent rows.
- Fixed soft-wrap boundary attribution so carets, IME candidate windows, clicks at the start of a wrapped row, and vertical arrow navigation (`ArrowDown` / `ArrowUp`) consistently place boundary positions at the start of the next visual row rather than the end of the previous row (preventing vertical navigation from getting stuck on column 0).
- Fixed unpainted fallback inconsistencies in navigation and IME bounds, including missing math metrics in table fallbacks, uniform-row-height assumptions in prose/table fallbacks, hardcoded fallback row heights, and missing cross-row IME width guards for wrapped prose.

## [0.1.3] - 2026-12-18

### Added

- Added editor width presets (`Narrow`, `Standard`, `Wide`, `Full`) and browser-style document zoom (`Zoom In`, `Zoom Out`, `Reset Zoom`).
- Added reading-zone scroll-spy and smooth sidebar auto-scrolling in the Outline panel to keep the active heading visible.
- Mapped `cmd`, `bat`, and `dos` code fence language hints to `batch`, and skipped syntax grammar downloads for plain-text and `mermaid` fences.

### Changed

- Upgraded GPUI to 0.3.0 and migrated the application, editor, UI components, and test suite.
- Unified Live Preview editing, navigation, and separator-preserving block degradation behind `EditCommand`, `NavCommand`, and `LiveBuffer`. Fixed some strange bugs related to some editing actions.

### Fixed

- Synced Windows uninstall `DisplayVersion` registry metadata during in-place self-updates. Resolved the issue where the version number remains unchanged on Windows after an application update.
- Deferred syntax grammar download notifications until HTTP `200 OK` and cached remote `404` responses to avoid repeated lookups.
- Isolated pending block triggers and enforced CommonMark code fence matching rules.
- Fixed issues where the scroll position would be incorrect when clicking an element in the outline, and where the mapping between the viewport and the highlighted element in the outline felt counterintuitive; additionally, the editor will now lose focus when an element in the outline is clicked.
- Stopped auto-focusing the editor when opening files, activating windows, or restoring workspaces.
- Cleared project panel selection and closed its context menu on entry activation.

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
