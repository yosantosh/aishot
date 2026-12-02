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

## D8 (2026-12-02) Rebuild on top of audited code
- Phase 1 audit (`docs/audit.md`) marks each file keep/fix/rewrite. Later phases rework code in place instead of deleting the tree.
