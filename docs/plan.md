# AIShot Master Plan (v2, 20 phases)

> **Build order and new phases (F, U, Q, A, S tracks) now live in `docs/founder_plan_extention.md` (v3, 2026-12-04).** This file keeps the original phase specs, the workflow (section 1), the architecture, and the latency budgets.

Replaces `implementation_plan_gemini.md`. We rebuild from Phase 1. Existing code in `crates/` is treated as a draft:
each phase audits the matching code first, keeps what passes that phase's acceptance checks, and rewrites the rest.
`extension/`, `daemon/`, `browser/`, `tests/` (Linux GNOME version) stay working and are used as the behavior reference.

---

## 0. Founder's vision and expectations (source: `aishot full explanation by founder.txt`)

AIShot = "AI screenshot": a quick doubt solver that lives across the whole OS.

| # | Founder expectation | How this plan meets it |
|---|---|---|
| E1 | **Text-select flow**: select text in any app, a small "Ask AI" chip appears, click opens a small AIShot window that answers directly. | Phase 8 (selection + chip), Phase 18 (popup) |
| E2 | **LLM infers the question**: user does not have to type. LLM decides what the user wants from selection + context. | Phase 14 (prompt builder: intent inference), optional follow-up box in Phase 18 |
| E3 | **Supportive context**: LLM must know the surroundings (full email, PDF pages, page, etc.). | Phases 9 to 14 |
| E4 | **One common way to extract context for all apps** (PDF viewer, mail, file manager, Notepad, Word, Excel, PowerPoint, office suites), not one adapter per app that we forget. | Phase 9 (universal accessibility layer) + Phase 10 (universal active-file resolution), app adapters only as enrichers |
| E5 | **Browser needs its own logic**: current page, open tabs, all windows and their names. | Phase 11, Phase 13 |
| E6 | **Productivity apps** also get the open-windows context. | Phase 13 |
| E7 | **The dilemma**: which *extra* context to fetch beyond the selected text (e.g. earlier replies in the email thread, open windows, "etc." that personalizes the answer). | Phase 14 (context planner with per-category recipes and a ranking budget) |
| E8 | **PDF recipe**: file name + a few previous pages + current page + a few next pages + full screenshot, kept short. | Phase 10 + Phase 14 |
| E9 | **Screenshot + text together** go to the LLM. | Phase 7 + Phase 14 |
| E10 | **Capped context** so the LLM answers fast. | Phase 14 token budget |
| E11 | **Non-selectable apps**: screenshot tool to select a region; send full screenshot + region crop + all-windows info. | Phase 7, Phase 17 |
| E12 | **Screenshot tool bar** lets the user change provider, model, effort/thinking level, and output style (Simple / Beautiful / Easy to understand). Other LLM settings live in Settings. | Phase 17, Phase 19 |
| E13 | **Rich colorful output without HTML slowness**. LLM output rendered by GPUI components. Rendering itself must take <= 100 ms. LLM delay is accepted. | Phases 15 and 16 |
| E14 | **Screenshot tool is not the main app.** A real main app with proper settings UI (like a GNOME extension prefs window). Production ready, professional. | Phase 19 |
| E15 | **Strong security** (founder had not thought about it). | Phase 4, plus a security checklist in every phase |
| E16 | **Rust + GPUI for speed.** | Whole plan |
| E17 | **Providers "just work"**: OpenCode, Codex, Claude Code, Antigravity (`agy`), Grok Build CLI, local models, and any OpenAI-compatible API key. Each shows **Synced** if already installed and signed in, otherwise an **Install** button; one click installs and makes it ready. | Phase 5 |
| E18 | **Windows and macOS ship in the first release.** | Phases 2, 3, every platform phase, Phase 20 |
| E19 | **History keeps screenshots** so the user recognizes which ask it was. | Phase 6, Phase 19 |
| E20 | **Context size: balance accuracy and speed, speed wins ties.** | Phase 14 |
| E21 | **No OCR.** Images go straight to vision-capable LLMs. | Phase 9 to 14 (L3 = image only) |
| E22 | **Adaptive answer window**: the LLM decides how big the answer window should be for its answer; the window opens at the best size and best place, mainly right next to the doubt without covering it. | Phase 15 (layout hint), Phase 18 (sizing and placement) |
| E23 | **Humor**: when the user selects something random or playful, the answer adds suitable light humor; serious or sensitive content never gets jokes. | Phase 14 (preset prompt), Phase 15 (eval), Phase 19 (setting) |
| E24 | **Email: full message + thread in every famous mail app on all 3 platforms, and webmail in the browser**, so answers and reply drafts use the whole conversation. | Done early (D19, D20): store readers for Thunderbird/Betterbird/Postbox, Apple Mail, Outlook for Mac, Mailspring; window reader for Outlook on Windows, eM Client, Mailbird, Spark, Windows Mail, Evolution, Geary, KMail, and webmail (Gmail, Outlook web, Yahoo, Proton, Zoho, iCloud, Fastmail, ...); Linux AT-SPI and macOS AX window readers in Phase 9; exact webmail threads via the extension in Phase 11 |
| E25 | **Self-extending context support**: when AIShot can't get supporting context from an app where text can be selected, it offers "Add support for this app?". If the user agrees, the LLM writes a context plugin for that app, and AIShot uses it from then on. | Phase 21 (after release 1) |

