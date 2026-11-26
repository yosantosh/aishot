"""System WebKit 6.0 HTML renderer with live flicker-free DOM streaming and Markdown fallback."""

from __future__ import annotations

import html
import json
import os
import re
from pathlib import Path
from typing import Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk

try:
    gi.require_version("WebKit", "6.0")
    from gi.repository import WebKit

    _HAS_WEBKIT6 = True
except Exception:  # pragma: no cover
    WebKit = None
    _HAS_WEBKIT6 = False

try:
    import markdown as _py_markdown

    _HAS_MARKDOWN = True
except Exception:  # pragma: no cover
    _py_markdown = None
    _HAS_MARKDOWN = False

from .markdown_renderer import MarkdownBox, _copy_text_to_clipboard


_SHARED_WEB_CONTEXT: Any = None


def prewarm_webkit() -> None:
    """Initialize shared WebKitWebContext early so popup WebViews open instantaneously."""
    global _SHARED_WEB_CONTEXT
    if not _HAS_WEBKIT6 or WebKit is None:
        return
    if _SHARED_WEB_CONTEXT is None:
        _SHARED_WEB_CONTEXT = WebKit.WebContext.get_default()


def strip_code_fences(text: str) -> str:
    """Strip outer ```html / ```svg / ``` markdown fences, including unclosed streaming fences."""
    s = text.strip()
    m = re.match(r"^```(?:html|htm|svg|xml)?\s*\n?", s, flags=re.IGNORECASE)
    if m:
        s = s[m.end() :]
        if s.endswith("```"):
            s = s[:-3]
    return s.strip()


def _extract_full_html_parts(text: str) -> str:
    """If the LLM returned a full HTML document, extract its <style> and <body> contents."""
    lower = text.lower()
    if "<html" not in lower and "<!doctype" not in lower and "<body" not in lower:
        return text

    styles = re.findall(r"<style\b[^>]*>[\s\S]*?</style>", text, flags=re.IGNORECASE)
    body_m = re.search(r"<body\b[^>]*>([\s\S]*?)</body>", text, flags=re.IGNORECASE)
    if body_m:
        body_inner = body_m.group(1)
    else:
        # Partial document during streaming
        body_start = re.search(r"<body\b[^>]*>", text, flags=re.IGNORECASE)
        if body_start:
            body_inner = text[body_start.end() :]
        else:
            body_inner = re.sub(r"<!doctype[^>]*>|</?html[^>]*>|<head\b[\s\S]*?</head>", "", text, flags=re.IGNORECASE)
    return "\n".join(styles) + "\n" + body_inner


def _sanitize_html(raw_html: str) -> str:
    """Remove script tags and inline event handlers while preserving SVG, CSS, and HTML visuals."""
    cleaned = re.sub(r"<script\b[^>]*>[\s\S]*?</script>", "", raw_html, flags=re.IGNORECASE)
    cleaned = re.sub(r"<script\b[^>]*>[\s\S]*$", "", cleaned, flags=re.IGNORECASE)
    cleaned = re.sub(r'\son[a-z]+\s*=\s*("[^"]*"|\'[^\']*\'|[^\s>]+)', "", cleaned, flags=re.IGNORECASE)
    return cleaned


def _looks_like_html(text: str) -> bool:
    return bool(
        re.search(
            r"<(div|section|article|svg|table|h[1-6]|p|ul|ol|pre|style|html|body|figure|details|blockquote|span|b|strong|code)\b",
            text,
            flags=re.IGNORECASE,
        )
    )


def prepare_html_fragment(raw_text: str, *, streaming: bool = False) -> str:
    """Convert raw LLM output (HTML, fenced HTML, or Markdown) into a clean, styled HTML fragment."""
    if not raw_text.strip():
        return ""

    text = strip_code_fences(raw_text)
    text = _extract_full_html_parts(text)

    if streaming:
        # Prevent unclosed <style> mid-stream from swallowing or hiding streamed HTML
        last_open = text.lower().rfind("<style")
        last_close = text.lower().rfind("</style>")
        if last_open > last_close:
            before = text[:last_open]
            return (before + '<div class="streaming-note">Preparing visual styles…</div>') if before.strip() else '<div class="streaming-note">Generating layout…</div>'

    if _looks_like_html(text):
        return _sanitize_html(text)

    if _HAS_MARKDOWN and _py_markdown is not None:
        try:
            rendered = _py_markdown.markdown(
                text,
                extensions=["fenced_code", "tables", "nl2br", "sane_lists"],
            )
            return _sanitize_html(rendered)
        except Exception:
            pass

    return f"<p>{html.escape(text).replace(chr(10), '<br>')}</p>"


