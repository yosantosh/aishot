"""Read the text around a selection from the focused app through the accessibility API (AT-SPI).

Works for GTK/GNOME apps (Text Editor, Evolution, Geary, Papers, Files), LibreOffice, Qt apps, and
Chromium/Electron apps once accessibility is enabled. Bounded by node count and a deadline so a
huge tree (e.g. a long chat) never slows the answer down.
"""

from __future__ import annotations

import os
import re
import threading
import time
from typing import Any

try:
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    _HAVE_ATSPI = True
except Exception:  # pragma: no cover - depends on system packages
    Atspi = None  # type: ignore[assignment]
    _HAVE_ATSPI = False

MAX_NODES = 2500
MAX_DEPTH = 45
CONTEXT_CHARS = 24000
SIDE_CHARS = 6000
_TEXT_ROLES = {"paragraph", "text", "heading", "section", "document text", "document web", "entry",
               "label", "list item", "table cell", "terminal", "static", "article", "document frame"}

_lock = threading.Lock()


def available() -> bool:
    return _HAVE_ATSPI


def prewarm() -> None:
    """Connect to the accessibility bus once at startup (~150 ms) so the first lookup is fast."""
    if not _HAVE_ATSPI:
        return

    def _worker() -> None:
        with _lock:
            try:
                Atspi.get_desktop(0).get_child_count()
            except Exception:
                pass

    threading.Thread(target=_worker, daemon=True).start()


def _norm(text: str) -> str:
    text = text.replace("\u2019", "'").replace("\u201c", '"').replace("\u201d", '"').replace("\ufffc", " ")
    return re.sub(r"\s+", " ", text).strip().lower()


def _node_text(node: Any) -> str:
    try:
        if node.get_text_iface() is None:
            return ""
        n = Atspi.Text.get_character_count(node)
        if n <= 0:
            return ""
        return Atspi.Text.get_text(node, 0, min(n, 200_000)) or ""
    except Exception:
        return ""


def _find_app(pid: int) -> Any:
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        try:
            if app is not None and app.get_process_id() == pid:
                return app
        except Exception:
            continue
    return None


_app_cache: dict[int, tuple[float, Any]] = {}


def _cached_app(pid: int) -> Any:
    now = time.monotonic()
    hit = _app_cache.get(pid)
    if hit and now - hit[0] < 30:
        try:
            if hit[1].get_process_id() == pid:
                return hit[1]
        except Exception:
            pass
    app = _find_app(pid)
    if app is not None:
        _app_cache[pid] = (now, app)
    return app


def _active_frame(app: Any) -> Any:
    frames = []
    for i in range(app.get_child_count()):
        fr = app.get_child_at_index(i)
        if fr is None:
            continue
        frames.append(fr)
        try:
            if fr.get_state_set().contains(Atspi.StateType.ACTIVE):
                return fr
        except Exception:
            pass
    return frames[0] if frames else None


def _search(root: Any, target: str, t_end: float) -> tuple[Any, int] | None:
    """Depth-first search for the node that owns the selection (or contains its text)."""
    stack = [(root, 0)]
    visited = 0
    text_match = None
    while stack and visited < MAX_NODES and time.monotonic() < t_end:
        node, depth = stack.pop()
        visited += 1
        if node is None:
            continue
        try:
            if node.get_text_iface() is not None:
                if Atspi.Text.get_n_selections(node) > 0:
                    rng = Atspi.Text.get_selection(node, 0)
                    if rng.end_offset > rng.start_offset:
                        return node, rng.start_offset
                if text_match is None and target:
                    if target[:60] in _norm(_node_text(node)):
                        text_match = (node, -1)
        except Exception:
            pass
        if depth >= MAX_DEPTH:
            continue
        try:
            state = node.get_state_set()
            if not state.contains(Atspi.StateType.SHOWING) and depth > 2:
                continue
            count = min(node.get_child_count(), 400)
        except Exception:
            continue
        for j in range(count - 1, -1, -1):
            try:
                stack.append((node.get_child_at_index(j), depth + 1))
            except Exception:
                pass
    return text_match


