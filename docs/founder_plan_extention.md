# AIShot plan extension (founder ideas, 2026-12-03)

Extends `docs/plan.md`. Source: the numbered ideas at the end of `aishot full explanation by founder.txt` (1 to 8) and the open items in `docs/decisions.md`.

The original plan has Phases 1 to 21. Phases 1 to 9 are done, Phase 10 is closing (D22). This file adds:

- **Track U, UI redesign** (12 phases, U1 to U12), with the gpui-liquid-glass repo's glass on macOS, Windows, and Linux.
- **Track F, LLM Fusion** (10 phases, F1 to F10): the main app's task mode, ACP, Easy and Heavy modes, provider specialities.
- **Track Q, quick-doubt improvements** (4 phases, Q1 to Q4): the two chip actions, intent prediction, faster context.
- **Track S, security additions** (2 phases, S1 and S2): post-quantum cryptography where it helps.
- Improvements still owed to the finished phases.
- A "not now" list for the first release.
- One build order for all of it.

Every phase keeps the rules from `docs/plan.md` section 1: one phase per focused session, `check`, `test`, `fmt-clippy` green, `win-release` for runtime changes, the security checklist, and a decision record in `docs/decisions.md`.

---

## 1. Answers to the founder's open questions

### 1.1 Is the full provider CLI running in the background now? (idea 2)
No. Today `providers/cli.rs` starts the CLI for each ask (`cmd.spawn()`), reads its stream, and kills it when the answer ends. Nothing stays in memory between asks. The cost is the opposite problem: every ask pays the CLI's start-up time (Node or Bun start, config load, sign-in check), which is the slowest part of a CLI answer.

### 1.2 Replace the background CLI with ACP? (idea 2)
Yes. The Agent Client Protocol (ACP) is JSON-RPC over the agent's stdin and stdout. The agent runs as one child process that serves many sessions, streams `session/update` messages (text, thoughts, tool calls, plans, diffs), and asks the client before it uses a tool. Every CLI provider AIShot ships already supports it (checked 2026-12-03 on agentclientprotocol.com and each vendor's docs):

| Provider | ACP command |
|---|---|
| OpenCode | `opencode acp` (images, session load/resume/fork, model and effort as config options) |
| Grok Build | `grok agent stdio` (with `--no-auto-update`) |
| Antigravity | `agy acp` |
| Claude Code | `claude-agent-acp` adapter (Zed, npm) |
| Codex | `codex-acp` adapter (agentclientprotocol org) |
| Ollama, llama.cpp, custom API | stay on the OpenAI-compatible HTTP path; they are not agents |

Rust client: the official `agent-client-protocol` crate (agentclientprotocol/rust-sdk). AIShot's streaming parser already accepts ACP-shaped updates (`providers/stream.rs`), so the change is mostly process and session management.

What ACP gives AIShot:
- One warm process per provider, so a follow-up or a second ask skips the start-up time.
- Real sessions (`session/new`, `session/load`) for follow-ups and LLM Fusion history.
- Tool permission requests come to AIShot, so AIShot decides what an agent may do. For quick doubts AIShot advertises no file or terminal capability and rejects every permission request, which is stricter than the current per-CLI flags.

Memory: a warm ACP process costs roughly what one running CLI costs (about 150 to 400 MB for Node-based CLIs, to be measured in F2). AIShot starts it on first use, never at boot, and stops it after an idle timeout (default 10 minutes, setting). On a low-RAM PC (like the 7 GB dev PC) the default is "start per ask, keep warm 2 minutes".

### 1.3 Easy task mode: ACP or full CLI? (idea 7)
ACP for both modes. ACP is the full CLI agent, started in its server mode instead of its terminal UI; there is no lighter "half CLI". Running the terminal UI in the background would mean scraping a screen meant for humans, which breaks on every CLI update.

The difference between Easy and Heavy is the session setup, not the transport:

| | Easy | Heavy |
|---|---|---|
| Purpose | Everyday tasks: find files, read, search content, rename, replace text, small edits, quick questions about files | Full coding and long multi-step work |
| Working folder | Folders the user allowed in Settings (default: Documents, Desktop, Downloads) | A project folder picked in the prompt box |
| Model and effort | The provider's fast model, low effort | The user's choice, default high effort |
| Tools | AIShot's own fast file tools (F6) plus the agent's read and edit tools; shell off | All agent tools, each gated by AIShot's permission dialog |
| Process | Shares the warm process | Its own session, can run in the background for minutes or hours |
| Local models and API keys | Supported through AIShot's own small tool loop (F6) | Not offered (they are not coding agents) |

### 1.4 Glass look and readability (idea 3, founder decision 2026-12-03)
The glass must look exactly like the gpui-liquid-glass repo, in both of its kinds:
- **Pure liquid glass**: the repo's `Regular` and `Clear` materials, unchanged.
- **Color liquid glass**: the repo's `Regular-tinted` and `Clear-tinted` materials, with AIShot's tint set to OLED black (`#000000`). The tint is the only value AIShot sets; refraction, blur, rim, and highlight come from the repo's shader as they are.

