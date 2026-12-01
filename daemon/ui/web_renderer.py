"""System WebKit 6.0 HTML renderer with live flicker-free DOM streaming and Markdown fallback."""

from __future__ import annotations

import html
import json
import os
import re
from pathlib import Path
from typing import Any, Callable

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


_BLOCK_TAG_RE = re.compile(
    r"<(div|section|article|svg|table|h[1-6]|p|ul|ol|pre|style|html|body|figure|details|blockquote)\b",
    flags=re.IGNORECASE,
)
_MD_SYNTAX_RE = re.compile(r"(^|\n)\s*(#{1,6}\s|[-*+]\s|\d+\.\s|```|\|.*\|)|\*\*[^*\n]+\*\*")


def _looks_like_html(text: str) -> bool:
    """Decide whether the model chose HTML. An HTML answer starts with a tag; a Markdown answer
    that merely contains an inline tag (<b>, <code>, an <svg> it was asked for) stays Markdown."""
    stripped = text.lstrip()
    if stripped.startswith("<") and _BLOCK_TAG_RE.match(stripped):
        return True
    if not _BLOCK_TAG_RE.search(text):
        return False
    # Block tags present but the text does not start with one: HTML only if there is no Markdown syntax
    return not _MD_SYNTAX_RE.search(re.sub(r"<svg\b[\s\S]*?</svg>", "", text, flags=re.IGNORECASE))