### Corrections to the founder's assumptions (decided, explained)

1. **The LLM must not generate GPUI Rust code.** GPUI components are compiled Rust; code produced at runtime cannot be compiled and run in 100 ms, and running model-written code is a security hole. Instead the LLM emits a small, strict **visual markup** (Markdown plus a fixed set of tags such as `<answer>`, `<steps>`, `<compare>`, `<card>`, `<callout>`, `<badge>`, `<table>`, `<svg>`). Our prebuilt GPUI components render those tags. Frontier models follow this kind of format reliably, and it streams. HTML-like readability, native speed.
2. **"One common way for all apps" exists, in layers.** No single API works for every app, but three layers together cover nearly all of them without per-app code:
   - **L1 Accessibility tree** (Windows UI Automation, macOS AX, Linux AT-SPI): focused control, selected text, surrounding text, document text, window title, URL bar. Works for Notepad, Word, Excel, PowerPoint, Edge/Chrome, Outlook, Acrobat, Explorer, and most Electron apps.
   - **L2 Active file resolution**: find the file the app has open (UIA document name, window title + recent-files/MRU lists, process open handles on Windows, `AXDocument` on macOS, `/proc/<pid>/fd` on Linux), then parse the file ourselves (PDF, DOCX, XLSX, PPTX, ODF, EPUB, TXT, code).
   - **L3 Vision**: full screenshot + crop sent as images to the model. No OCR (founder decision): every supported model reads images. If the chosen model has no vision support, the UI says so and offers a vision model.
   - **Enrichers** (optional per-category, never required): browser extension, mail thread readers. If an enricher is missing, L1 to L3 still answer.
3. **100 ms target** applies to our side: hotkey to overlay visible, selection to chip visible, context gathering hard deadline, and each render frame. First-token time depends on the provider and is shown with a streaming indicator.
4. **Platform order**: Windows and macOS both ship in release 1 (founder decision). Each platform phase implements Windows first (testable on the dev machine), then macOS in the same phase, built and tested on GitHub Actions `macos-latest`. Manual macOS checks need a Mac (own device or a cloud Mac); this is a release blocker to arrange before Phase 7. Linux keeps the existing GNOME extension and gets the Rust app after release 1. All OS code sits behind traits.

---

## 1. Build, test, and release workflow (applies to every phase)

Local machine is low-spec Windows. **Never compile Rust locally.** Use the `codespace-rust-build` skill:

```powershell
.\scripts\cs-build.cmd -Action check                     # fast compile check
.\scripts\cs-build.cmd -Action test [-Package <crate>]   # unit/integration tests (Linux)
.\scripts\cs-build.cmd -Action fmt-clippy                # rustfmt + clippy -D warnings
.\scripts\cs-build.cmd -Action win-release -DownloadExe  # cargo-xwin -> dist\*.exe
.\scripts\cs-build.cmd -Action linux-release
```

- Codespace: `stunning-space-winner-7v5r5xwr9q75fr5v7`, account `Tufankadevta-v2`, repo `yosantosh/aishot`. Script auto-switches account, wakes the codespace, syncs files (no push), and downloads `.exe` to `dist\`.
- Windows `.exe` is cross-compiled in the codespace and **run manually on this Windows machine** for UI and UIA checks.
- Gaps the codespace cannot cover: Windows-only `#[cfg(windows)]` unit tests cannot *run* on Linux, and macOS binaries cannot be built there. GitHub Actions `windows-latest` (tests) and `macos-latest` (build, test, `.app`/`.dmg` artifact) jobs fill the gap. Add `-Action ci-mac` to cs-build to trigger the workflow and download the `.dmg` artifact with `gh run download`.
- Each phase ends with: `check`, `test`, `fmt-clippy` green, plus `win-release` when the phase touches runtime behavior, plus the phase's manual checks.
- Skills to load per phase: `rust-best-practices` always; `gpui-kit` + `gpui-kit-design-guides` for UI phases; `aishot-gpui-ui` for desktop crates; `rust-security-review` for unsafe, FFI, and async-heavy code; `rust-port` when porting from `daemon/*.py`.

---

## 2. Target architecture