Fully clear glass behind answer text is hard to read over a white or busy wallpaper. So:
- Chrome (chip, toolbar pills, popup header, prompt box, sidebar) uses pure glass.
- Answer text and chat messages use the OLED-black tinted glass, so contrast stays at least 4.5:1 on any background.
- Setting "Glass": Pure, OLED tinted (default for answer areas), Solid (no glass, plain OLED black; also used when the OS asks for reduced transparency).

### 1.5 How AIShot uses the gpui-liquid-glass repo (founder decision, 2026-12-03)
Facts about the repo (github.com/1234igor/gpui-liquid-glass, MIT; its vendored GPUI fork is Apache-2.0; latest commit `c002c4d`):
- It has two parts: the `gpui-liquid-glass` crate (materials, examples, CPU renderer) and `vendor/gpui`, a fork of Zed's `gpui` 0.2.2 that adds the `LiquidGlass` scene primitive, `paint_liquid_glass`, the Metal glass shader, and `WindowBackgroundAppearance::LiquidGlass` (native `NSGlassEffectView`, macOS 26+).
- Its README says an app must use that fork as its only `gpui`.
- AIShot's UI is built on `gpui-kit` 0.12 (used in every desktop file), which runs on `gpui-pre` 0.3.15. The fork's types and `gpui-pre`'s types are incompatible, so a `gpui-kit` window can't paint the fork's glass directly.
- Live glass exists only in the fork's macOS Metal renderer. Its Windows DirectX renderer skips the glass primitive, and its non-macOS windows fall back to transparent.

Decision: both routes (founder chose "both").
1. **Clone and add as a dependency.** The full repo is cloned as a git submodule at `third_party/gpui-liquid-glass` (in the project root), pinned to `c002c4d`. A new workspace crate `crates/aishot-glass` depends on it exactly as the README and `docs/INTEGRATION.md` say: `gpui = { path = "../../third_party/gpui-liquid-glass/vendor/gpui", features = ["runtime_shaders"] }` and `gpui-liquid-glass = { path = "../../third_party/gpui-liquid-glass/gpui" }`. This crate runs the repo's own code unchanged: its materials, demo scenes, and validation captures. It is the reference for what "exactly the same" means, and it proves the repo builds in our CI.
2. **The same glass inside AIShot's app, on our current GPUI.** The fork's glass files are applied as a patch to `gpui-pre` and `gpui-pre-macos` (same method as `patches/gpui-pre-windows`): the scene primitive, `paint_liquid_glass`, the Metal shader, and the window glass path, copied from the submodule without edits. The material values (`GlassVariant`, `InteractionState`) are imported from the submodule, not retyped. `gpui-kit` stays. `patches/README.md` records the upstream commit and every changed file, so a repo update is a re-diff.
3. **Windows and Linux get the same glass.** How the repo's glass works (read from `vendor/gpui/src/platform/mac/metal_renderer.rs` and `shaders.metal`): the renderer copies the window's own current frame into a snapshot texture, a blur pass blurs it, and the glass pass adds the rounded-rect shape, edge refraction, shading, tint, and shadow. That is plain GPU math with no Apple-only feature, so it ports:
   - Windows: HLSL in our patched `gpui-pre-windows` (DirectX 11). Copy the back buffer to a texture, then run the same two passes.
   - Linux: WGSL in a patched `gpui-pre-wgpu` (the renderer our Linux GPUI uses). This also allows headless pixel tests in the Linux Codespace and CI with a software Vulkan driver (lavapipe).
   - Same constants as the Metal file, each frame compared against the macOS output of the same scene.
4. **The backdrop problem (all OSes).** The repo's component glass refracts only pixels the app drew itself. It never sees the desktop or other apps behind the window. Inside AIShot's windows (answer body, sidebar, chat) that is exactly right. Floating windows over other apps (chip, popup, overlay toolbar) need the screen behind them:
   - macOS: `WindowBackgroundAppearance::LiquidGlass` (`NSGlassEffectView`, macOS 26+), as the repo does. Older macOS: snapshot backdrop as on Windows.
   - Windows: AIShot takes a snapshot of the screen area under the window when it opens (Windows Graphics Capture or the existing `xcap` path, with AIShot's own windows excluded through `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`), paints it as the window's first layer, and runs the glass over it. The snapshot refreshes when the window moves or the user scrolls the content behind it. The capture overlay already has its frozen screenshot, so its toolbar costs nothing extra. Content that changes behind a popup (video) looks frozen inside the glass, which is acceptable for a short-lived popup.
   - Linux X11: the same snapshot. Linux Wayland: apps can't capture the screen without a portal permission prompt, so floating windows use the compositor's blur where it exists (KDE `org_kde_kwin_blur`) under the tinted glass, else Solid.
   - Protected apps (denylist) are never in a backdrop snapshot. The window shows Solid over them, and the snapshot is never stored or sent anywhere.
5. **Pixel check.** The repo's validation scenes (harbour, city-night, prism, facade; rest, hover, pressed) are rendered by `aishot-glass` (the repo's code) and by AIShot's patched GPUI on every OS. Windows and Linux must match macOS within a small per-pixel tolerance.
6. **Fallback.** If the patch into `gpui-pre` grows beyond the scene, renderer, shader, and window files, the alternative is to move the whole app onto the repo's GPUI fork. That would drop `gpui-kit` and mean rebuilding its buttons, inputs, switches, and Markdown text. This is a founder decision at the end of U2, not a default.

