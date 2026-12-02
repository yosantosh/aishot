# Decision log

Short records of decisions. Newest last. Format: date, decision, reason, consequences.

## D1 (2026-12-02) LLM emits visual markup, not GPUI code
- **Reason**: GPUI is compiled Rust; runtime code cannot be compiled in 100 ms, and running model code is unsafe.
- **Consequence**: fixed tag whitelist parsed by `aishot-visual`, rendered by prebuilt components.

## D2 (2026-12-02) Context extraction in layers
- L1 accessibility tree, L2 active file + parsers, L3 screenshot images. Browser and mail readers are optional enrichers.
- **Reason**: no single OS API covers every app; this covers unknown apps without per-app code.

## D3 (2026-12-02) No OCR
- Founder decision. Screenshots go to vision models as images.

## D4 (2026-12-02) Windows and macOS in release 1
- Founder decision. macOS built and tested on GitHub Actions `macos-latest`; manual tests need a Mac.

## D5 (2026-12-02) History stores screenshots
- Founder decision. Compressed images + thumbnails, background write, storage cap.

## D6 (2026-12-02) Context budget favors speed
- Founder decision. Default Fast profile (about 2.5k to 4k tokens), optional Accurate profile (about 8k).

## D7 (2026-12-02) Providers for release 1
- OpenCode, Codex, Claude Code, Antigravity `agy`, Grok Build, Ollama (local), custom OpenAI-compatible API. Synced/Install states with one-click install and sign-in.
- CLI agents run with tools disabled or read-only and never with skip-permissions flags.

## D9 (2026-12-02) Build pipeline and CI (Phase 2)
- Toolchain pinned to Rust 1.100.1 (`rust-toolchain.toml`); MSRV 1.89 (required by `zip` 9 and `rusqlite` 0.43).
- `cargo-deny` gates advisories, licenses, and sources (`deny.toml`). Workspace crates are `publish = false`.
- CI: Linux fmt/clippy/test, Windows test, cargo-deny on `main`, `phase-*`, and PRs. macOS only on `main` and on demand (10x minutes on private repos).
- Security upgrades found by the first audit: `zip` 2.6 to 9.9 (path/symlink and AES advisories), `quick-xml` 0.36 to 0.42 (DoS advisories), `rusqlite` 0.32 to 0.43 (bundled SQLite CVE). `doc_context.rs` ported to the new quick-xml API, with a test for entity and character references.
- Dependencies build without debug info in dev to keep the Codespace disk (32 GB) usable.

## D10 (2026-12-02) Adaptive answer window (founder idea E22)
- The LLM chooses a size class and shape with a `<layout size shape/>` hint as its first output; the app turns it into pixels.
- **Reason**: the model knows whether it will write one line or a table before it writes it. Letting it pick a class (not raw pixels) keeps the window correct on every monitor size and DPI, and lets the app keep control of placement.
- Placement is computed locally by a pure-math solver next to the doubt, never by the LLM: screen geometry is the app's job, and it must take well under 1 ms.

## D11 (2026-12-02) Crate layout and contracts (Phase 3)
- `aishot-capture` became `aishot-platform`, and the window list moved there from `aishot-context` (`windows.rs`). All OS services now live in one crate behind the traits `ScreenCapture`, `WindowLister`, `SelectionReader`, bundled as `Platform`. `Platform::native()` is used by the app; `Platform::mock(...)` lets the pipeline run in tests on any OS.
- Dependencies point one way: `aishot-core` (no OS or UI code) <- `aishot-platform` <- `aishot-context` <- `aishot-desktop`, `aishot-cli`.
- Shared ask types live in `aishot-core::context` (`Trigger`, `AppInfo`, `ContextItem`, `ContextBundle` with a token budget, `AskOptions`). Adaptive window math lives in `aishot-core::layout` (plan E22).
- User settings are a versioned `config.toml` (`aishot-core::config`): every field has a default, unknown keys are ignored, a newer version is refused instead of overwritten, saves are atomic.
- Libraries use `thiserror` error types; binaries use one logging setup (`aishot-core::logging`, `AISHOT_LOG`, stderr).
- `aishot-visual` (streaming parser) is not split out yet; that happens in Phase 15 when the parser is rewritten.
- Theme: OLED black canvas, white text, layered liquid glass (tint, sheen, rim light, shadow) on floating surfaces only, motion tokens. GPUI cannot refract the backdrop, so glass is drawn in-app; floating windows also use the OS blur (`WindowBackgroundAppearance::Blurred`). Vendored skills: `liquid-glass`, `motion-design`, `frontend-design` (see `.agents/skills/SOURCES.md`).

