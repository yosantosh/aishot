# Phase 1 audit (2026-12-02)

Baseline of the code in `crates/` before the rebuild described in `docs/plan.md`. Nothing was changed or deleted in this phase.

## Build baseline (GitHub Codespace via `scripts/cs-build.cmd`)

| Check | Result |
|---|---|
| `-Action check` | Pass |
| `-Action test` | Pass: 34 tests (core 18, context 10, capture 4, desktop 2, cli 0) |
| `-Action fmt-clippy` | Pass, no warnings |
| `-Action win-release -DownloadExe` | Pass: `dist/aishot-desktop.exe` (23.5 MB), `dist/aishot.exe` (6.6 MB) |
| Launch `aishot-desktop.exe` on Windows | Starts and stays running (about 60 MB RAM after 6 s) |
| `aishot.exe status` | Works. Detects OpenCode v2.4.3 as ready, Claude Code not installed |

Pipeline issue: `cs-build.ps1:54` fails the whole run on a transient `gh api ... unexpected EOF`. A retry succeeded. Fix in Phase 2 (retry with backoff).

Test coverage is thin: 0 tests for the CLI, 2 for the desktop app, none for streaming parse in chunks, none for OS code.

## Verdict summary

| File | Verdict | Main reason |
|---|---|---|
| **aishot-core** | | |
| `providers/mod.rs` | keep | Trait, `TurnEvent`, `Cancel` match the plan |
| `providers/stream.rs` | keep | Pure parsers with fixtures. Copilot treats any non-JSON line as answer text (L257) |
| `providers/cli.rs` | fix (high) | Codex resume broken (L149-154), sandbox lost on resume (L139), prompt as argv (flag injection, 32k limit) (L199, L233), Antigravity uses `--dangerously-skip-permissions` (L165), unbounded line/stderr reads (L329, L334), Grok uses `streaming-messages-json` while current docs show `streaming-json` (L207, L219); verify against installed `grok` 2.x |
| `providers/openai_compat.rs` | fix | UTF-8 split across chunks corrupted (L246), unbounded buffer (L246-248), no request timeout (L211), blocking image read in async (L198), no custom base URL |
| `process.rs` | fix | Possible stdin/stdout deadlock (L169-173), unbounded output buffer (L173-179) |
| `cli_registry.rs` | keep | Antigravity has no install method (L314-316); add Grok/agy official installers; verify brew names (L283, L388) |
| `cli_manager.rs` | fix | Blocking FS in async (L45, L80); unclear auth errors shown as "not signed in" (L183-190) |
| `engine.rs` | fix | Message stuck in `streaming` if provider unknown (L273-280); resume ids reused across providers (L266-272); sync keyring in async (L78, L117) |
| `db.rs` | keep | Schema compatible with Linux `history.db`, WAL + FTS5. Sync mutex in async (L148); FTS row rebuilt every message (L299) |
| `secrets.rs` | fix (high) | `AISHOT_SECRETS_FILE` enables plaintext key store (L6-12) with default permissions (L31); corrupt file wipes all keys (L27) |
| `prompt.rs` | keep + fix | Tags present. Untrusted text inserted without escaping, so `</selected_text>` breaks structure (L177, L192, L226, L236, L256, L311) |
| `images.rs` | fix | Panic when click is outside the image (L95-102); no decode size limit (L130, L133) |
| `doc_context.rs` | fix (high) | Uncapped zip entry reads (zip bomb) (L162-167); uncapped text/CSV reads (L403, L555); `pdftotext` with no timeout and no `--` (L133-140); overflow in `col_index` (L303) |
| `error.rs` | fix | Loose substring matching of `401`/`429` etc. misclassifies errors (L63-128) |
| `models.rs` | keep | Regex compiled per call; Claude models hard-coded |
| **aishot-context** | | |
| `lib.rs` | fix | All sources run serially and synchronously (L32-69); should run in parallel under one deadline |
| `a11y.rs` | fix | Deadline starts after UIA init (L140-149) and is not enforced inside single calls (L185); no password-field check (L194); falls back to another app's focus (L144); no macOS |
| `active_doc.rs` | fix (high, security) | Window title used as path: absolute or `..\` names from a web page title read arbitrary files (L60-73, L113-117); `lsof` without timeout; no Windows PID-to-file resolution |
| `mail.rs` | fix | No Outlook reader (L58 maps it, nothing reads it); match check always true (L406); folded headers not handled (L463); Mailspring SQL is safe |
| `web_store.rs` | fix (high, security) | No extension ID/origin check; `background.js` accepts any message; tab title match with no minimum length (L158); `edge` matches `knowledge` (L39); full URL with query tokens sent (`content.js:76`); no Windows/macOS native host (`native_host.py` is Linux-only) |
| `windows_enum.rs` | fix | Win32 path is sound; non-Windows reports no focused window (L89) |
| **aishot-capture** | | |
| `screen.rs` | fix | `scale_factor` ignored in monitor pick and crop (L45-87); one monitor failure drops all (L25) |
| `hotkey.rs` | fix | Registration failures return `Ok` (L62-66); double tap opens overlay first (L37); no macOS key |
| `selection.rs` | rewrite | Returns old clipboard as the selection when copy fails (L66-72); restores text only, loses images/files (L60-69); fixed 65 ms sleep; no password check; no Ctrl+C on macOS/Linux |
| **aishot-desktop** | | |
| `visual_parser.rs` | rewrite scanner | Re-parses and lowercases the whole text every token (L180, L197, L232); `>` inside attributes breaks it (L220); no badge element; keep helpers + tests |
| `visual_renderer.rs` | fix | Full re-parse and new `TextView` per block every frame (L17-25); resvg on UI thread (L181); compare cards do not wrap |
| `svg_render.rs` | fix (security) | System fonts loaded on UI thread (L14); external refs not explicitly disabled (L54); no input size/node limit (L58); cache can hold about 430 MB (L12, L85) |
| `capture_overlay.rs` | fix | Full-frame clone and crop/encode/file write on UI thread (L104, L163-171); one monitor only; no effort or output-style controls |
| `popup_window.rs` | fix | Streaming bridge and cancel are good. Pin is a stub (L459); not clamped to screen (L102); DB read on UI thread (L220) |
| `history_window.rs` | fix | FTS query on UI thread every keystroke (L58-76); no screenshots |
| `settings_window.rs` | fix | Keyring write on UI thread (L124); only a Rich toggle, no Simple/Beautiful/Easy or effort |
| `app_state.rs` | fix (high, security) | Localhost TCP IPC (`127.0.0.1:48921`) with no auth, no read cap, no timeout (L134-150): any local process can inject web context or hang the listener |
| `main.rs` | fix | Capture/selection run on UI thread (L92-120); hotkey errors swallowed (L186); no main window; 35 ms polling loop |
| `theme.rs` | keep | |
| **aishot-cli** | | |
| `main.rs` | keep | No connect timeout (L111); add `--help` |
| `patches/gpui-pre-windows` | keep, document | Vendored Zed `gpui_windows` with precompiled shaders so cross-builds skip `fxc.exe`. Diff vs upstream not documented; record it in Phase 2 |

## Gaps against the plan (missing entirely)

- ~~Platform traits and mock impls (Phase 3).~~ Done in Phase 3: `aishot-platform` with `ScreenCapture`, `WindowLister`, `SelectionReader`, `Platform::native()` and `Platform::mock(...)`. The UI-thread blocking calls are still there; they move off the UI thread in Phases 7 and 8.
- Any macOS accessibility, selection, or permission code.
- Security module: redaction, app denylist (password managers, incognito), untrusted-data wrapping.
- "Ask AI" selection chip window.
- Main app window; overlay per monitor; effort and output-style controls.
- Screenshots in history.
- Windows/macOS browser native-messaging host.
- Outlook mail reader.
- Context planner with recipes and token budget; parallel source gathering.
- Ollama hardware probe and model manager; custom OpenAI-compatible base URL.
- Grok and Antigravity one-click installers.
- Incremental streaming parser; render benchmarks.

## Security findings to fix first (Phase 4 input)

All nine were fixed in Phase 4. Rules and tests: `docs/security.md`.

1. ~~`app_state.rs` unauthenticated localhost IPC.~~ Random port + 244-bit token in a user-only `ipc.json`, read timeout, size cap, one thread per connection (`aishot-context/src/ipc.rs`).
2. ~~`active_doc.rs` path traversal from window titles.~~ Only plain file names that resolve inside the folder (`security::fs::join_inside`).
3. ~~`web_store.rs` / `browser/*` no sender or extension-ID check; URLs with tokens.~~ Native host checks the caller extension ID; background script checks the sender and caps fields; query strings and fragments are stripped; no incognito.
4. ~~`doc_context.rs` zip bomb and unbounded reads.~~ 32 MB per zip entry, 8 MB per text file, `pdftotext` with `--` and an 8 s timeout, column overflow fixed.
5. ~~`secrets.rs` plaintext key file via env var.~~ Keychain only; tests use an in-memory store.
6. ~~`cli.rs` `--dangerously-skip-permissions` for Antigravity; prompt passed as argv.~~ Flag removed and banned by a test; Codex resume keeps `read-only`; prompts starting with `-` can't become flags.
7. ~~`svg_render.rs` no explicit external-ref block, no size limits.~~ Size and element caps, `<image>`/`<foreignObject>`/`<script>`/external `href` rejected, image resolver disabled, cache capped.
8. ~~`prompt.rs` unescaped untrusted text.~~ All screen, file, page, and mail text is redacted and wrapped in `<untrusted_data>` blocks that can't be closed from inside.
9. ~~No password-field check in `a11y.rs` and `selection.rs`.~~ UIA `IsPassword` checked; unknown means skip. Protected apps (password managers, private browsing) give no context.

## What to keep as a base

`providers/mod.rs`, `providers/stream.rs`, `db.rs`, `cli_registry.rs`, `models.rs`, `theme.rs`, the Win32 part of `windows_enum.rs`, the popup streaming bridge in `popup_window.rs`, the Mailspring reader, the bounded walk limits in `a11y.rs`, and the `cs-build` pipeline with the shader patch.
