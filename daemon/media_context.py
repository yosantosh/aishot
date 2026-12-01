"""Now-playing info from MPRIS media players (Spotify, Rhythmbox, VLC, Totem, Celluloid, browsers...)."""

from __future__ import annotations

from typing import Any

try:
    from gi.repository import Gio, GLib

    _HAVE_GIO = True
except Exception:  # pragma: no cover
    _HAVE_GIO = False

MPRIS_PREFIX = "org.mpris.MediaPlayer2."
MPRIS_PATH = "/org/mpris/MediaPlayer2"
PLAYER_IFACE = "org.mpris.MediaPlayer2.Player"
TIMEOUT_MS = 150


def _bus() -> Any:
    return Gio.bus_get_sync(Gio.BusType.SESSION, None)


def _call(bus: Any, dest: str, path: str, iface: str, method: str, args: Any, reply: str) -> Any:
    res = bus.call_sync(dest, path, iface, method, args, GLib.VariantType(reply), Gio.DBusCallFlags.NONE, TIMEOUT_MS, None)
    return res.unpack()


def _players(bus: Any) -> list[str]:
    (names,) = _call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames", None, "(as)")
    return [n for n in names if n.startswith(MPRIS_PREFIX)]


def _owner_pid(bus: Any, name: str) -> int:
    try:
        (pid,) = _call(
            bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "GetConnectionUnixProcessID", GLib.Variant("(s)", (name,)), "(u)",
        )
        return int(pid)
    except Exception:
        return 0


def _player_props(bus: Any, name: str) -> dict[str, Any]:
    (props,) = _call(
        bus, name, MPRIS_PATH, "org.freedesktop.DBus.Properties", "GetAll",
        GLib.Variant("(s)", (PLAYER_IFACE,)), "(a{sv})",
    )
    return props


def _is_ancestor(pid: int, child: int) -> bool:
    """True if `child` is `pid` or one of its descendants (browsers host MPRIS in a child process)."""
    cur = child
    for _ in range(8):
        if cur == pid:
            return True
        if cur <= 1:
            return False
        try:
            with open(f"/proc/{cur}/stat", encoding="utf-8") as fh:
                cur = int(fh.read().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            return False
    return False


def now_playing(window_pid: int = 0) -> dict[str, Any] | None:
    """Metadata for the player owned by `window_pid` (or its children); else the one that is Playing."""
    if not _HAVE_GIO:
        return None
    try:
        bus = _bus()
        names = _players(bus)
    except Exception:
        return None
    best: dict[str, Any] | None = None
    for name in names:
        try:
            props = _player_props(bus, name)
        except Exception:
            continue
        meta = props.get("Metadata") or {}
        title = str(meta.get("xesam:title") or "").strip()
        if not title:
            continue
        artists = meta.get("xesam:artist") or []
        if isinstance(artists, str):
            artists = [artists]
        info = {
            "player": name[len(MPRIS_PREFIX):].split(".")[0],
            "status": str(props.get("PlaybackStatus") or ""),
            "title": title,
            "artist": ", ".join(str(a) for a in artists if a),
            "album": str(meta.get("xesam:album") or ""),
            "url": str(meta.get("xesam:url") or ""),
            "length_s": int(meta.get("mpris:length") or 0) // 1_000_000,
            "position_s": int(props.get("Position") or 0) // 1_000_000,
        }
        if window_pid:
            if _is_ancestor(window_pid, _owner_pid(bus, name)):
                return info
            continue
        if best is None or (info["status"] == "Playing" and best["status"] != "Playing"):
            best = info
    return best


def _mmss(sec: int) -> str:
    return f"{sec // 60}:{sec % 60:02d}"


def format_now_playing(info: dict[str, Any]) -> str:
    lines = [f"Now playing in {info.get('player') or 'a media player'} ({info.get('status') or 'unknown'}):"]
    lines.append(f"Title: {info['title']}")
    if info.get("artist"):
        lines.append(f"Artist: {info['artist']}")
    if info.get("album"):
        lines.append(f"Album: {info['album']}")
    if info.get("length_s"):
        lines.append(f"Position: {_mmss(info.get('position_s', 0))} of {_mmss(info['length_s'])}")
    if info.get("url") and info["url"].startswith("http"):
        lines.append(f"URL: {info['url'][:200]}")
    return "\n".join(lines)
