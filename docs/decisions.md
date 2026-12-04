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

## D18 (2026-12-03) Supporting context: AIShot fetches, the model may ask for more (hybrid)
- Founder report: Thunderbird and LibreOffice answers had only the selected line and window title; Notepad and Brave had rich context.
- Measured causes: Thunderbird exposes the open email over UI Automation, but mostly as `Group`/`Pane` elements the L1 reader skipped, and the walk stopped at 350 ms. Its mbox bodies are base64/quoted-printable, so the raw-text search never matched, and only the last 24 MB of a 69 MB Inbox was scanned. LibreOffice Writer exposes one UIA node with no text (its text is on IAccessible2), and an unsaved document has no file for L2.
- Decision (founder chose hybrid): AIShot fetches a fast first bundle itself: a fixed L1 reader (all text-bearing nodes, value/text patterns on any node, priority to the focused document), IAccessible2 for LibreOffice/Java/older apps, decoded mail threads, and the window screenshot as the universal fallback. The model may then ask for a specific extra source with a tag (`<need more="previous-pages"/>`), which AIShot fetches and appends. The model never gets its own file or shell tools (works with every provider, including local models and API keys; no file-access risk).
- Browsers keep their own path: L1 now, the extension in Phase 11.
- Built as Phases 9-12, starting with Thunderbird and LibreOffice.