## D12 (2026-12-02) Humor (founder idea E23)
- A preset prompt section lets the model add light humor when the selection is playful, and forbids it for sensitive, serious, or work content. Setting: Off / Auto (default) / More.
- **Reason**: a quick doubt solver that answers a meme like a textbook feels robotic, but a joke on a medical or grief question is harmful. The model can judge tone from the selection and context, so the rule lives in the prompt, and the eval checks the sensitive cases.

## D13 (2026-12-02) Security foundation (Phase 4)
- Threat model and every rule with its enforcing code and test: `docs/security.md`.
- `aishot-core::security`: `redact` (secrets removed before any prompt), `Denylist` (password managers, private browsing, sign-in prompts give no context), `wrap_untrusted` (prompt-injection defense), `fs::join_inside` (untrusted file names).
- API keys: OS keychain only, no file fallback. If the keychain is unavailable, saving a key fails instead of writing it to disk.
- Browser link: native host checks our extension ID; the desktop app listens on a random localhost port with a per-run token in a user-only file. Chosen over named pipes / Unix sockets because it is one code path on all three OSes; the token gives the same protection against other local programs.
- CLI agents are never started with permission-bypass flags; a test enforces it for every CLI.
- Redaction uses fixed patterns (known key prefixes, `password: x`, Luhn-checked card numbers, OTP wording) rather than entropy guessing, to avoid removing normal text like hashes in code the user asks about. Users can add their own protected apps and title words.

## D14 (2026-12-02) Providers and local models (Phase 5)
- One status model for every Settings row (`aishot-core::setup`): Synced, Not installed, Not signed in, Needs API key, No model yet, Stopped, Not supported on this PC, Error; each state has one button. Install shows the exact command and its source domain before it runs.
- Grok Build and Antigravity now use their official installers (`x.ai/cli/install.ps1|sh`, `antigravity.google/cli/install.ps1|sh`). Grok headless uses the documented `-p`, `--output-format streaming-json`, `-r`, `--cwd`, `--no-auto-update`, and never `--always-approve`.
- **Two local engines, user's choice**: Ollama (background service, own model library) and llama.cpp (no service; AIShot downloads pinned GGUF + mmproj files from `ggml-org` on Hugging Face with SHA-256 checks and starts `llama-server` on a random loopback port with a random API key and `--offline`). llama.cpp was added on founder request; it is lighter (no always-on service) and suits low-end PCs.
- Hardware probe (`nvidia-smi`, Windows video controllers, `sysctl`/`/proc/meminfo`, Apple Silicon unified memory) decides which local models are offered. On this dev PC (7 GB RAM, AMD R4 iGPU) only the 2B models fit, with a CPU-speed warning.
- Effort (low/medium/high) reaches Claude Code (`--effort`), Codex (`model_reasoning_effort`), Antigravity (`--effort=`), and APIs (`reasoning_effort`); the selector is hidden for CLIs without one.
- Custom OpenAI-compatible providers: any base URL, HTTPS required unless the server is on localhost.
- Persistent CLI sessions (pre-warm) are deferred to Phase 18, where follow-ups are built and first-token time can be measured end to end.
- The macOS release workflow is manual-only until signed releases (Phase 20); `ci.yml` already tests macOS on every push.

