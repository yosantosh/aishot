---
name: aishot-gpui-ui
description: >-
  AIShot Desktop GPUI architecture, visual rendering system, context extraction, and remote
  GitHub Codespaces build workflow. Use whenever designing or implementing AIShot's desktop UI
  (capture overlay, floating popup, semantic cards, resvg SVG diagrams, history, settings) or
  modifying crates/aishot-desktop, crates/aishot-platform, crates/aishot-context, or crates/aishot-core.
  Pairs with gpui-kit, gpui-kit-design-guides, rust-best-practices, and rust-port.
---

# AIShot Desktop (Pure Rust + GPUI) Guide

Before writing GPUI code, read the installed `gpui-kit` and `gpui-kit-design-guides` skills (`use gpui_kit::*;`, `gpui_kit::init(cx)`, `gpui_kit::open_window`). Never invent GPUI methods—verify signatures against `gpui-kit` references or crate source.

## 1. Crate Boundaries

Dependencies point strictly downward:

- `crates/aishot-core`: Providers (CLI + `OpenAiCompat`), `Engine`, `prompt.rs`, `doc_context.rs`, `db.rs` (SQLite WAL + FTS5), `secrets.rs`, `images.rs`. Zero UI imports.
- `crates/aishot-context`: context extraction (`active_doc`, `web_store` + browser native messaging, `mail`, bounded `a11y` tree walker). Depends on `aishot-platform`.
- `crates/aishot-platform`: OS services behind traits (`ScreenCapture`, `WindowLister`, `SelectionReader` in `Platform`, with `mock` impls for tests): `xcap` capture, window list, `global-hotkey`, UIA/AX selected text.
- `crates/aishot-desktop`: Pure Rust + `gpui-kit` desktop app (`tray-icon`, fullscreen capture overlay, floating mini-popup, visual output renderer, History, Settings).
- `crates/aishot-cli`: Headless CLI front-end for smoke-testing `aishot-core`.

Linux GNOME (`extension/`, `daemon/`, `browser/`) stays intact; SQLite schema (`history.db`) remains 100% compatible.

## 2. Visual Output System (`GpuiVisual` + `resvg`)

AIShot desktop renders colorful, explainable answers **without a WebView** by combining:

1. **Markdown + Tree-sitter Code**: `gpui-kit` Markdown/TextView for prose, lists, tables, and copyable syntax-highlighted code blocks.
2. **Semantic Visual Tags** (parsed incrementally during streaming in `visual_renderer.rs`):
   - `<answer>...</answer>` — highlighted answer banner (`#6ea8fe` accent border)
   - `<compare>...</compare>` — horizontal flex grid of `<card>` items
   - `<card title="..." tone="blue|green|amber|red">...</card>` — dark surface card (`#242733`)
   - `<callout type="tip|warn|info">...</callout>` — tinted callout strip with icon
   - `<steps>...</steps>` — numbered step timeline
   - `<badge>...</badge>` — compact status pill
3. **Inline `<svg>` Diagrams**: Rasterize `<svg viewBox="...">...</svg>` blocks via `resvg` + `tiny_skia::Pixmap` (cached by content hash) into a `gpui::RenderImage` / `ImageSource` so diagrams stay crisp at any monitor DPI.

### Theme Tokens
Colors, glass, radius, and motion tokens are defined in `crates/aishot-desktop/src/theme.rs` and explained in the `aishot-design-system` skill (OLED black canvas, white text, liquid glass, motion). Use those tokens; the old palette below is obsolete.
- Old: Canvas `#1b1d24` | Card `#242733` | Diagram `#13151b`
- Primary Text: `#eef1f7` | Accent Blue: `#6ea8fe` | Green: `#57e389` | Amber: `#f9f06b` | Red: `#ff7b72`

## 3. Window & Async Rules

- **Capture Overlay**: Grab all monitors via `xcap` *before* opening borderless fullscreen `WindowOptions` (`WindowKind::PopUp` / undecorated, always-on-top) per monitor so the screen freezes instantaneously.
- **Floating Mini-Popup**: Anchor beside selection/cursor clamped to monitor work-area bounds; support drag-move header, `Esc` dismiss, pin/unpin, and auto-growing height (~300–560 px wide, max ~520 px tall before scroll).
- **Async Streaming Bridge**: Run `Engine::ask` on the background Tokio runtime sending `TurnEvent` over `tokio::sync::mpsc::UnboundedSender`; consume inside `cx.spawn(async move |this, cx| ...)` and batch UI refreshes (`cx.notify()`) cleanly without blocking the UI thread.

## 4. Build & Test Workflow (GitHub Codespaces SSH)

The local Windows machine is low-spec and does not run Rust builds locally. **Always** load and use the `codespace-rust-build` skill (`scripts/cs-build.cmd`), which automatically switches to `Tufankadevta-v2`, wakes the Codespace if it is `Shutdown`, syncs files, and runs Cargo remotely:

```powershell
.\scripts\cs-build.cmd -Action test
.\scripts\cs-build.cmd -Action fmt-clippy
.\scripts\cs-build.cmd -Action win-release -DownloadExe
```