## D23 (2026-12-04) Phases 11-13: browser context, webmail threads, session context
- Already in place before this step: the MV3 extension (`browser/`) capturing the section around a selection, the Rust native host (`aishot --native-host`), the token-protected localhost link to the app, the in-memory `WebContextStore`, caller-id checks, incognito skip, URL query stripping, and size-limit tests. All desktop mail readers (Phase 12) were done early (D19-D20).
- Phase 11 added:
  - One extension for Chrome, Edge, Brave, Chromium, Vivaldi, Opera, and Firefox (`browser_specific_settings.gecko.id = aishot@local`, `background.scripts` next to `service_worker`, `browser ?? chrome`). The CLI also starts as the host when Firefox calls it with the add-on id.
  - Page snapshots without a selection: readability-style main content (block with the most paragraph text and fewest links, no nav/header/footer/aside/forms), h1-h3 outline, language, and description, sent when the tab becomes visible or the SPA route changes. Quick Ask in a browser uses it (newest snapshot whose tab title matches the window). Kept 30 minutes, one per tab, RAM only.
  - Open tabs (`tabs` permission): title and origin + path only, never incognito, at most 60, debounced 500 ms.
  - **The extension is optional** (founder: users won't install it). Without it, everything still works from the window: the selection and its surroundings (Phase 9 reader), page text for Quick Ask, the webmail message and conversation list, local PDFs (address bar and page box), and the open tabs, read from the front browser window's tab strip (UI Automation `TabItem` on Windows, `AXTabGroup` on macOS, AT-SPI `PageTab` on Linux; titles only; cached 20 s per window; a private window gives none). The extension only adds precision (exact DOM section, readability main content, exact webmail senders and dates, tab URLs). A one-click install needs a Chrome Web Store / Edge Add-ons listing first (then the browser's external-extension prompt can be used); a silent install needs admin policy and shows "managed by your organization", so it is not used.
  - Host registration from Settings ("Connect browsers") or `aishot browser connect|disconnect|status`: on Windows one manifest in the data folder and an `HKCU\Software\<browser>\NativeMessagingHosts\io.github.aishot.webcontext` key per installed browser; on macOS and Linux the manifest in each browser's `NativeMessagingHosts` folder. Chromium manifests allow only our extension origin, Firefox only our add-on id.
- Phase 12 remainder: webmail threads from the page (Gmail by its stable classes; Outlook on the web, Yahoo, Proton, Zoho, iCloud, Fastmail by ARIA landmarks), at most 12 messages of 6,000 chars, sent with the selection and with page snapshots on mail hosts. The selection resolver uses it first on a webmail tab (exact senders and dates), before the accessibility window reader.
- Phase 13: `session.rs`. The window list (front to back, up to 20, monitor number when there are several), an app classifier (process name table for about 150 apps, mail apps, `.pdf` titles, user overrides in `context.app_categories`), and adapters for the active window: File Explorer (folder and selected files over Shell COM, about 500 ms, 900 ms limit), terminals (last 15 lines of the accessibility text), code editors (file, language, and project from the title). Protected windows are listed only as "Protected app". AIShot's own windows are skipped. The prompt gets a short "open windows" block (at most 2,500 chars) as background data, in the first turn only. Setting "Include the titles of other open windows and browser tabs", on by default.
- Measured here: window list 320 ms warm; with the tab strip read (3-16 Brave tabs) 1.2-1.9 s warm, the first run after a new build 6-7 s (Defender scanning the new exe). In the app the session block is read on its own thread while the main context resolves, so it adds no time to the ask. Edge and Brave registered as hosts.
- Review fixes (fresh-context reviewer): a webmail thread is used only on a webmail tab and only from that tab; tab-title matching requires the window title to start with the whole tab title followed by the browser suffix ("Google Docs" no longer matches "Budget - Google Docs - Chrome"); password-manager and sign-in tabs are masked; Opera and Vivaldi use Chrome's registry key and Opera Chrome's host folder; a malformed frame no longer ends the host; iCloud counts as mail only under `/mail`; the background script checks the mail host again; page scans use `textContent`, stop after 300 paragraphs, skip unchanged pages, and run in the top frame only; Explorer picks the visible tab on Windows 11. Kept on purpose: "Include open windows" stays on by default (plan E5, E6, E11).

## D22 (2026-12-03) Phase 10: the file open in the active window, and the right part of it
- Finding the file, most exact source first: a browser's address bar when it holds a local file (PDFs in Edge, Chrome, Brave, Firefox; nothing else for browsers, because a page sets its own title); macOS `AXDocument`; the process's open files and arguments (Linux `/proc`, macOS `lsof`); the app's own recent list matched to the window title (LibreOffice `registrymodifications.xcu` PickList on every OS; Word, Excel, PowerPoint File MRU and Acrobat recent files in the Windows registry); the OS recent list on the exact file name (Windows Recent `.lnk`, Linux `recently-used.xbel`); last, a file of that name in Documents, Desktop, or Downloads. Mail windows are skipped (the mail readers own them). Network (UNC) paths are refused everywhere, because opening one can send Windows credentials to that server. AIShot's own data folder is refused.
- Where in the file: the selection located in the document; else the viewer's page box (browser PDF viewers expose "Page number"); else the file's saved cursor (XLSX `activeTab` + `activeCell`, ODS `ActiveTable` + `CursorPositionY`); else, for Quick Ask on a long file, the page whose text is on screen (accessibility text).
- Order in the selection resolver: the file wins only when the selection is found in it or the file is small enough to send whole. Otherwise the window's accessibility text goes first (unsaved edits, or a different file with the same name), and the file at its current page is the fallback.
- PDF: built-in pure-Rust reader (`pdf-extract` 0.12, MIT, over `lopdf`), so no Poppler install is needed; `pdftotext` is used if the built-in reader finds no text. The reader runs as a child copy of the AIShot executable (`--aishot-pdf-text <file>`) with an 8 s limit, so a malformed PDF can't crash or hang the app (release builds abort on panic). It streams one JSON line per page, so pages read before a timeout are kept. The outline (bookmarks) gives the section of the current page. Recipe: section path, title-page excerpt, pages current-2 .. current+1 (current page 2,000 tokens, the others 1,000). PDFs with almost no text layer (scans) give nothing, so the screenshot is used.
- Formats added: ODT (headings by outline level), ODS (repeated rows and cells expanded only while they hold text, so a sheet "repeated" to row 1,048,576 stays small; formulas), ODP. XLSX now follows the workbook's tab order and real row numbers and adds formulas (`31980 (=SUM(B3:B80))`). PPTX follows `presentation.xml` order and adds speaker notes. CSV handles quoted fields.
- Cache: four parsed documents keyed by path, size, and modified time. A first parse waits at most 1.5 s; a slower one (a 516-page PDF took 4.4 s here) finishes in the background and the next ask is instant.
- `aishot doc-context <title | file> [selection] [--text] [--resolve]` shows the file, location, and scope (content and file names only with `--text`).
- Measured on this PC (7 GB RAM, AMD R4): PDF in Brave found by address bar with the page box in about 400 ms; LibreOffice Calc `grades.csv` from the PickList in 44 ms (selection) and 163 ms (Quick Ask); 20-page PDF with outline parsed in 170 ms warm; real DOCX/ODT 45-65 ms.

## D21 (2026-12-03) Phase 9: one accessibility reader per OS, shared context logic
- Every OS reader copies a bounded part of the active window's tree (2,500 nodes, depth 45, 700 ms) into a platform-neutral `Snapshot` (`a11y_tree.rs`). Shared, tested code then finds the selection node (reported selection first, else the smallest node containing the text), climbs to a container with enough text (at least 1,200 chars or 4x the selection), skips chrome, gives spreadsheet rows around a selected cell, and cuts 24,000 chars around the selection.
- Windows: UI Automation with a selection fast path (the focused element's TextPattern gives the selection and 6,000 chars on each side; 93-103 ms measured in Notepad and Brave). Otherwise a breadth-first read with one cached `FindAllBuildCache` per element batch (a per-node walk ran out of time at about 50 nodes in Explorer). MSAA for apps without native UIA: LibreOffice's UIA tree is only its frame, while MSAA has the document with one paragraph per child (the text is the value). COM must be initialized on the reading thread, or MSAA returns only the root.
- macOS: AX through CoreFoundation FFI, on a short-lived thread with a 150 ms per-call messaging timeout. Reads `AXSelectedText` first. Needs the Accessibility permission. Linux: AT-SPI2 over the accessibility bus with the `atspi` and `zbus` crates GPUI already builds (no new crates), approach ported from the shipped Python daemon.
- Office: Microsoft 365 desktop on Windows (UIA) and macOS (AX). Microsoft has no Linux desktop Office (confirmed May 2026), so Linux gets Office on the web through the browser reader. LibreOffice on all three. LibreOffice Calc cells aren't exposed over MSAA without a registered screen reader: Phase 10 reads the file, and the screenshot covers unsaved sheets.
- `aishot a11y-dump <title> [selection] [--text] [--msaa]` prints structure and sizes only by default, so its output is safe to share. Measurements are in `docs/a11y-coverage.md`.
- Passwords: a field whose type can't be read counts as a password. Neither it nor its subtree is read. This holds on every reader: UIA (`is_password` unknown = true), MSAA (unreadable state = protected), AX (secure subrole, or an unreadable subrole on a text-entry role), AT-SPI (an unreadable role skips the node).
- Review fixes (fresh-context reviewer): the readers above no longer treat a field as safe when its type can't be read. The dump prints the window title only with `--text`. Windows reads run on a worker thread with a hard timeout (UIA's default call timeout is about 20 s and MSAA has none). D-Bus calls time out after 150 ms. The AX messaging timeout is also set system-wide. The selection fast path never reads a whole document just to find no selection. Huge lists are capped at the node budget. The window cut maps positions exactly even in text with heavy whitespace. Limits count characters, not bytes (CJK). The deepest reported selection wins. Excel cells without row elements are grouped by cell name. macOS strings over 200,000 units are skipped.

## D20 (2026-12-03) Email in every mail app and webmail; answers and reply drafts use the thread
- Founder report after D19: the model got only the selection. Cause: Thunderbird's window reports a selection with paragraphs joined ("Hi Alex,Welcome"), the index keeps the line break, so the exact-text lookup missed. Matching now ignores all whitespace on both sides (ASCII case folding, same as SQLite `lower()`), and is limited to the newest 20,000 messages.
- One registry (`mail_apps.rs`) recognizes mail apps by process name only (titles misfire) on all 3 platforms: Thunderbird, Betterbird, Postbox, Apple Mail, Outlook (new, classic, Mac), Windows Mail, Mailspring, eM Client, Mailbird, Spark, Airmail, Canary, Mimestream, Evolution, Geary, KMail, Claws, Sylpheed, Tuta, Proton Mail, HEY, Superhuman. Webmail is recognized in a browser window by the tab title's last part: Gmail, Outlook on the web, Yahoo, Proton, Zoho, iCloud, Fastmail, Tuta, AOL, GMX, mail.com, Yandex, Roundcube.
- Order: Windows Outlook reads the window first (no readable store); apps with a store read it with the whole thread; every other mail app and webmail, and stores that miss, read the open message from the window. The subject comes from a "Subject:" line, else the reading pane document's name (Thunderbird and others), else the window title. Conversation rows count only when they carry the subject.
- Measured: Brave exposes an open Gmail message over UI Automation (about 1,900 chars of the reading pane, 161 ms to find). Linux (AT-SPI) and macOS (AX) window readers come with Phase 9; until then, Linux and macOS mail apps without a store reader get the screenshot fallback.
- Email asks get their own default task: answer from the thread (who wrote what, what was asked and decided, where it stands now) and add a ready-to-send reply draft when the latest message expects one, in the thread's language and tone, using its names and facts, never inventing facts, dates, amounts, or commitments. Follow-ups get the same rule. A custom instruction still wins.
- Review fixes (fresh-context reviewer): bare numbers in subjects no longer join threads (only next to case/ticket/#); subject and key matches stay within 120 days; Outlook conversation rows must carry the subject (inbox rows were leaking in as "thread"); no mail content in debug logs; Apple Mail mailbox paths are checked against traversal; two panics fixed (CRLF + non-ASCII header split; malformed percent escapes); Apple Mail file search has a deadline.
- Founder idea recorded for later: self-extending context plugins (plan E25, Phase 21).

## D19 (2026-12-03) Email context: the selected message plus its thread (Phase 12, started early)
- Thunderbird / Betterbird: read Thunderbird's own search index, `global-messages-db.sqlite` (gloda), read-only. It holds decoded bodies, authors, subjects, dates, and conversation ids, so a lookup takes tens of ms. The thread is the same conversation, the same subject without Re:/Fwd:, or a shared case or ticket number in the subject (support systems split one case over many conversations). Identical repeated notices are dropped. Up to 8 thread messages are kept, nearest first, earlier ones preferred two to one, 1,500 chars each. The `mozporter` full-text tokenizer isn't in plain SQLite, so matching uses the `_content` table.
- Fallback when the index lacks the message: the mbox scan now decodes MIME (quoted-printable, base64, nested multipart, text/plain before HTML) before matching. Before, it matched raw encoded bytes and never found encoded bodies.
- Outlook on Windows (new `olk`, classic, web): the mail store isn't readable (`.ost` binary, new Outlook encrypted), so the reading pane and conversation items are read from the window over UI Automation.
- Apple Mail: `~/Library/Mail/V<n>/MailData/Envelope Index` for subjects, senders, dates, and `conversation_id`, and `.emlx` files for bodies (newest 400 scanned within the deadline). Outlook for Mac: `Outlook.sqlite` `Mail` table (preview, subject, sender, `Conversation_ConversationID`). Both need Full Disk Access; without it they are skipped. Written from public references (macforensics.app, kb.macfor.io, pyolk) and tested with fixtures; needs a check on a real Mac.
- The context now lists earlier and later thread messages after the selected email, with date and sender.
- `aishot mail-context <app> <text>` prints what would be sent, for testing without a model.

## D17 (2026-12-03) Selection chip (Phase 8)
- A low-level mouse hook (Windows `WH_MOUSE_LL`, macOS listen-only `CGEventTap`) reports left presses and releases; reading the selection runs on a worker thread, so the hook returns in microseconds.
- The chip appears only after a drag, double click, or triple click. UI Automation is tried first; the copy fallback runs after any drag (Brave/Chrome don't report selections to UIA and don't always show the system I-beam) and after a double click only over text (double clicks also open files and links).
- Copy fallback (Windows): snapshot every memory-backed clipboard format first (skipped, with no copy sent, if the snapshot fails or exceeds 64 MB), send Ctrl+C only once Shift/Alt/Win are released, decide from the clipboard sequence number whether a copy happened, restore through a message-only owner window only if the sequence hasn't moved again, and mark the restore as excluded from Win+V history and cloud clipboard. Never in terminals (Ctrl+C would interrupt).
- Context is resolved only when the chip is clicked, so the chip shows in about 60-140 ms (measured: Notepad 63 ms, Brave 65 ms, LibreOffice 137 ms on the dev PC).
- A press anywhere else, a newer chip, or the timeout closes the chip and cancels a selection read in flight (generation counter). Releases during or within 500 ms of the capture overlay are ignored, as are AIShot's own windows (by process id).
- Settings: on/off, delay (0/40/100/250 ms), per-app off list (exe name or window-title fragment), stored in `config.toml` `[selection]`.
- Security fix found in testing: OpenCode's default agent ran PowerShell and read files on disk during an answer. OpenCode now runs `--agent aishot`, defined in the CLI scratch folder's `opencode.json`, which denies every tool.
- macOS monitor geometry from `xcap` is in points; it is now converted to physical pixels for capture crops and chip placement.
- Model selection (founder report): the active model always belongs to the active provider. Switching provider never keeps the previous provider's model, the old model list is cleared at once, and the provider's own list (`agy models`, `opencode models`, ...) is fetched when it becomes active or Settings opens. A model the provider doesn't offer is replaced by its marked default, else its first model. Settings shows the active provider's models as a picker with Refresh. Root cause of the visible bug: `agy models` separates id and name with a tab, which the parser rejected, so Antigravity's list was empty.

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