## D15 (2026-12-02) Storage, history, and screenshots (Phase 6)
- `history.db` gets versioned migrations (`PRAGMA user_version`, now 2). They only add columns (`app_name`, `thumb_image_path`, `context_json`) and an index, so a database made by the Linux daemon upgrades in place and the daemon keeps working. Each migration is one transaction, and a half-applied one is finished on the next start. Verified on this PC's real `history.db`.
- History screenshots (E19): full screenshot, crop, and a 320 px thumbnail per ask, re-encoded as JPEG in `<data dir>/history/<session id>/` on a background thread. Stored copies are capped at 1600 px. Images are decoded with size and memory limits.
- Storage cap (default 2 GB) removes the oldest unpinned screenshots first and keeps the text. Retention (`privacy.retention_days`, default off) deletes old unpinned sessions. Orphan screenshot folders are swept at startup. All of this runs off the UI thread.
- Delete removes rows, the search entry, and only files inside AIShot's own history folder (paths the Linux daemon stored elsewhere are never deleted). Delete-all also checkpoints and vacuums the database so deleted text doesn't remain in free pages.
- Nothing is stored for protected apps or when screenshot history is off; "incognito ask" uses the same `skip` path and gets its button in Phase 18.
- History filters: search, app, provider, date, pinned (`Db::history`); the History window adopts them in Phase 19.
- Print Screen: Windows 11 gives the key to the Snipping Tool (`HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled`). Founder decision: keep PrtScr as the default. AIShot asks once, sets the value to 0, and stores the old value so Settings can restore it. Win+Shift+A always works. Shortcuts another app holds are recorded for Settings.
- Encrypted history (SQLCipher) is not used: the data folder is per-user, and full-disk encryption (BitLocker/FileVault) protects the disk. Reconsider if a "lock history" feature is requested.

## D16 (2026-12-02) Capture, hotkeys, tray, lifecycle (Phase 7)
- Capture, context reading, selection reading, and frame conversion run off the UI thread; the UI thread only opens windows. Monitors are captured in parallel (each thread opens its own monitor handle, since Windows handles aren't `Send`); one failing monitor no longer hides the others.
- Frames are shared (`Arc<Vec<u8>>`) between overlay, crop, and history instead of copied.
- One overlay per monitor, each sized in its own logical pixels (physical / that monitor's scale) and pinned to its display. The toolbar and focus go to the monitor under the mouse (fallback: active window). Esc or finishing closes all of them.
- Mouse-up bug (founder report): the overlay stayed in selection mode after release because it closed itself through its own window handle from inside its own event handler, which GPUI ignores. It now closes its own window directly and the others right after; release outside the window and a move with no button held also finish the selection, once.
- Closing the last window no longer quits AIShot (`QuitMode::Explicit`); it lives in the tray until Quit.
- Print Screen single vs double tap: a single press waits 300 ms for a possible second press, so a double tap opens only AI mode, never the overlay first.
- Win+Shift+A is taken by Windows on newer Windows 11 builds; AIShot falls back to Ctrl+Alt+A and records it. macOS uses Cmd+Shift+2 (no Print Screen key).
- Single instance: an OS file lock in the data folder; a second launch asks the first to show the quick-ask popup and exits.
- Start with Windows on by default (`HKCU\...\Run\AIShot` = `"<exe>" --background`, repaired if the exe moved); macOS LaunchAgent, Linux XDG autostart. `--background` starts in the tray without a window.
- `ui.motion = "system"` now follows the OS (Windows animation effects, macOS Reduce motion, GNOME animations).
- macOS: capture checks the Screen Recording permission first and shows the system prompt instead of failing silently.
- Measured on the dev PC (1 monitor, AMD R4): hotkey to frozen overlay ready 61–265 ms (most runs about 110 ms). The 100 ms budget isn't met on this low-end PC every time; Phase 20 measures it on typical hardware.

## D8 (2026-12-02) Rebuild on top of audited code
- Phase 1 audit (`docs/audit.md`) marks each file keep/fix/rewrite. Later phases rework code in place instead of deleting the tree.