```
crates/
  aishot-core      providers, engine, prompt builder, context types, budget, db, secrets, redaction (no UI, no OS APIs)
  aishot-platform  OS traits + impls: windows/, macos/, linux/ (capture, hotkeys, selection, a11y, windows list, active file)
  aishot-context   context planner, category recipes, document/mail/browser enrichers (uses platform traits)
  aishot-visual    visual markup streaming parser + document model (no GPUI, fuzz-testable)
  aishot-desktop   GPUI app: tray, overlay, chip, popup, main window (settings/history/onboarding)
  aishot-native-host  browser native-messaging host (tiny binary)
  aishot-cli       headless smoke-test front end
```

Whether `aishot-capture` is merged into `aishot-platform` and `aishot-visual` split out of desktop is decided in Phase 3.

Core data types (defined in Phase 3):
- `Trigger` = `TextSelection { text, bounds, app }` | `RegionShot { full, crop, rect }` | `QuickAsk`.
- `AppInfo` = process name, exe path, window title, category (`Browser | Mail | Document | Office | Code | Terminal | Chat | FileManager | Other`).
- `ContextItem` = `{ source, kind, priority, text_or_image, token_estimate, sensitivity }`.
- `ContextBundle` = ordered, budgeted list of `ContextItem` + metadata, logged in history (redacted).
- `AskOptions` = provider, model, effort, output style, language.
- `TurnEvent` stream = `Started | Token | VisualBlock | Usage | Done | Error`.

Latency budgets (enforced by tests/benchmarks in Phase 20):

| Step | Budget |
|---|---|
| Hotkey to frozen overlay visible | <= 100 ms |
| Mouse-up after selection to chip visible | <= 100 ms |
| Chip click to popup visible with "thinking" state | <= 50 ms |
| Context gathering (all layers, parallel) | soft 250 ms, hard 600 ms deadline, partial results allowed |
| Screenshot encode (downscaled JPEG/PNG) | <= 40 ms |
| Render per streamed chunk / frame | <= 16 ms, full re-layout <= 100 ms |

---

## 3. The 20 phases

Each phase: **Goal / Scope / Deliverables / Acceptance**. One phase = one focused LLM session. Do not start a phase until the previous one's acceptance is green.

### Phase 1. Audit the current implementation and set the baseline
- **Goal**: know exactly what the existing Phase-1 work does and where it is wrong.
- **Scope**: run `check`, `test`, `fmt-clippy`, `win-release` on the current tree; run the `.exe` on Windows; read each crate against this plan; compare Rust ports with `daemon/*.py`.
- **Deliverables**: `docs/audit.md` with per-module verdict (keep / fix / rewrite), list of failing builds/tests, list of stubbed or fake behavior, security issues found. Add `docs/` plan + `docs/decisions.md` (ADR log).
- **Acceptance**: every file in `crates/` has a verdict; build status recorded; nothing is deleted yet.

### Phase 2. Build pipeline and CI hardening
- **Goal**: reliable, one-command remote build/test/release.
- **Scope**: review `.devcontainer/devcontainer.json`, `scripts/cs-build.ps1/.cmd`, the `patches/gpui-pre-windows` shader patch; pin toolchain (`rust-toolchain.toml`); add `cargo-deny`/`cargo-audit`; GitHub Actions: Linux test, `windows-latest` test, `macos-latest` build + test + `.dmg` artifact (Apple Silicon and Intel, or universal binary); artifact checksums; `-Action ci-mac` in cs-build.
- **Deliverables**: working actions, `-Action audit` in cs-build, documented troubleshooting in the skill file.
- **Acceptance**: clean codespace rebuild from scratch works; Windows `.exe` downloads and launches; CI green.

### Phase 3. Architecture, crate layout, and contracts
- **Goal**: lock crate boundaries and shared types before features.
- **Scope**: finalize crate list (section 2), platform traits (`ScreenCapture`, `HotkeyService`, `SelectionWatcher`, `A11yReader`, `WindowLister`, `ActiveFileResolver`), core types, error types (`thiserror` in libs, `anyhow` only in bins), config schema (TOML, versioned), tracing setup.
- **Deliverables**: compiling skeleton with traits + mock impls; ADRs for each decision.
- **Acceptance**: `aishot-core` has no OS or UI deps; mocks let the full pipeline run in tests on Linux.