_BASE_HTML = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<style>
  :root {
    color-scheme: dark;
    --bg: #1b1d24;
    --card: #242733;
    --card-border: rgba(255, 255, 255, 0.11);
    --text: #eef1f7;
    --muted: #9da6b8;
    --accent: #6ea8fe;
    --green: #57e389;
    --red: #ff7b72;
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    background: var(--bg);
    color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "Inter", "Ubuntu", "Cantarell", sans-serif;
    font-size: 13.5px;
    line-height: 1.55;
    overflow-x: hidden;
  }
  #turns-container {
    padding: 12px 14px 16px 14px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .user-bubble {
    align-self: flex-end;
    max-width: 85%;
    background: rgba(53, 132, 228, 0.22);
    border: 1px solid rgba(110, 168, 254, 0.35);
    border-radius: 12px 12px 3px 12px;
    padding: 7px 12px;
    font-size: 12.8px;
    color: #ffffff;
  }
  .assistant-turn {
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-width: 100%;
    overflow-wrap: anywhere;
  }
  .assistant-turn h1, .assistant-turn h2, .assistant-turn h3, .assistant-turn h4 {
    margin: 6px 0 4px 0;
    line-height: 1.28;
    color: #ffffff;
  }
  .assistant-turn h1 { font-size: 1.25em; }
  .assistant-turn h2 { font-size: 1.12em; }
  .assistant-turn h3 { font-size: 1.03em; color: #c7dcff; }
  .assistant-turn p { margin: 4px 0; }
  .assistant-turn ul, .assistant-turn ol { margin: 4px 0; padding-left: 20px; }
  .assistant-turn li { margin: 2px 0; }
  .assistant-turn a { color: var(--accent); text-decoration: none; }
  .assistant-turn a:hover { text-decoration: underline; }
  .card, .callout, .box {
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 12px;
    padding: 10px 13px;
    margin: 6px 0;
  }
  .badge {
    display: inline-block;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    background: rgba(110, 168, 254, 0.2);
    color: #9ec5fe;
  }
  svg {
    max-width: 100% !important;
    height: auto !important;
    display: block;
    margin: 8px auto;
    border-radius: 10px;
  }
  img {
    max-width: 100%;
    height: auto;
    border-radius: 10px;
    border: 1px solid var(--card-border);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    margin: 8px 0;
    font-size: 12.5px;
    background: var(--card);
    border-radius: 10px;
    overflow: hidden;
  }
  th, td {
    padding: 7px 10px;
    border: 1px solid rgba(255, 255, 255, 0.08);
    text-align: left;
  }
  th {
    background: rgba(255, 255, 255, 0.06);
    font-weight: 700;
  }
  code {
    font-family: ui-monospace, "JetBrains Mono", "Ubuntu Mono", monospace;
    font-size: 0.9em;
    background: rgba(255, 255, 255, 0.08);
    padding: 1px 5px;
    border-radius: 5px;
  }
  pre {
    position: relative;
    background: #12141a;
    border: 1px solid rgba(255, 255, 255, 0.1);
    border-radius: 10px;
    padding: 26px 12px 10px 12px;
    overflow-x: auto;
    margin: 8px 0;
  }
  pre code {
    background: transparent;
    padding: 0;
    font-size: 12px;
    line-height: 1.45;
  }
  .copy-btn {
    position: absolute;
    top: 6px;
    right: 8px;
    background: rgba(255, 255, 255, 0.1);
    color: #dbe3f0;
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 6px;
    font-size: 10.5px;
    padding: 2px 8px;
    cursor: pointer;
  }
  .copy-btn:hover { background: rgba(110, 168, 254, 0.35); }
  blockquote {
    margin: 6px 0;
    padding: 6px 12px;
    border-left: 3px solid var(--accent);
    background: rgba(110, 168, 254, 0.08);
    border-radius: 0 8px 8px 0;
  }
  .error-card {
    background: rgba(255, 123, 114, 0.12);
    border: 1px solid rgba(255, 123, 114, 0.45);
    color: #ffb4ae;
    border-radius: 10px;
    padding: 9px 12px;
  }
  .streaming-note, .thinking-pill {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    color: #9ec5fe;
    font-size: 12.5px;
    padding: 6px 10px;
    background: rgba(110, 168, 254, 0.12);
    border-radius: 999px;
    width: fit-content;
  }
  .pulse-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
    animation: aishotPulse 1.1s ease-in-out infinite;
  }
  @keyframes aishotPulse {
    0%, 100% { opacity: 0.3; transform: scale(0.85); }
    50% { opacity: 1.0; transform: scale(1.15); }
  }
  ::-webkit-scrollbar { width: 7px; height: 7px; }
  ::-webkit-scrollbar-thumb { background: rgba(255,255,255,0.18); border-radius: 999px; }
  ::-webkit-scrollbar-track { background: transparent; }
