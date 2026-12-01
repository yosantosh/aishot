"""In-memory store of page text pushed by the AIShot browser extension for recent web selections."""

from __future__ import annotations

import re
import threading
import time
from collections import deque
from typing import Any

from selection_context import FULL_DOC_TOKENS, CHARS_PER_TOKEN

MAX_AGE_S = 90.0
MAX_ITEMS = 12
MAX_CONTEXT_CHARS = FULL_DOC_TOKENS * CHARS_PER_TOKEN
_BROWSER_HINTS = ("chrome", "chromium", "brave", "edge", "vivaldi", "opera", "firefox")


def _norm(text: str) -> str:
    return re.sub(r"\s+", " ", text or "").strip().lower()


def is_browser_window(win: dict[str, Any] | None) -> bool:
    if not win:
        return False
    hay = f"{win.get('wm_class', '')} {win.get('gtk_app_id', '')}".lower()
    return any(h in hay for h in _BROWSER_HINTS)


class WebContextStore:
    """Keeps the last few page contexts; nothing is written to disk."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._items: deque[dict[str, Any]] = deque(maxlen=MAX_ITEMS)

    def push(self, msg: dict[str, Any]) -> bool:
        selected = str(msg.get("selected") or "").strip()
        if len(selected) < 2:
            return False
        item = {
            "selected": selected[:8000],
            "norm": _norm(selected)[:400],
            "context": str(msg.get("context") or "")[:MAX_CONTEXT_CHARS],
            "heading": str(msg.get("heading") or "")[:200],
            "title": str(msg.get("tab_title") or msg.get("title") or "")[:300],
            "url": str(msg.get("url") or "")[:500],
            "description": str(msg.get("description") or "")[:400],
            "at": time.monotonic(),
        }
        with self._lock:
            self._items.append(item)
        return True

    def match(self, selected_text: str, *, wait_s: float = 0.0) -> dict[str, Any] | None:
        """Newest pushed context whose selection matches; optionally wait briefly for it to arrive."""
        target = _norm(selected_text)[:400]
        if not target:
            return None
        deadline = time.monotonic() + wait_s
        while True:
            now = time.monotonic()
            with self._lock:
                for item in reversed(self._items):
                    if now - item["at"] > MAX_AGE_S:
                        continue
                    n = item["norm"]
                    if n == target or (len(target) >= 12 and (n.startswith(target[:120]) or target.startswith(n[:120]))):
                        return dict(item)
            if now >= deadline:
                return None
            time.sleep(0.03)

    def for_window(self, win: dict[str, Any] | None, max_age_s: float = 600.0) -> dict[str, Any] | None:
        """Newest page context whose tab title matches the browser window's title.

        Chrome titles look like "<tab title> - Google Chrome[ - <profile>]", so a pushed page is only
        used when its tab is the one in front, never a page from some other tab.
        """
        title = _norm((win or {}).get("title", ""))
        if not title:
            return None
        now = time.monotonic()
        with self._lock:
            for item in reversed(self._items):
                if now - item["at"] > max_age_s:
                    continue
                tab = _norm(item.get("title", ""))
                if tab and (title.startswith(tab[:60]) or tab[:60] in title):
                    return dict(item)
        return None

    def latest(self, max_age_s: float = MAX_AGE_S) -> dict[str, Any] | None:
        now = time.monotonic()
        with self._lock:
            if self._items and now - self._items[-1]["at"] <= max_age_s:
                return dict(self._items[-1])
        return None

    def build_context(self, selected_text: str, win: dict[str, Any] | None) -> dict[str, Any] | None:
        """Selection-context dict (same shape as file contexts) for a browser selection, or None."""
        wait = 0.4 if is_browser_window(win) else 0.0
        item = self.match(selected_text, wait_s=wait)
        if not item or not item["context"]:
            return None
        parts = []
        if item["heading"]:
            parts.append(f"Section heading: {item['heading']}")
        if item["description"]:
            parts.append(f"Page description: {item['description']}")
        parts.append(item["context"])
        host = re.sub(r"^https?://(www\.)?", "", item["url"]).split("/")[0]
        return {
            "app": (win or {}).get("wm_class", "") or "browser",
            "window_title": item["title"] or (win or {}).get("title", ""),
            "file_path": "",
            "file_name": "",
            "location": f"web page {host}" if host else "web page",
            "scope_desc": f"surrounding page section from {item['url'][:200]}",
            "text": "\n\n".join(parts),
            "url": item["url"],
        }
