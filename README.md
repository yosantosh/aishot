# AIShot

A GNOME Shell (46–50) extension and native GTK4/Libadwaita background engine that integrates **OpenCode**, **Antigravity (`agy`)**, **Claude**, **Codex**, and **OpenAI-compatible APIs** directly into GNOME's built-in `PrtScr` Screenshot/Screencast UI.

## Features
- **Zero-lag `PrtScr` integration**:
  - **Single `PrtScr`**: Opens GNOME's normal Screenshot/Screencast UI immediately, augmented with **AI Mode toggle**, **Option 1 (Provider switcher)**, **Option 2 (Model switcher)**, **Instant Auto-Send bolt toggle**, **History**, and **Settings**.
  - **Double `PrtScr` (`<= 500ms`)**: Switches straight into **AI Shot** mode in one go (also accessible via `<Super><Shift>a`).
- **Dual-Image Context Capture**:
  - Uses GNOME Shell's already-frozen full-screen stage texture + your clicked word / dragged line / region crop so the LLM understands both *what you're doing on the whole screen* and *what you clicked/selected*.
  - Single-clicking a word in a PDF automatically expands a context crop with a subtle target ring around the clicked word.
- **One-Click Provider Engine & Fast Auto-Detection**:
  - **OpenCode**: Connects directly to the running local OpenCode service (`/api/model` + REST/SSE) with CLI fallback.
  - **Antigravity (`agy`)**: Uses `agy models` & `agy -p` with workspace read access & conversation resume.
  - **Claude**: Uses `claude -p` with direct `stream-json` base64 image input & session resume.
  - **Codex**: Reads `~/.codex/models_cache.json` and runs `codex exec -i` with multi-image support & thread resume.
  - **OpenAI-Compatible APIs**: 1-click presets for OpenAI, OpenRouter, Groq, Gemini API, auto-probed Ollama / LM Studio, and custom endpoints (API keys stored in GNOME Keyring via `Secret-1`).
- **Draggable Near-Selection Output & SQLite History**:
  - Opens a native GTK4/Libadwaita floating popup positioned right beside your selection, rendering streaming Markdown, Pygments code blocks with 1-click copy, tables, and inline SVG/PNG images, plus an instant follow-up prompt bar.
  - Persists all captures and conversations in SQLite WAL + FTS5 (`~/.local/share/aishot/history.db`), accessible anytime via the History button or `<Super><Shift>h`.

## Installation

```bash
./scripts/install.sh
```

On GNOME Wayland, if GNOME Shell hasn't scanned `aishot@local` yet, log out and log back in once, then verify with:

```bash
gnome-extensions info aishot@local
```

## Running Tests

```bash
/usr/bin/python3 -m unittest discover -s tests -v
```

## License

AIShot is **source-available, not open source**. It is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE).

- Allowed: personal use, study, research, hobby projects, and use by non-profit, educational, and government organizations.
- Not allowed without a separate written commercial license: any commercial use, including selling it, bundling it into a paid product or service, or using it inside a company for business purposes.

For a commercial license, contact santosh4thmarch@gmail.com.

Versions published before December 2026 were released under the MIT License.