</style>
</head>
<body>
  <div id="turns-container"></div>
  <script>
    function attachCopyButtons() {
      document.querySelectorAll('pre').forEach(pre => {
        if (pre.querySelector('.copy-btn')) return;
        const btn = document.createElement('button');
        btn.className = 'copy-btn';
        btn.textContent = 'Copy';
        btn.onclick = () => {
          const code = pre.querySelector('code') ? pre.querySelector('code').innerText : pre.innerText;
          if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.aishotCopy) {
            window.webkit.messageHandlers.aishotCopy.postMessage(code);
          }
          btn.textContent = 'Copied';
          setTimeout(() => { btn.textContent = 'Copy'; }, 1200);
        };
        pre.appendChild(btn);
      });
    }
    window.__aishotSetTurns = function(htmlStr) {
      const el = document.getElementById('turns-container');
      const nearBottom = (window.innerHeight + window.scrollY) >= (document.body.scrollHeight - 80);
      el.innerHTML = htmlStr;
      attachCopyButtons();
      if (nearBottom) {
        window.scrollTo({ top: document.body.scrollHeight, behavior: 'instant' });
      }
    };
  </script>
</body>
</html>
"""


def build_turns_inner_html(
    turns: list[dict[str, Any]],
    *,
    streaming_text: str = "",
    is_streaming: bool = False,
) -> str:
    parts: list[str] = []
    for idx, turn in enumerate(turns):
        role = turn.get("role")
        content = turn.get("content") or ""
        status = turn.get("status")
        err = turn.get("error_text") or ""

        if role == "user":
            if idx == 0 and content in ("Click selection analysis", "Area selection analysis"):
                continue
            parts.append(f'<div class="user-bubble">{html.escape(content)}</div>')
        elif role == "assistant":
            if status == "streaming":
                frag = prepare_html_fragment(streaming_text or content, streaming=True)
                inner = frag if frag else '<div class="thinking-pill"><span class="pulse-dot"></span>Analyzing selection…</div>'
                parts.append(f'<div class="assistant-turn">{inner}</div>')
            elif status == "error":
                parts.append(f'<div class="error-card">Error: {html.escape(err or "Request failed")}</div>')
            else:
                frag = prepare_html_fragment(content, streaming=False)
                if frag:
                    parts.append(f'<div class="assistant-turn">{frag}</div>')

    if is_streaming and not any(t.get("status") == "streaming" for t in turns):
        frag = prepare_html_fragment(streaming_text, streaming=True)
        inner = frag if frag else '<div class="thinking-pill"><span class="pulse-dot"></span>Analyzing selection…</div>'
        parts.append(f'<div class="assistant-turn">{inner}</div>')

    return "\n".join(parts)


def build_standalone_html_doc(inner_html: str, title: str = "AIShot Output") -> str:
    """Wrap rendered conversation turns into a complete standalone .html file."""
    return _BASE_HTML.replace(
        "<title>AIShot</title>", f"<title>{html.escape(title)}</title>"
    ).replace(
        '<div id="turns-container"></div>',
        f'<div id="turns-container">{inner_html}</div><script>attachCopyButtons();</script>',
    )


class HtmlWebView(Gtk.Box):
    """System WebKit 6.0 conversation renderer with automatic MarkdownBox fallback."""

    def __init__(self) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.set_vexpand(True)
        self.set_hexpand(True)

        self._loaded = False
        self._pending_inner_html: str | None = None
        self._last_inner_html = ""
        self._webview: Any = None
        self._fallback_scroll: Gtk.ScrolledWindow | None = None
        self._fallback_box: Gtk.Box | None = None

        if _HAS_WEBKIT6 and WebKit is not None:
            prewarm_webkit()
            ucm = WebKit.UserContentManager()
            ucm.register_script_message_handler("aishotCopy")
            ucm.connect("script-message-received::aishotCopy", self._on_js_copy)

            settings = WebKit.Settings()
            settings.set_enable_javascript(True)
            settings.set_enable_developer_extras(False)
            settings.set_hardware_acceleration_policy(WebKit.HardwareAccelerationPolicy.ALWAYS)

            self._webview = WebKit.WebView(
                user_content_manager=ucm,
                settings=settings,
            )
            self._webview.set_vexpand(True)
            self._webview.set_hexpand(True)
            self._webview.set_background_color(Gdk.RGBA(0.106, 0.114, 0.141, 1.0))
            self._webview.connect("load-changed", self._on_load_changed)
            self._webview.connect("decide-policy", self._on_decide_policy)
            self._webview.load_html(_BASE_HTML, "http://aishot.local/")
            self.append(self._webview)
        else:
            self._fallback_scroll = Gtk.ScrolledWindow(vexpand=True)
            self._fallback_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
            self._fallback_box.set_margin_top(10)
            self._fallback_box.set_margin_bottom(10)
            self._fallback_box.set_margin_start(12)
            self._fallback_box.set_margin_end(12)
            self._fallback_scroll.set_child(self._fallback_box)
            self.append(self._fallback_scroll)

    @staticmethod
    def _on_js_copy(_ucm: Any, result: Any) -> None:
        try:
            text = result.to_string()
            _copy_text_to_clipboard(text)
        except Exception:
            pass

    def _on_load_changed(self, _wv: Any, event: Any) -> None:
        if _HAS_WEBKIT6 and WebKit is not None and event == WebKit.LoadEvent.FINISHED:
            self._loaded = True
            if self._pending_inner_html is not None:
                self._apply_inner_html(self._pending_inner_html)
                self._pending_inner_html = None

    def _on_decide_policy(self, _wv: Any, decision: Any, decision_type: Any) -> bool:
        if not _HAS_WEBKIT6 or WebKit is None:
            return False
        if decision_type in (
            WebKit.PolicyDecisionType.NAVIGATION_ACTION,
            WebKit.PolicyDecisionType.NEW_WINDOW_ACTION,
        ):
            action = decision.get_navigation_action()
            uri = action.get_request().get_uri()
            if uri and (uri.startswith("http://") or uri.startswith("https://")) and not uri.startswith("http://aishot.local"):
                decision.ignore()
                launcher = Gtk.UriLauncher.new(uri)
                launcher.launch(None, None, None, None)
                return True
        return False

    def _apply_inner_html(self, inner_html: str) -> None:
        self._last_inner_html = inner_html
        if self._webview is None:
            return
        if not self._loaded:
            self._pending_inner_html = inner_html
            return
        js = f"window.__aishotSetTurns({json.dumps(inner_html)});"
        self._webview.evaluate_javascript(js, len(js), None, None, None, None, None)

    def set_turns(
        self,
        turns: list[dict[str, Any]],
        *,
        streaming_text: str = "",
        is_streaming: bool = False,
    ) -> str:
        inner = build_turns_inner_html(
            turns,
            streaming_text=streaming_text,
            is_streaming=is_streaming,
        )
        if self._webview is not None:
            if inner != self._last_inner_html:
                self._apply_inner_html(inner)
        elif self._fallback_box is not None:
            child = self._fallback_box.get_first_child()
            while child is not None:
                nxt = child.get_next_sibling()
                self._fallback_box.remove(child)
                child = nxt
            for idx, turn in enumerate(turns):
                role = turn.get("role")
                content = turn.get("content") or ""
                if role == "user":
                    if idx == 0 and content in ("Click selection analysis", "Area selection analysis"):
                        continue
                    lbl = Gtk.Label(label=content, wrap=True, xalign=0.0, selectable=True)
                    lbl.add_css_class("aishot-user-bubble")
                    self._fallback_box.append(lbl)
                elif role == "assistant":
                    mb = MarkdownBox()
                    txt = streaming_text if turn.get("status") == "streaming" else content
                    mb.set_markdown(txt or (f"Error: {turn.get('error_text')}" if turn.get("status") == "error" else ""))
                    self._fallback_box.append(mb)
        return inner

    def save_html(self, output_path: str | Path, title: str = "AIShot Output") -> Path:
        p = Path(output_path)
        p.parent.mkdir(parents=True, exist_ok=True)
        doc = build_standalone_html_doc(self._last_inner_html, title=title)
        p.write_text(doc, encoding="utf-8")
        return p