### 1.6 Speed rules for glass (founder requirement, 2026-12-03)
Glass must never make AIShot slower. Each budget in `docs/plan.md` section 2 (hotkey to overlay 100 ms, mouse-up to chip 100 ms, chip click to popup 50 ms, 16 ms per frame) stays the same with glass on. Where the cost comes from, from the repo's renderer: each glass batch copies the whole frame to a texture, blurs it, and runs the glass shader. Done naively on every frame, that is several full-screen GPU passes, and it repeats on every streamed token because GPUI redraws the window. The rules below remove that cost.

**Never wait for glass**
1. **Glass is never on the critical path.** A window opens with its OLED-black Solid look on the first frame. The glass fades in (about 120 ms) once its backdrop is ready. The chip, popup, and overlay budgets are measured from the Solid frame, so glass can't push them over.
2. **Shaders and pipelines are ready before first use.** Release builds use precompiled shaders (Metal library, fxc bytecode, WGSL compiled at build time), not the repo's `runtime_shaders` feature, which stays for the `aishot-glass` reference tool only. Glass pipelines are created at app start on a background thread.
3. **Warm windows.** The chip and popup windows are created once, hidden, and reused. Opening one is "move, fill, show", with no window or GPU resource creation.

**Do the expensive work once, not every frame**
4. **Blur once, reuse.** The blurred backdrop is cached per glass surface, keyed by backdrop version and surface bounds. Text, buttons, and streamed tokens are drawn after the glass, so they never invalidate it. While an answer streams, each frame runs only the cheap glass composite over the cached blur, not the copy and blur passes.
5. **Copy and blur only the glass area.** The frame copy and blur are limited to the glass bounds plus the blur radius (scissored), not the whole window. The blur runs at half resolution (quarter for blur radii over 20 px), which looks the same after blurring.
6. **One backdrop pass per frame.** All glass surfaces in a window go into one paint layer, so the frame is copied once, as the repo's own coalescing does for matching bounds.
7. **Small backdrop snapshots.** The desktop snapshot behind floating windows (1.5, step 4) covers only the window's rectangle, downscaled to half resolution, and is taken on a worker thread in parallel with showing the window. It refreshes on window move (throttled to one per 100 ms), never on a timer.