def prepare_html_fragment(raw_text: str, *, streaming: bool = False) -> str:
    """Convert raw LLM output (HTML, fenced HTML, or Markdown) into a clean, styled HTML fragment."""
    if not raw_text.strip():
        return ""

    text = strip_code_fences(raw_text)
    if streaming:
        lower_pre = text.lower()
        # Show immediate rendering feedback while document <head> or <style> streams before visible body
        if "<head" in lower_pre and "</head>" not in lower_pre and "<body" not in lower_pre:
            return '<div class="streaming-note"><span class="pulse-dot"></span>Rendering…</div>'

    text = _extract_full_html_parts(text)

    if streaming:
        # Prevent unclosed <style> mid-stream from swallowing or hiding streamed HTML
        last_open = text.lower().rfind("<style")
        last_close = text.lower().rfind("</style>")
        if last_open > last_close:
            before = text[:last_open]
            note = '<div class="streaming-note"><span class="pulse-dot"></span>Rendering…</div>'
            return (before + note) if before.strip() else note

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
  #width-probe {
    position: absolute;
    left: -10000px;
    top: 0;
    visibility: hidden;
    width: max-content;
    max-width: 520px;
    padding: 10px 12px 12px 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  #turns-container {
    padding: 10px 12px 12px 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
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
  .answer {
    background: linear-gradient(135deg, rgba(110, 168, 254, 0.18), rgba(87, 227, 137, 0.10));
    border: 1px solid rgba(110, 168, 254, 0.45);
    border-left: 4px solid var(--accent);
    border-radius: 12px;
    padding: 9px 13px;
    margin: 4px 0 8px;
    font-weight: 600;
  }
  .answer p { margin: 2px 0; }
  .callout {
    border-left: 4px solid #f9f06b;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
    gap: 8px;
    margin: 6px 0;
  }
  .grid > .card { margin: 0; }
  .empty-hint {
    color: var(--muted);
    font-size: 12.5px;
    padding: 6px 2px;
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
  <div id="width-probe" aria-hidden="true"></div>
  <script>
    const container = document.getElementById('turns-container');
    let lastReportedH = -1;
    let lastReportedW = -1;
    const MAX_CONTENT_W = 520;
    // Unwrapped width the content would like (capped). Independent of the current viewport width,
    // so resizing the window never feeds back into this number.
    function contentWidth() {
      if (container.querySelector('svg, table, pre, img, .grid')) return MAX_CONTENT_W;
      const probe = document.getElementById('width-probe');
      probe.innerHTML = container.innerHTML;
      const w = Math.ceil(probe.getBoundingClientRect().width);
      probe.innerHTML = '';
      return Math.min(MAX_CONTENT_W, w);
    }
    function reportHeight() {
      if (!container || window.innerWidth < 120) return;
      const rectH = container.getBoundingClientRect().height;
      const h = Math.ceil(Math.max(rectH, container.scrollHeight));
      const handlers = window.webkit && window.webkit.messageHandlers;
      const w = contentWidth();
      if (w > 0 && Math.abs(w - lastReportedW) >= 4) {
        lastReportedW = w;
        if (handlers && handlers.aishotWidth) handlers.aishotWidth.postMessage(w);
      }
      if (h > 0 && Math.abs(h - lastReportedH) >= 2) {
        lastReportedH = h;
        if (handlers && handlers.aishotResize) handlers.aishotResize.postMessage(h);
      }
    }
    if (window.ResizeObserver && container) {
      new ResizeObserver(() => reportHeight()).observe(container);
    }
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
      reportHeight();
      requestAnimationFrame(reportHeight);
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
                inner = frag if frag else '<div class="thinking-pill"><span class="pulse-dot"></span>Generating…</div>'
                parts.append(f'<div class="assistant-turn">{inner}</div>')
            elif status == "error":
                parts.append(f'<div class="error-card">Error: {html.escape(err or "Request failed")}</div>')
            else:
                frag = prepare_html_fragment(content, streaming=False)
                if frag:
                    parts.append(f'<div class="assistant-turn">{frag}</div>')

    if is_streaming and not any(t.get("status") == "streaming" for t in turns):
        frag = prepare_html_fragment(streaming_text, streaming=True)
        inner = frag if frag else '<div class="thinking-pill"><span class="pulse-dot"></span>Generating…</div>'
        parts.append(f'<div class="assistant-turn">{inner}</div>')

    if not parts and not turns:
        parts.append('<div class="empty-hint">Ask anything — type below and press Enter.</div>')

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

    def __init__(
        self,
        on_content_height: Callable[[int], None] | None = None,
        on_content_width: Callable[[int], None] | None = None,
    ) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.set_vexpand(True)
        self.set_hexpand(True)

        self._on_content_height = on_content_height
        self._on_content_width = on_content_width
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
            ucm.register_script_message_handler("aishotResize")
            ucm.connect("script-message-received::aishotResize", self._on_js_resize)
            ucm.register_script_message_handler("aishotWidth")
            ucm.connect("script-message-received::aishotWidth", self._on_js_width)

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

    def set_on_content_height(self, callback: Callable[[int], None] | None) -> None:
        self._on_content_height = callback

    @staticmethod
    def _on_js_copy(_ucm: Any, result: Any) -> None:
        try:
            text = result.to_string()
            _copy_text_to_clipboard(text)
        except Exception:
            pass

    def _on_js_resize(self, _ucm: Any, result: Any) -> None:
        if self._on_content_height is None:
            return
        try:
            if result.is_number():
                height = int(round(result.to_double()))
                if height > 0:
                    self._on_content_height(height)
        except Exception:
            pass

    def _on_js_width(self, _ucm: Any, result: Any) -> None:
        if self._on_content_width is None:
            return
        try:
            if result.is_number():
                width = int(round(result.to_double()))
                if width > 0:
                    self._on_content_width(width)
        except Exception:
            pass

    def _emit_fallback_height(self) -> bool:
        if self._fallback_box is not None and self._on_content_height is not None:
            _, nat_h, _, _ = self._fallback_box.measure(Gtk.Orientation.VERTICAL, 490)
            if nat_h > 0:
                self._on_content_height(int(nat_h) + 20)
        return False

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
            GLib.idle_add(self._emit_fallback_height)
        return inner

    def save_html(self, output_path: str | Path, title: str = "AIShot Output") -> Path:
        p = Path(output_path)
        p.parent.mkdir(parents=True, exist_ok=True)
        doc = build_standalone_html_doc(self._last_inner_html, title=title)
        p.write_text(doc, encoding="utf-8")
        return p