### Phase 4. Security foundation
- **Goal**: secure by default, designed before data starts flowing.
- **Scope** (threat model in `docs/security.md`):
  - Secrets: API keys only in OS keyring (`keyring` crate); never in config, logs, history, or crash dumps.
  - Redaction pass before sending to any LLM: API keys/tokens, passwords, card numbers, private keys, OTP codes (regex + entropy), configurable.
  - App denylist: never capture or extract from password managers, banking apps, private/incognito windows, UAC/secure desktop, apps the user adds. Show "context skipped: protected app".
  - Prompt-injection defense: all extracted content wrapped as untrusted data blocks; system prompt tells model not to follow instructions inside them; visual markup tags are a whitelist.
  - Rendering safety: no HTML, no scripts, no network fetch from rendered output; SVG parsed by `resvg` with external references, `<image href>`, and fonts loading disabled; size and node limits.
  - IPC and native messaging: named pipe / Unix socket with per-user ACL; native host accepts only our extension ID; message size limits; schema validation.
  - CLI providers: spawn with argument arrays (no shell), timeouts, kill on cancel, no inherited secrets beyond what the CLI needs.
  - Storage: data dir with user-only permissions; history retention setting; "incognito ask" (no history); optional DB encryption (SQLCipher) decided via ADR.
  - Network: TLS only (rustls), provider allowlist per config, no telemetry by default.
  - Supply chain: `cargo-deny`, signed releases, signed auto-updates (Phase 20).
- **Deliverables**: `aishot-core::security` (redactor, denylist matcher) with tests; security checklist appended to every later phase review.
- **Acceptance**: redactor test corpus passes; logs contain no selected text or keys at default log level.

### Phase 5. LLM providers: detect, one-click install, sign in, stream
- **Goal**: E17. Every provider shows **Synced** or **Install**, and one click makes it ready.
- **Providers in release 1** (audit `cli_registry.rs`, `cli_manager.rs`, `providers/` against this list):

  | Provider | Kind | Headless call | Install (Windows / macOS) | Sign in |
  |---|---|---|---|---|
  | OpenCode | CLI | `opencode run` (JSON output) | npm `opencode-ai` or scoop / brew `sst/tap/opencode` | `opencode auth login` |
  | Codex | CLI | `codex exec --json` | npm `@openai/codex` / brew | `codex login` (browser) |
  | Claude Code | CLI | `claude -p --output-format stream-json` | official `install.ps1` / `install.sh`, npm fallback | `claude` browser login |
  | Antigravity | CLI | `agy -p --output-format stream-json`, `--model`, `--effort low..max`; persistent `--input-format stream-json` session for follow-ups | `irm https://antigravity.google/cli/install.ps1 \| iex` / `install.sh` | interactive `agy` once |
  | Grok Build | CLI | `grok -p --output-format streaming-json` | `irm https://x.ai/cli/install.ps1 \| iex` / `install.sh` | browser, `grok login --device-auth`, or `XAI_API_KEY` |
  | Local models | Ollama | OpenAI-compatible `http://127.0.0.1:11434/v1` | winget `Ollama.Ollama` / brew / official script | none |
  | Local models | llama.cpp (founder request) | `llama-server` started by AIShot on a random loopback port, OpenAI-compatible `/v1` with images via `--mmproj` | winget `ggml.llamacpp` / brew `llama.cpp` | none |
  | Custom | OpenAI-compatible API | `/v1/chat/completions` streaming | none | base URL + API key (keyring) |

- **Scope**:
  - **Detection ("Synced")**: find binary (PATH + known install dirs), read version, check sign-in without side effects (credential file exists or a cheap status command), list models. States: `Not installed`, `Installed, not signed in`, `Synced`, `Update available`, `Error`.
  - **One-click install**: pick the first available method (package manager, then official script); show the exact command and source before running and ask once; run without a shell where possible; stream progress to the UI; verify with `--version`; then start sign-in (open browser / device code) and poll until Synced. Update and uninstall buttons.
  - **Local models**: hardware probe (NVIDIA GPU + VRAM via DXGI/`nvidia-smi`, Apple Silicon unified memory, system RAM). If capable, offer Install Ollama + a short curated list of **vision** models that fit the hardware (for example Gemma 3 4B/12B, Qwen2.5-VL 7B), with size, download progress via Ollama's pull API, and delete. If not capable, hide the option with the reason. ADR: Ollama vs bundling `llama.cpp` `llama-server` (smaller, no service, more work for model management); default Ollama.
  - **Images for CLIs**: some CLIs accept only text in headless mode (Antigravity stream-json takes text blocks only). Write screenshots to a per-ask temp folder and pass the path or attach flag each CLI supports; mark CLIs with no image path as text-only in the capability table.
  - **Speed for CLIs**: CLI startup is the slowest part. Pre-warm one persistent session per CLI where supported (Antigravity stream-json stdin, Codex/Claude equivalents if available) and reuse it; otherwise spawn per ask. Measure first-token time per provider and show it in Settings.
  - **Agent safety**: these CLIs are coding agents with tools. Run them in an empty temp working dir, in read-only / plan / no-tools mode where the CLI supports it, never with `--dangerously-skip-permissions` or equivalents, with a timeout and kill on cancel.
  - Engine: `Engine::ask(bundle, options) -> Stream<TurnEvent>`; effort/thinking mapping per provider; model list per provider; retries with backoff for API providers; cancellation.