**Spend nothing when idle**
8. **No continuous animation.** No shimmer or moving highlight at rest. Hover and press effects (the repo's `InteractionState`) animate only for their transition. An idle AIShot window uses zero GPU time per second.
9. **Streaming text is frame-paced.** Tokens are batched to at most one redraw per display frame, and only changed blocks re-layout (Phase 16 rule).
10. **Few glass surfaces.** At most 6 glass surfaces per window. Lists, rows, cards, and chat bubbles inside a glass panel are plain OLED fills, never their own glass.
11. **Animate cheap properties.** Motion uses opacity and position. The chip's pill-to-input morph (U5) is the only animated glass shape, and it lasts 180 ms.
12. **Free memory when hidden.** Snapshot and blur textures are released when a window hides and recreated on show from the cached pipeline. Glass GPU memory budget: under 32 MB in total.

**Fit the PC**
13. **Automatic quality tiers.** On first run (and after a GPU or driver change), AIShot times 30 glass frames off screen (under 1 s, on a background thread) and picks a tier:

    | Tier | What it draws | When |
    |---|---|---|
    | Full | The repo's glass exactly (refraction, blur, rim, shadow) | Glass frame under 4 ms |
    | Lite | Same look with cached blur only, no live refraction while content scrolls or streams; full glass when still | 4 to 8 ms |
    | Solid | OLED black, no glass | Over 8 ms, battery saver on, Remote Desktop, or reduced transparency |

    The user can override the tier in Settings. Battery saver switches to Lite or Solid automatically.

**Measured, not assumed**
14. **Speed gates in every U phase.** Each U phase reports these numbers on the dev PC (AMD R4) with glass Off vs. On. A phase fails if any open budget is exceeded or any number gets more than 10% worse than the previous phase:

    | Measure | Budget |
    |---|---|
    | Chip click to popup first frame | 50 ms (unchanged) |
    | Popup first frame to glass visible | 150 ms |
    | Glass frame time while streaming (Full tier) | 4 ms GPU, 16 ms total |
    | Frames over 16 ms during a 5k-token stream | 0 on Full, at most 1% on Lite |
    | Idle GPU use with a window open | 0% |
    | Extra memory with glass on | under 32 MB |

    A benchmark scene (`aishot-desktop --bench-glass`) reproduces these numbers. CI runs it on every push to catch frame-time regressions by relative change (CI GPUs are slow, so CI compares runs, not absolute times).

---

## 2. Track U: UI redesign (12 phases)

Goal: one consistent, professional look across the chip, overlay, popup, and main app, using exactly the gpui-liquid-glass repo's glass: pure glass on chrome, OLED-black tinted glass under text (1.4, 1.5), white text, calm motion. Every phase loads `gpui-kit` + `gpui-kit-design-guides` + `aishot-gpui-ui` and the vendored `liquid-glass`, `motion-design`, `frontend-design` skills.

Performance rule for every U phase: the speed rules and gates in 1.6. Beauty never costs a budget; if a design idea can't meet the gates, it waits or gets a cheaper version.

### U1. Clone the glass repo and add it as a dependency
- **Goal**: the repo's code in our tree, building and running as the reference (1.5, steps 1 and 5).
- **Scope**: `git submodule add https://github.com/1234igor/gpui-liquid-glass third_party/gpui-liquid-glass`, checked out at `c002c4d`. New workspace crate `crates/aishot-glass` with the two path dependencies from the README. It contains a reference binary that opens the repo's scenes with each material (Regular, Clear, Regular-tinted, Clear-tinted with tint `#000000`, Identity) and each state, and saves captures with the repo's validation script. CI: macOS job builds and runs it; Linux and Windows jobs skip it (the fork has no glass there). Licenses (MIT, Apache-2.0) added to `THIRD-PARTY` notices and `deny.toml`. The reference binary is a dev tool, not shipped in the app.
- **Acceptance**: macOS CI produces the reference captures for every material, state, and background; they match the repo's own captures; `cargo-deny` clean; the main app build is unchanged.

### U2. The repo's glass inside AIShot on macOS
- **Goal**: AIShot's `gpui-kit` windows paint exactly the repo's glass (1.5, step 2).
- **Scope**: patch `gpui-pre` and `gpui-pre-macos` with the fork's glass files copied unchanged from the submodule (scene primitive, `paint_liquid_glass`, `enable_liquid_glass`, Metal shader, `WindowBackgroundAppearance::LiquidGlass` with `NSGlassEffectView` on macOS 26+, system blur on older macOS). Follow the repo's paint order: background, then glass, then text and controls. `GlassSurface` in `theme.rs` wraps it: `GlassSurface::pure(Regular | Clear)` and `GlassSurface::oled(Regular | Clear)` (the tinted variants with `#000000`). The current layered glass in `theme.rs` is removed. Speed work in this phase (1.6): precompiled Metal library, pipelines warmed at start, blur cache keyed by backdrop version, scissored half-resolution blur, one backdrop copy per frame, Solid first frame with glass fade-in, warm hidden chip and popup windows, `--bench-glass` scene, quality tier probe. The repo's shader math and look stay unchanged; only when and where it runs changes. Gate: if the patch reaches beyond the scene, renderer, shader, and window files, stop and bring the fallback (1.5, step 6) to the founder.
- **Acceptance**: AIShot's captures of the repo's scenes match `aishot-glass`'s captures within the pixel tolerance; frame time with glass vs. without, measured with the repo's `PERFORMANCE.md` method, adds less than one frame at 60 Hz.

### U3. The same glass on Windows and Linux (HLSL and WGSL ports, backdrop)
- **Goal**: Windows and Linux look the same as macOS (1.5, steps 3 and 4).
- **Scope**:
  - Port the two Metal passes (blur, glass) to HLSL in `patches/gpui-pre-windows` and to WGSL in a new `patches/gpui-pre-wgpu`, same math and constants, each with the frame-copy step. Regenerate `precompiled_shaders_bytes.rs` (the fxc step in `patches/README.md`) so cross-compiled Windows builds work.
  - Backdrop for floating windows: snapshot of the screen under the window with AIShot's windows excluded, refreshed on move; denylisted apps never captured; Wayland uses compositor blur or Solid.
  - The same speed work as U2 (1.6) in both ports, plus the small half-resolution backdrop snapshot taken on a worker thread.
  - Pixel tests: the Linux WGSL path renders the repo's scenes headless in CI (lavapipe) and is compared with the macOS reference captures on every push; Windows is compared by a manual capture run.
- **Acceptance**: Windows and Linux captures match macOS within the tolerance; the popup still opens within 50 ms of a chip click with the backdrop snapshot (snapshot taken in parallel with window creation); all 1.6 gates pass on the dev PC (AMD R4 iGPU) in the tier the probe picks for it, and the probe's choice is shown in Settings. The Linux Rust app itself still ships after release 1; this phase only makes its renderer ready.

### U4. Design system v2
- **Goal**: tokens and base components every later screen uses.
- **Scope**: color tokens (OLED canvas, text tiers, accents, provider colors), type scale, spacing, radius, icons, the AIShot mini logo (from `branding/`), motion tokens (with reduced-motion versions), the Glass setting (1.4). Glass values are never redefined here; they come from the repo through `GlassSurface`. Base components on `gpui-kit` with `GlassSurface`: glass panel, pill, icon button, segmented control, provider/model picker, tooltip, toast, empty state, skeleton loader. Pure glass on chrome, OLED glass under text.
- **Acceptance**: contrast test of every text token over white, black, and a busy image in all three Glass modes (at least 4.5:1 for body text); component gallery page (`aishot-desktop --gallery`) on both OSes.

### U5. Selection chip v2: "AIShot" and "AIShot with prompt"
- **Goal**: founder idea 1, the UI half (logic is Q1).
- **Scope**: replace "Ask AI" with two stacked pills, "AIShot" (mini logo) and "AIShot with prompt", placed next to the selection and joined to it by a thin thread (flowline) drawn from the selection edge. Clicking "AIShot with prompt" morphs that pill into an input box (width and radius animate, about 180 ms, reduced-motion = instant). Enter sends, Esc returns to the pills. Keyboard: Tab between pills. The chip still never steals focus until the user clicks it.
- **Acceptance**: chip visible within 100 ms of mouse-up (same budget as Phase 8); the thread never crosses the selected text; the morph holds 60 fps on the dev PC; settings text updated ("Show AIShot after selecting text").

### U6. Answer popup v2
- **Goal**: the quick-doubt answer window in the new style, built together with Phase 18's adaptive size and placement.
- **Scope**: glass header (provider, model, style, re-ask, pin, open in app), OLED answer body, states (gathering context, thinking, streaming, done, error) with skeletons, the "context used" chip, follow-up box, a "Continue as task" button (hands the doubt to LLM Fusion, F10).
- **Acceptance**: Phase 18 acceptance plus the U-track frame budget.

### U7. Screenshot overlay and toolbar v2
- **Goal**: Phase 17's overlay in the new style.
- **Scope**: dimmed frozen screen, region handles, glass toolbar with provider, model, effort, output style (Simple / Beautiful / Easy to understand), optional typed question, send. Uses the same picker components as the chip and popup.
- **Acceptance**: Phase 17 acceptance; toolbar readable over any screenshot.

### U8. Visual answer components v2
- **Goal**: Phase 16's renderer components in the new design.
- **Scope**: text, code with copy, tables, answer banner, steps, compare cards, callouts, badges, SVG diagrams, plus the components LLM Fusion needs (tool-call card, diff view, plan checklist, terminal output block, permission card) so both tracks share one renderer.
- **Acceptance**: Phase 16 benchmarks (5k-token answer full layout within 100 ms, chunk update within 16 ms) with glass on.

### U9. Main app shell
- **Goal**: founder idea 8 layout, replacing Phase 19's single settings-style window.
- **Scope**: one main window with a left sidebar: Home (quick ask box, recent items), **Quick doubts** history, **LLM Fusion** history (Easy and Heavy filters, F3), Settings. Collapsible sidebar, search across both histories, keyboard navigation, window state remembered.
- **Acceptance**: opens from the tray within 300 ms warm; both history lists scroll 1,000 items smoothly (virtualized).

### U10. Settings v2
- **Goal**: Phase 19's settings pages in the new shell.
- **Scope**: Providers & Models (with speciality cards from F8), Skills & Agents (editor from F9), Output (style, humor, Glass, font size), Context sources, Privacy & Security, Shortcuts, Startup & Updates, About. Every setting applies without restart.
- **Acceptance**: Phase 19 acceptance for settings.

### U11. Onboarding, permissions, empty and error states
- **Goal**: a first run that ends with a working ask.
- **Scope**: welcome, pick a provider (recommended from F8 by hardware), sign in, shortcuts, macOS permissions (Screen Recording, Accessibility, Full Disk Access for mail) with guided screens, a test ask. Every error state has one clear next step (reuses the `setup.rs` states).
- **Acceptance**: fresh Windows user account to first answer in under 3 minutes.

### U12. Accessibility and polish pass
- **Goal**: release-quality UI.
- **Scope**: screen reader labels on every control, full keyboard use, focus rings, high-contrast and reduced-transparency modes, font scaling, light theme decision (ADR), copy review of every string, a fresh-context design review against `gpui-kit-design-guides`.
- **Acceptance**: review has no open high findings; all U budgets met on the dev PC.

---

## 3. Track F: LLM Fusion (10 phases)

Goal (founder idea 8): the main app's second half. A chat where the user gives tasks, from quick file jobs (Easy) to full coding (Heavy), with any installed provider and model, all shown in AIShot's own clear, colorful UI. AIShot does not build its own coding engine; the providers' CLIs do the work over ACP.

UX principle for the whole track: one prompt box, one conversation view. The user picks Easy or Heavy, a provider, and a model in the prompt box; everything else (permissions, folders, specialities) is explained in place, in one sentence, when it first matters.

### F1. ACP client core (also replaces the per-ask CLI for quick doubts)
- **Goal**: founder idea 2.
- **Scope**: `aishot-core::acp` on the `agent-client-protocol` crate: start the agent process (argument array, no shell, scratch cwd), `initialize`, auth method handling, `session/new` / `prompt` / `cancel` / `load`, map `session/update` to `TurnEvent`, images as ACP image blocks. Quick-doubt profile: no fs or terminal capabilities, every permission request rejected, no MCP servers. Per-provider command table (1.2), including installing the Claude Code and Codex adapters from the Install button. Keep the current per-ask CLI path as a fallback for CLI versions without ACP.
- **Acceptance**: fixture tests per provider's ACP stream; a test that every quick-doubt permission request is rejected; first-token time for a second ask measured before and after (recorded in the ADR); cancel stops the turn within 200 ms.

### F2. Provider process manager and resources
- **Goal**: warm agents without wasting RAM.
- **Scope**: one ACP process per provider, started on demand, idle shutdown (1.2), crash restart with backoff, a cap on concurrent processes, RAM and CPU per process shown in Settings, low-RAM defaults from the existing hardware probe. Optional "keep warm" toggle per provider.
- **Acceptance**: idle AIShot with no warm agent stays under its Phase 20 memory budget; a killed agent restarts on the next ask.

### F3. Fusion data model and history
- **Goal**: founder note on two history types.
- **Scope**: database migration v3: `tasks` (mode Easy/Heavy, provider, model, project folder, ACP session id, title, status, timestamps), `task_events` (messages, tool calls, diffs, permission decisions), FTS over task text. Quick doubts keep their current tables. Resume a task with `session/load` when the provider supports it, else replay from AIShot's stored events. Delete removes AIShot's copy and calls `session/delete` on the provider.
- **Acceptance**: migration tests from v2; a task survives an AIShot restart and continues.

### F4. Task chat view and prompt box
- **Goal**: the core Fusion screen.
- **Scope**: conversation view rendering agent text, collapsible thoughts, tool-call cards with status, plan checklists, diffs, terminal output (U8 components). Prompt box: Easy/Heavy switch, provider picker (installed ones first, with a speciality hint), model and effort pickers (from ACP config options), attach files or screenshots, project folder (Heavy), stop button, queue a message while a turn runs.
- **Acceptance**: a long Heavy turn (500+ events) stays smooth; switching provider mid-conversation is blocked or handled by F10, never silent.

### F5. Permissions, workspace trust, and undo
- **Goal**: agents touch the user's files only with consent.
- **Scope**: AIShot's permission card for every ACP permission request (allow once, allow for this task, reject), with the diff when the agent sends one. Folder scopes: an agent works only inside the task's folder and the folders the user added. Denylisted paths (AIShot data folder, keychain files, browser profiles, SSH keys) are always rejected. Before the first edit in a git project, a checkpoint (stash-free: a hidden commit on a temporary ref); "Undo task" restores it. Never pass permission-bypass flags (existing D13 rule, test extended to ACP).
- **Acceptance**: tests that out-of-scope paths are rejected; undo restores a project after edits; a fresh-context security review.

### F6. Easy mode: fast everyday tasks
- **Goal**: "very super fast" file reading, searching, and replacing.
- **Scope**: AIShot runs a small local MCP server (stdio, started by AIShot, passed in `session/new`) with fast native tools: file name search over a background index of the allowed folders, content search (ripgrep-style, Rust `grep` crates), read file and read document (reusing `doc_context.rs` for PDF, DOCX, XLSX, PPTX, ODF), preview-then-apply replace. Agents call these instead of slow shell commands. For local models and API keys: AIShot's own tool loop over OpenAI-compatible function calling with the same tools. Ready-made Easy actions on Home ("find the file where…", "rename these…").
- **Acceptance**: name search over 100k files returns in under 100 ms warm; replace always shows a preview first; works with one ACP provider and one local model.

### F7. Heavy mode: full coding tasks
- **Goal**: long coding work driven from AIShot.
- **Scope**: project picker with recent projects, per-project provider and model memory, background tasks (task keeps running when the window closes; tray badge and OS notification when it finishes or needs permission), several tasks at once (each its own session), terminal output streaming, a files-changed summary at the end with links to open in the user's editor.
- **Acceptance**: a multi-file coding task completes in a test repo with each ACP provider; closing the window doesn't stop it.

### F8. Provider specialities and recommendations
- **Goal**: founder note "inform the user about the speciality of the provider for their task and system".
- **Scope**: a data file (TOML, updatable without code) per provider: strengths (for example, long-context reading, UI work, refactors, quick answers), vision support, effort levels, local or cloud, typical RAM, price tier, rate-limit notes. A recommender uses task type (Easy/Heavy, plus what the prompt is about), installed and signed-in providers, and the hardware probe. Shown as a one-line hint in the picker ("Good for large refactors") and as cards in Settings. On a weak PC it suggests API or cloud providers over local models and warns before starting heavy local work. Usage and limits per provider where ACP reports them (`usage_update`).
- **Acceptance**: recommender unit tests per hardware profile; hints never recommend a provider that isn't installed without saying so.

### F9. Skills, agents, and instructions editor for every CLI
- **Goal**: founder note "direct option to edit skills etc. from our app for all providers".
- **Scope**: one Skills & Agents page that lists, per provider, its instruction files (for example `AGENTS.md`, `CLAUDE.md`), skills folders, custom agents, commands, and MCP servers, read from each CLI's documented locations (global and per project). Edit in place with a Markdown editor, validation, and a backup before each save. "Shared skill": write once and install it into every provider that supports skills (copy, with a marker so AIShot can update or remove it). Never edits a file without showing the change first.
- **Acceptance**: round-trip tests per provider's file format; backups restore; no write outside documented config folders.

### F10. Fusion across providers
- **Goal**: use different providers' strengths in one piece of work. This is the "fusion" itself.
- **Scope**:
  - **Hand off**: continue a task with another provider. AIShot writes a short handoff (goal, decisions, files changed, open steps) from the stored events and starts the new session with it.
  - **Second opinion**: ask another provider to review a diff or an answer, shown side by side.
  - **Plan with one, build with another**: a two-step preset (for example a strong reasoning model plans, a fast model edits), the user picks both.
  - **Continue as task**: a quick doubt (popup) becomes a Fusion task with its context attached.
- **Acceptance**: a handoff keeps the task's goal and file list (test on stored fixtures); the user always sees which provider produced each message.

---

## 4. Track Q: quick-doubt improvements (4 phases)

### Q1. "AIShot" and "AIShot with prompt" logic (idea 1)
- **Scope**: two ask paths from the chip (U5). "AIShot": no typed text, the model infers intent. "AIShot with prompt": the typed prompt becomes the instruction, the same context is attached, and intent inference is skipped. Both share context resolution; the prompt path starts resolving context while the user types.
- **Acceptance**: both paths covered by prompt golden tests; typed prompts are redacted like other text before sending.

### Q2. Intent prediction quality (idea 1)
- **Scope**: an eval set of about 150 real-style selections across categories (word, sentence in a foreign language, code error, formula, email asking for a reply, table cell, meme, legal clause, math problem, file name) with the expected intent. Tune the intent section of the prompt builder (Phase 14), the category hints, and email defaults (D20) against it. Track accuracy per provider and per output style.
- **Acceptance**: at least 90% intent match for the default model on the eval; no regressions on the humor safety cases (D12).

### Q3. Faster context pipeline (idea 5)
- **Scope**: measure each stage per app (selection read, L1, L2, mail, screenshot encode) and log timings to `aishot doctor`. Then: run L1, L2, mail, and screenshot encode in parallel under the deadline (Phase 14); keep a warm UI Automation / COM worker thread instead of creating one per ask; start resolving context when the chip appears (kept in memory only, dropped if the chip isn't clicked within its timeout, never stored or sent); skip L2 when L1 already holds the selection with enough surrounding text; cache window-to-file results by window handle; downscale screenshots on the GPU-free fast path in parallel with text.
- **Acceptance**: chip click to context ready under 250 ms for Notepad, Brave, LibreOffice, Thunderbird on the dev PC (today up to about 400 ms for a PDF in Brave, D22); prefetch provably discarded (test).

### Q4. Quick-doubt follow-ups on warm ACP sessions
- **Scope**: follow-ups in the popup reuse the ACP session from F1 instead of resending the whole bundle; "incognito ask" button (owed from D15).
- **Acceptance**: follow-up first-token time measured and lower than a new ask.

---

## 5. Track S: security and post-quantum cryptography (idea 6)

Correction to the founder note: post-quantum algorithms protect **key exchange and signatures**, the parts a future quantum computer could break. Data encrypted at rest with a 256-bit symmetric key (AES-256-GCM or XChaCha20-Poly1305) is already considered quantum-safe; there is no "post-quantum file encryption" step on top. So PQC belongs in three places in AIShot, and never as self-written code (use audited libraries).

### S1. Post-quantum TLS and signatures
- **Scope**:
  - **Network**: switch `reqwest`'s rustls to the `aws-lc-rs` crypto provider. rustls 0.23.27 and later prefers the hybrid `X25519MLKEM768` key exchange by default and falls back to classical X25519 if the server doesn't support it. This covers AIShot's own HTTPS calls (custom APIs, model downloads, updates). The CLI providers' traffic uses their own TLS and is outside AIShot's control (stated in `docs/security.md`).
  - **Updates and plugins**: sign release update manifests and (later) Phase 21 context plugins with a hybrid signature, Ed25519 plus ML-DSA-65; a file is accepted only if both verify. Library: `aws-lc-rs` (check that its ML-DSA API is stable at the time of the phase; otherwise the RustCrypto `ml-dsa` crate after a review).
  - **Crypto agility**: algorithm names live in one module so they can be swapped by config.
- **Acceptance**: a test against a server that offers `X25519MLKEM768` shows it negotiated; a tampered update fails verification; `cargo-deny` clean.

### S2. Optional "Lock history"
- **Scope**: revisits D15 (no SQLCipher for now). If the founder wants it: encrypt the history database and screenshots with AES-256-GCM, key in the OS keychain, unlock by OS sign-in or a passphrase (Argon2id). Off by default, because full-disk encryption already protects the disk.
- **Acceptance**: with Lock on, no history text or image is readable from the data folder without the key.

---

## 6. Improvements owed to finished phases

| From | What is left |
|---|---|
| Phase 5 / D14 | Persistent sessions were deferred to Phase 18; now done by F1, F2, Q4. Measure first-token time per provider in Settings. |
| Phase 6 / D15 | "Incognito ask" button (Q4). History window filters (U9). |
| Phase 7 / D16 | Hotkey to overlay is 61 to 265 ms on the dev PC; the 100 ms budget needs work (Q3 and Phase 20 measurements). |
| Phase 8 / D17 | Chip becomes two actions (U5, Q1). Selection detection on Linux (after release 1). |
| Phase 9 / D21 | LibreOffice Calc cells over MSAA are missing without a screen reader; Phase 10 reads the file, unsaved sheets rely on the screenshot. Manual checks on a real Mac. |
| Phase 10 / D22 | Close Phase 10: macOS `AXDocument` path checked on a Mac; EPUB extractor (in the Phase 10 scope list, not yet in D22). |
| Phase 12 / D19, D20 | Exact webmail threads via the browser extension (Phase 11); Apple Mail and Outlook for Mac checked on a real Mac. |
| Phase 15 | `aishot-visual` split out of `aishot-desktop` (D11). |
| Phase 19 | Replaced by U9, U10, U11 plus Track F. |

---

## 7. Not now (after the first release)

- Self-extending context plugins (Phase 21, founder idea E25).
- Rust app on Linux (the GNOME extension stays the Linux front end until then).
- Live (every frame) desktop backdrop behind floating windows on Windows and Linux. U3 uses a snapshot refreshed on move; live capture costs too much GPU and battery for a popup.
- Pure post-quantum TLS (without the classical half) and post-quantum file encryption beyond S2.
- AIShot's own coding engine (founder decision: providers' CLIs do the work).
- Many agents working together on one task automatically (agent swarms); F10 keeps a human choosing each step.
- Side-by-side "ask 3 providers at once" for every quick doubt (cost and rate limits; F10's second opinion covers the useful case).
- Community catalog of context recipes and shared skills.
- Cloud sync of history or settings, team accounts, mobile apps.
- Voice input and spoken answers.
- Telemetry (stays off; local crash reports only, Phase 20).
- SQLCipher database encryption, unless S2 is chosen.

---

## 8. Build order

Founder ideas marked "super important" come early, but only after the parts they depend on.

| # | Phase | Why here |
|---|---|---|
| 1 | Phase 10 close | In progress |
| 2 | F1 ACP client core | Faster quick doubts now; base for all of Track F |
| 3 | F2 Process manager | Needed before warm sessions ship |
| 4 | Q1 Two ask paths | Small; pairs with U5 |
| 5 | U1 Clone glass repo, reference build | Early, so the look is fixed before other UI work |
| 6 | U2 Glass in AIShot on macOS | Gate for the fallback decision (1.5, step 6) |
| 7 | U3 Glass on Windows and Linux (HLSL, WGSL, backdrop) | Windows is the main test PC |
| 8 | U4 Design system v2 | Every later screen uses it |
| 9 | U5 Chip v2 | Founder idea 1 visible to users |
| 10 | Phase 11 Browser context | |
| 11 | Phase 13 Session context | |
| 12 | Q3 Faster context | Needs Phases 11 and 13 in place to measure the real pipeline |
| 13 | Phase 14 Planner and prompt builder | |
| 14 | Q2 Intent quality | Tunes Phase 14's prompts |
| 15 | Phase 15 Visual markup | |
| 16 | Phase 16 + U8 Renderer and components | Built once, in the new design |
| 17 | Phase 17 + U7 Overlay | |
| 18 | Phase 18 + U6 Popup | |
| 19 | Q4 Follow-ups, incognito | |
| 20 | U9 Main app shell | |
| 21 | F3 Fusion data model | |
| 22 | F4 Task chat view | |
| 23 | F5 Permissions and undo | Must come before Easy and Heavy can touch files |
| 24 | F6 Easy mode | |
| 25 | F7 Heavy mode | |
| 26 | F8 Specialities | |
| 27 | F9 Skills editor | |
| 28 | F10 Fusion across providers | |
| 29 | U10 Settings v2 | Needs F8 and F9 pages |
| 30 | U11 Onboarding | Needs the final settings and providers |
| 31 | S1 Post-quantum TLS and signatures | Before signed updates |
| 32 | S2 Lock history | Only if the founder wants it |
| 33 | U12 Accessibility and polish | |
| 34 | Phase 20 Release | |
| 35 | Phase 21 and the "not now" list | After release 1 |

## 9. Open decisions for the founder
1. Easy mode default folders (Documents, Desktop, Downloads) or ask on first use?
2. Keep-warm defaults: 10 minutes on normal PCs, 2 minutes on low-RAM PCs, or always start per ask?
3. S2 "Lock history": wanted for release 1 or later?
4. A light theme, or OLED dark only (U12 ADR)?