def _container_text(node: Any, selected: str) -> str:
    """Climb from the selection node until we hold enough surrounding text (a message, page, or section)."""
    best = _node_text(node)
    cur = node
    want = max(1200, len(selected) * 4)
    for _ in range(8):
        if len(best) >= want:
            break
        try:
            parent = cur.get_parent()
        except Exception:
            break
        if parent is None:
            break
        try:
            role = parent.get_role_name()
        except Exception:
            role = ""
        if role in ("frame", "application", "window"):
            break
        parts = []
        try:
            for j in range(min(parent.get_child_count(), 600)):
                t = _node_text(parent.get_child_at_index(j))
                if t.strip():
                    parts.append(t.strip())
        except Exception:
            pass
        joined = _node_text(parent) if parent.get_text_iface() is not None else ""
        candidate = joined if len(joined) > len("\n".join(parts)) else "\n".join(parts)
        if len(candidate) > CONTEXT_CHARS * 3:
            break
        if len(candidate) > len(best):
            best = candidate
        cur = parent
    return best


def _window(full: str, selected: str) -> str:
    full = full.replace("\ufffc", " ").strip()
    if len(full) <= CONTEXT_CHARS:
        return full
    idx = _norm(full).find(_norm(selected)[:80])
    if idx < 0:
        return full[:CONTEXT_CHARS] + " …"
    start = max(0, idx - SIDE_CHARS)
    end = min(len(full), idx + len(selected) + SIDE_CHARS)
    return ("… " if start else "") + full[start:end] + (" …" if end < len(full) else "")


def read_selection_context(pid: int, selected: str, deadline_s: float = 0.25) -> str:
    """Surrounding text for `selected` in the app with `pid`, or "" if unavailable within the deadline."""
    if not _HAVE_ATSPI or not pid or len(selected.strip()) < 2:
        return ""
    t_end = time.monotonic() + deadline_s
    # AT-SPI clients are not thread-safe; serialize lookups
    if not _lock.acquire(timeout=deadline_s):
        return ""
    try:
        app = _cached_app(pid)
        if app is None:
            return ""
        frame = _active_frame(app)
        if frame is None:
            return ""
        hit = _search(frame, _norm(selected), t_end)
        if not hit:
            return ""
        text = _container_text(hit[0], selected)
        if _norm(selected)[:40] not in _norm(text):
            return ""
        out = _window(text, selected)
        # Only useful if it adds meaningfully more than the selection itself
        return out if len(out) > len(selected) + 40 else ""
    except Exception:
        return ""
    finally:
        _lock.release()


VISIBLE_MAX_CHARS = 6000
_SKIP_ROLES = {"menu bar", "menu", "menu item", "tool bar", "push button", "toggle button", "scroll bar",
               "status bar", "tab list", "page tab list", "separator", "icon", "image", "check box",
               "radio button", "combo box", "spin button", "slider", "tool tip", "notification"}


# pid -> the largest text node found last time (the reading area). Re-reading a cached node costs
# one call (~2 ms) instead of a full tree walk (~100-300 ms).
_reading_node_cache: dict[int, Any] = {}