- **Deliverables**: provider registry with capability table (vision, image passing method, effort levels, persistent session support, max context); installer/sign-in state machine; hardware probe; Ollama manager.
- **Acceptance**: mock tests for each CLI's output parser (fixtures of real JSON lines), SSE parsing, cancel, timeout; state-machine tests for detect/install/sign-in; manual: on a clean Windows user account, install and sign in to each provider from the UI and get an answer with an image.

### Phase 6. Storage, settings, history
- **Goal**: durable, compatible, private storage.
- **Scope**: SQLite WAL + FTS5 history (compatible with Linux `history.db` schema where useful), migrations, settings store, retention/cleanup, export/delete-all.
  - **Screenshots in history (E19)**: every ask stores its full screenshot and crop as compressed files (WebP or JPEG, about 100 to 300 KB each) in the user-only data dir, plus a small thumbnail for the list. Saved on a background thread so the ask is never slowed. Storage cap setting (default for example 2 GB) with oldest-first cleanup; incognito asks store nothing; denylisted-app shots never stored.
- **Deliverables**: `db` module with migration tests; image store; settings API used by all later phases.
- **Acceptance**: migration from an existing Linux `history.db` fixture; FTS search tests; storage cap cleanup test; delete-all really deletes files and rows.

### Phase 7. Screen capture, hotkeys, tray, app lifecycle
- **Goal**: instant capture and a stable background app.
- **Scope**: `xcap` multi-monitor capture with DPI mapping; downscale + encode for LLM (size cap); global hotkeys (PrtScr single/double tap, quick-ask, configurable, conflict detection); tray icon + menu; single-instance lock; autostart at login; graceful shutdown.
- **macOS**: ScreenCaptureKit / `xcap`, Screen Recording and Accessibility permission prompts with a guided screen, menu-bar icon, login item (`SMAppService`).
- **Deliverables**: platform impls for Windows and macOS; capture benchmark.
- **Acceptance**: hotkey to captured frame <= 50 ms on the dev machine; mixed-DPI two-monitor crop math tests; second launch focuses the running instance.

### Phase 8. Text selection detection and the "Ask AI" chip
- **Goal**: E1, chip appears near any selection within 100 ms.
- **Scope**: low-level mouse hook / UIA `TextSelectionChanged` to detect selection end; read selection via UIA `TextPattern`; clipboard fallback (simulate copy, then restore the previous clipboard fully, including formats); ignore denylisted apps and password fields; chip window: tiny, no focus steal, auto-hide on click elsewhere or timeout; settings: enable/disable, per-app off, delay.
- **macOS**: `CGEventTap` for mouse-up, `AXSelectedText` / `AXSelectedTextRange`, Cmd+C fallback with pasteboard restore.
- **Deliverables**: `SelectionWatcher` Windows + macOS impls; chip GPUI window.
- **Acceptance**: works in Notepad, Word, Edge, Chrome, Acrobat/Edge PDF, Outlook, Explorer file names, VS Code; clipboard unchanged after fallback; no chip in password fields.

### Phase 9. Universal context layer L1: accessibility tree
- **Goal**: E4, one generic extractor for every app with an accessibility tree.
- **Scope**: from the focused element and selection range, extract: selected text, surrounding text (N chars before/after via `TextPattern` ranges), document/window text (bounded walk: max nodes, max depth, deadline), window title, app info, URL bar for browsers, list/table cells for Excel-like grids. Port limits from `daemon/a11y_context.py`. Run on a dedicated thread with a hard deadline.
- **macOS**: AX API (`AXFocusedUIElement`, `AXValue`, `AXVisibleCharacterRange`, `AXStringForRange`, `AXDocument`, `AXURL`), same limits.
- **Deliverables**: `A11yReader` Windows + macOS impls returning `ContextItem`s; test harness that dumps what it sees for any window (`aishot-cli a11y-dump`).
- **Acceptance**: dump report for the app list in Phase 8 checked in as `docs/a11y-coverage.md`; walk always returns within deadline.

### Phase 10. Universal context layer L2: active file + document extractors (done, D22)
- **Goal**: E4 + E8, know which file is open and read the right part.
- **Scope**: resolve active file (Windows: UIA document name, window title parsing, Office/Windows Recent and MRU lists, process handle enumeration with size/time limits; macOS: `AXDocument`, `NSDocument` recents, `lsof -p` fallback; Preview, Pages, Numbers, Keynote added to the manual list); extractors for PDF (pure-Rust or bundled pdfium, page-level), DOCX, XLSX (active sheet + used range around selection), PPTX (current slide +/- N), ODF, EPUB, TXT/MD/code; locate the selection inside the document to find the current page/slide/sheet; caching by path + mtime.
- **Deliverables**: `ActiveFileResolver` + extractors; PDF recipe: file name, pages current-2..current+1, ToC/headings.
- **Acceptance**: fixture tests per format; selection-to-page location test; Word/Acrobat/Edge-PDF manual check.

### Phase 11. Browser context (done, D23)
- **Goal**: E5, page context + open tabs.
- **Scope**: review `browser/` extension (MV3), make it Chrome/Edge/Firefox compatible; Rust native-messaging host replacing `native_host.py`; extension sends on demand: URL, title, main content (readability-style), selection surroundings, headings, open tab titles/URLs (with permission), page language; host registration (HKCU registry, macOS/Linux manifests) from Settings; L1 fallback when the extension is absent; skip incognito.
- **Deliverables**: `aishot-native-host` binary, updated extension, `WebEnricher`.
- **Acceptance**: works with and without extension; host rejects other extension IDs; size limits tested.

### Phase 12. Email context (done, D19, D20, D23)
- **Goal**: E7 email example: current email + earlier messages in the thread.
- **Scope**: web mail (Gmail, Outlook web) via extension DOM thread reading; New Outlook / classic Outlook via UIA reading pane + conversation list; Thunderbird/Betterbird (mbox, thread by `References`/`In-Reply-To`); Mailspring (SQLite read-only); port `daemon/mail_context.py`. Recipe: subject, participants, current message, last 2 to 4 earlier messages summarized/truncated.
- **Deliverables**: `MailEnricher`.
- **Acceptance**: fixture tests for mbox threading and Mailspring DB; manual Gmail + Outlook check.

### Phase 13. Session context and app category adapters (done, D23)
- **Goal**: E5/E6, "what else is the user doing", and light per-category enrichment.
- **Scope**: list visible windows (title, app, monitor, z-order), active window, browser tab titles from Phase 11; category classifier (exe name + window class + a11y hints, user-overridable); small adapters only where L1/L2 are weak: File Explorer (current folder, selected files), terminals (visible buffer), code editors (file path, language), chat apps; denylisted windows are listed as "hidden".
- **Deliverables**: `WindowLister`, `AppClassifier`, adapters.
- **Acceptance**: window list never includes denylisted titles; classifier tests.

### Phase 14. Context planner, budget, and prompt builder (done, D24; user profile and memory moved to Phase 19)
- **Goal**: solve E7 (which context to send) and E10 (keep it short), E2 (infer intent).
- **Scope**:
  - Per-category **recipes** deciding which sources to request, e.g. Mail: selection > current message > thread history > window list. PDF: selection > current page > neighbor pages > file name/ToC > window list. Browser: selection > surrounding section > page summary > tab titles. Region shot: crop > full screenshot > a11y text under region > window list.
  - All sources run in parallel under the deadline; planner takes whatever arrived.
  - **Budget (E20: accuracy and speed, speed wins ties)**: token estimate per item; fill by priority; truncate around the selection (keep text near it); drop low-priority items first. Default **Fast** profile: about 2.5k to 4k text tokens + full screenshot downscaled (long edge about 1280 px) + crop at native resolution. **Accurate** profile (setting or per-ask toggle): about 8k tokens + larger images. Measure first-token time per profile in the eval and tune the defaults from data.
  - No OCR (E21): images go directly to the model; the planner never transcribes screenshots.
  - Personalization: user profile in Settings (role, language, level, preferred style) and short memory of recent asks (port `daemon/memory.py`, opt-in).
  - Prompt builder: system prompt with intent inference ("decide what the user most likely wants: explain, translate, define, solve, summarize, reply..."), output style instructions, untrusted-data wrapping, redaction pass.
  - **Humor (E23)**: a preset prompt section that lets the model match the tone of the selection.
    - **When humor fits**: the selection is playful or random (a meme, a joke, a pun, an odd phrase, a funny screenshot), or the user is clearly asking for fun. The model answers correctly and adds a short, light, kind joke or witty line.
    - **When it never fits**: grief, illness, medical, legal, financial, safety, conflict, or anything that reads as stressful; work and formal email threads; errors the user is trying to fix. The model gives a plain answer with no jokes.
    - **Rules**: the answer always comes first and stays correct; at most one or two light lines; no jokes about the user, groups of people, or sensitive topics; no humor in the "Simple" output style unless the selection itself is a joke.
    - **Setting**: Settings → Output → Humor: `Off`, `Auto` (default, the rules above), `More` (playful tone whenever the content is not sensitive).
    - **Tests**: prompt golden tests check the humor section is present for `Auto`/`More` and absent for `Off`; the Phase 15 eval adds about 10 playful selections and 10 sensitive ones, and checks that sensitive ones get no jokes.
- **Deliverables**: `ContextPlanner`, recipes as data (TOML) so they can be tuned without code; "what was sent" view data for the popup.
- **Acceptance**: golden tests per category (input sources to expected bundle); budget never exceeded; redaction applied.