def _walk_visible_text(frame: Any, t_end: float) -> tuple[list[str], Any]:
    parts: list[str] = []
    total = 0
    seen: set[str] = set()
    best_node, best_len = None, 0
    stack = [(frame, 0)]
    visited = 0
    while stack and visited < MAX_NODES and time.monotonic() < t_end and total < VISIBLE_MAX_CHARS * 2:
        node, depth = stack.pop()
        visited += 1
        if node is None:
            continue
        try:
            role = node.get_role_name()
            state = node.get_state_set()
        except Exception:
            continue
        if depth > 1 and not state.contains(Atspi.StateType.SHOWING):
            continue
        if role in _SKIP_ROLES:
            continue
        try:
            has_text = node.get_text_iface() is not None
            n_children = node.get_child_count()
        except Exception:
            continue
        if has_text and (n_children == 0 or role in ("paragraph", "heading", "document text")):
            txt = _node_text(node).replace("\ufffc", " ").strip()
            if len(txt) > 2 and txt[:80] not in seen:
                seen.add(txt[:80])
                parts.append(txt)
                total += len(txt) + 1
                if len(txt) > best_len:
                    best_node, best_len = node, len(txt)
            if role in ("paragraph", "heading", "document text"):
                continue
        if depth >= MAX_DEPTH:
            continue
        for j in range(min(n_children, 400) - 1, -1, -1):
            try:
                stack.append((node.get_child_at_index(j), depth + 1))
            except Exception:
                pass
    return parts, (best_node if best_len >= 200 else None)


def read_visible_text(pid: int, deadline_s: float = 0.25) -> str:
    """Text currently SHOWING in the focused window of `pid` (reading area first, chrome skipped).

    Used by quick-ask to learn what the user is looking at right now, with no selection needed.
    """
    if not _HAVE_ATSPI or not pid:
        return ""
    t_end = time.monotonic() + deadline_s
    if not _lock.acquire(timeout=deadline_s):
        return ""
    try:
        cached = _reading_node_cache.get(pid)
        if cached is not None:
            try:
                if cached.get_state_set().contains(Atspi.StateType.SHOWING):
                    txt = _node_text(cached).replace("\ufffc", " ").strip()
                    if len(txt) >= 200:
                        return txt[:VISIBLE_MAX_CHARS]
            except Exception:
                pass
            _reading_node_cache.pop(pid, None)
        app = _cached_app(pid)
        frame = _active_frame(app) if app is not None else None
        if frame is None:
            return ""
        parts, reading = _walk_visible_text(frame, t_end)
        if reading is not None:
            _reading_node_cache[pid] = reading
        text = "\n".join(parts)
        return text[:VISIBLE_MAX_CHARS] if len(text) >= 40 else ""
    except Exception:
        return ""
    finally:
        _lock.release()


def focused_window(deadline_s: float = 0.2) -> dict[str, Any] | None:
    """{pid, title, wm_class} of the window that has focus, from the accessibility tree.

    Fallback for when the shell extension did not send window details (e.g. an older extension
    build still loaded in the session). Ignores AIShot's own popup and the shell itself.
    """
    if not _HAVE_ATSPI:
        return None
    t_end = time.monotonic() + deadline_s
    if not _lock.acquire(timeout=deadline_s):
        return None
    try:
        desktop = Atspi.get_desktop(0)
        own_pid = os.getpid()
        for i in range(desktop.get_child_count()):
            if time.monotonic() > t_end:
                break
            app = desktop.get_child_at_index(i)
            if app is None:
                continue
            try:
                pid = app.get_process_id()
                name = app.get_name() or ""
            except Exception:
                continue
            if pid == own_pid or name in ("gnome-shell", "aishot_daemon.py"):
                continue
            for j in range(min(app.get_child_count(), 20)):
                fr = app.get_child_at_index(j)
                try:
                    if fr is not None and fr.get_state_set().contains(Atspi.StateType.ACTIVE):
                        _app_cache[pid] = (time.monotonic(), app)
                        return {"pid": pid, "title": fr.get_name() or "", "wm_class": name, "gtk_app_id": ""}
                except Exception:
                    continue
        return None
    except Exception:
        return None
    finally:
        _lock.release()


def prewarm_visible(pid: int) -> None:
    """Locate the reading node in the background when the user focuses a window."""
    if not _HAVE_ATSPI or not pid or pid in _reading_node_cache:
        return
    threading.Thread(target=lambda: read_visible_text(pid, 1.0), daemon=True).start()