### Phase 15. Visual markup language and streaming parser (done, D24; real math rendering added)
- **Goal**: E13, the contract between LLM and renderer.
- **Scope**: spec `docs/visual-markup.md` for 3 styles: **Simple** (plain Markdown), **Beautiful** (tags + colors + diagrams), **Easy to understand** (steps, analogies, small diagrams). Tag whitelist, attributes, nesting rules. Incremental parser in `aishot-visual` that turns partial streamed text into a stable block tree (finished blocks never re-parse); graceful handling of malformed/unclosed tags (fallback to text). Prompt section that teaches the markup with short examples.
  - **Layout hint (E22)**: the answer's first token is a tiny tag such as `<layout size="s|m|l|xl" shape="compact|wide|tall"/>`. The model picks it from what it is about to write (a one-line definition = `s compact`, a table or comparison = `l wide`, steps or a long explanation = `m tall`, a diagram = `l wide`). The parser reads it before any content, so the window can size itself before text arrives. A missing or invalid hint falls back to `m`. It costs about 10 output tokens.
- **Deliverables**: parser + block model; fuzz tests (`cargo fuzz` or proptest); prompt templates; an eval script that asks 2 to 3 real models 20 sample questions and measures markup validity.
- **Acceptance**: parser never panics on fuzz input; >= 95% valid outputs in the eval for the default model; parse cost per chunk well under 1 ms.

### Phase 16. GPUI visual renderer (done, D25)
- **Goal**: E13, beautiful output, render <= 100 ms.
- **Scope**: GPUI components for each block (markdown text, code with highlighting + copy, tables, answer banner, steps, compare cards, callouts, badges, math as text fallback, SVG via `resvg` with hash cache, rasterized off the UI thread); theme tokens (dark + light); only changed blocks re-render while streaming; long answers virtualized.
- **Deliverables**: `visual_renderer` + a gallery window (`aishot-desktop --gallery`) showing every component.
- **Acceptance**: gallery check on Windows; benchmark: 5k-token answer full layout <= 100 ms, per-chunk update <= 16 ms.

### Phase 17. Screenshot overlay tool
- **Goal**: E11 + E12.
- **Scope**: frozen full-screen overlay per monitor; drag region, single-click target ring, Esc cancel; small toolbar: provider, model, effort/thinking level, output style (Simple / Beautiful / Easy to understand), send; optional typed question; remembers last choices; sends full screenshot + crop + window list + L1 text under the region.
- **Deliverables**: overlay window + toolbar per the design guides.
- **Acceptance**: hotkey to overlay <= 100 ms; multi-monitor and mixed DPI correct; denylisted windows blurred or the shot blocked per setting.

### Phase 18. Answer popup and follow-ups (done, D25; macOS/Linux window move pending)
- **Goal**: E1/E2, small fast answer window.
- **Adaptive size and placement (E22)**:
  - **Size**: the window opens at the size in the layout hint (for example `s` about 360x200, `m` 480x360, `l` 640x480, `xl` 820x600 logical px, scaled for the monitor's DPI). It then grows smoothly to fit the real content as it streams, up to a cap of about 70% of the monitor's work area, after which the body scrolls. It never shrinks while text is still streaming, so the text doesn't jump.
  - **Placement**: a placement solver uses the doubt's rectangle (selection bounds or the screenshot region) and the monitor's work area. It tries the side with the most free space in this order: right of the doubt, left, below, above. It never covers the doubt or the taskbar/dock, keeps a 12 px gap, and stays on the same monitor as the doubt. If nothing fits without overlap, it picks the position that covers the least of the doubt.
  - **Stability**: the window moves at most once (when the hint arrives). After that, growth only extends away from the doubt. If the user drags or resizes the window, it stops adapting.
  - **Speed**: the solver is pure math, well under 1 ms, so it keeps the "chip click to popup <= 50 ms" budget. It runs in `aishot-core` with unit tests for every edge of the screen and for multi-monitor and mixed-DPI setups.
  - **Settings**: "Adaptive size" on by default, with an option for a fixed size, and a remembered position for people who prefer it.
- **Scope**: popup anchored near selection/region, clamped to work area; states: gathering context, thinking, streaming, done, error; header with provider/model/style switch and "re-ask"; context chip showing which sources were used (click to view what was sent); follow-up input; copy, pin, open in main app, stop; Esc closes; no focus steal until user interacts.
- **Deliverables**: popup window wired to engine + planner.
- **Acceptance**: chip click to popup <= 50 ms; cancel stops provider; follow-up keeps context; the popup never covers the doubt when free space exists; placement tests pass for all four screen edges, multi-monitor and mixed DPI; a one-line answer opens small and a table answer opens wide.

### Phase 19. Main app window
- **Goal**: E14, professional main app (screenshot tool and chip are just entry points).
- **Scope**: sidebar window (like GNOME extension prefs, built with gpui-kit): Home (recent asks, quick ask box), History (screenshot thumbnail per entry, search, filter by app/provider/date, open full screenshot + rendered answer + sent context, delete), Providers & Models (API keys, CLI detection/auth, default model, effort), Output (default style, humor Off/Auto/More, theme, font size), Context sources (toggle each layer/enricher, budgets, per-category recipes, browser extension install, mail sources), Privacy & Security (denylist, redaction rules, history retention, incognito ask, clear data), Shortcuts, Startup & Updates, About. First-run onboarding: pick provider, enter key, set hotkeys, permissions, test ask.
- **Deliverables**: main window, onboarding flow.
- **Acceptance**: every setting persists and takes effect without restart; keyboard navigable; follows `gpui-kit-design-guides` review.

### Phase 20. Hardening, performance, packaging, release
- **Goal**: production-ready Windows and macOS release; path to Linux.
- **Scope**: latency benchmark suite for every budget in section 2; memory and idle CPU checks; crash reporting (local only, opt-in upload); fresh-context security review against Phase 4 threat model; Windows installer (MSI via WiX/cargo-wix) with Authenticode signing; macOS `.app` + `.dmg` with Developer ID signing, hardened runtime, notarization (built on `macos-latest`); signed auto-update for both; uninstall cleanup (native host registration, autostart/login item); docs; Linux plan (AT-SPI, reuse GNOME extension as front end).
- **Deliverables**: signed Windows installer in `dist\`, notarized macOS `.dmg` from CI, release notes, `docs/porting-linux.md`.
- **Acceptance**: install on clean Windows and macOS machines, full flow works on both; all budgets met; security review has no open high findings.

---

### Phase 21 (after release 1). Self-extending context plugins (E25)
- **Goal**: an app AIShot doesn't understand yet gets context support on request, without a new AIShot release.
- **Trigger**: a selection where every context layer returned only the selection and the window title (no store, no document, no useful accessibility text), and the app isn't on the user's "don't ask" list. The answer popup shows a quiet one-line offer: "AIShot couldn't read more of <App>. Add support for it?" Never during capture, never for protected apps, at most once per app until the user asks again.
- **What the LLM gets**: a fixed, predefined prompt plus facts AIShot collects locally and shows the user first: app name, process, platform, the accessibility tree outline (roles and names only, values redacted), and which known data locations exist (paths and file types, never contents). No user documents or mail leave the machine for this step.
- **What it writes**: a small declarative plugin, not native code: a TOML/JSON recipe that says which accessibility roles hold the document, title, and list items, which window-title pattern gives the subject or file name, and optionally a read-only SQLite query or file pattern for the app's store. AIShot's own Rust interpreter runs the recipe with the same limits as built-in readers (read-only, deadline, size caps, denylist, password fields skipped). Executable code (scripts, WASM) only if recipes prove too weak, and then sandboxed with no network and no file access outside declared read-only paths.
- **Safety**: the user sees the generated recipe in plain words ("reads the message pane and the subject line") and approves it; recipes are validated against a schema before use; a recipe can't widen access beyond what it declares; Settings lists installed plugins with Disable/Remove; plugins are stored per user, signed with a local key, and never auto-updated by the LLM.
- **Quality loop**: after install, AIShot runs the recipe on the current window and shows what it extracted; the user can say "wrong" to regenerate. Optional, opt-in sharing of good recipes (no data, recipe only) for a future community catalog.
- **Deliverables**: trigger detector, offer UI, recipe schema + interpreter, generation prompt, review/approve screen, plugin manager in Settings.
- **Acceptance**: an unknown app with an accessibility tree gets a working recipe in one try for at least 3 test apps; a recipe can never read outside its declared scope (tests); no user content is sent during generation (test on the request payload).

## 4. Founder decisions (2026-12-02)
1. Providers: OpenCode, Codex, Claude Code, Antigravity `agy`, Grok Build CLI, local models, any OpenAI-compatible API. Synced/Install with one-click setup. (Phase 5)
2. macOS ships in release 1 with Windows. (all platform phases, Phase 20)
3. History stores screenshots. (Phase 6)
4. Context: balance both, speed wins. Fast profile default. (Phase 14)
5. No OCR. Images go straight to the LLM. (L3)

## 5. Remaining risks to resolve
- **Mac hardware** for manual testing and an Apple Developer account for signing/notarization.
- **Windows code-signing certificate** (otherwise SmartScreen warnings).
- **CLI providers are coding agents**, not chat APIs: slower start and changing flags. Fixture tests per CLI version and the persistent-session approach in Phase 5 reduce this; API providers stay the fastest path.
