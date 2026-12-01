#!/usr/bin/python3
"""Chrome/Chromium native-messaging host: forwards page-context messages to the AIShot daemon over D-Bus."""

from __future__ import annotations

import json
import struct
import sys

import gi

from gi.repository import Gio, GLib  # noqa: E402

BUS_NAME = "io.github.aishot.Daemon"
OBJECT_PATH = "/io/github/aishot/Daemon"
MAX_MSG = 1024 * 1024


def _read_message(stream) -> dict | None:
    raw_len = stream.read(4)
    if len(raw_len) < 4:
        return None
    (length,) = struct.unpack("<I", raw_len)
    if length > MAX_MSG:
        stream.read(length)
        return {}
    data = stream.read(length)
    try:
        msg = json.loads(data.decode("utf-8"))
        return msg if isinstance(msg, dict) else {}
    except Exception:
        return {}


def main() -> int:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    stdin = sys.stdin.buffer
    while True:
        msg = _read_message(stdin)
        if msg is None:
            return 0
        if msg.get("type") != "aishot-selection":
            continue
        try:
            bus.call_sync(
                BUS_NAME,
                OBJECT_PATH,
                BUS_NAME,
                "PushWebContext",
                GLib.Variant("(s)", (json.dumps(msg),)),
                GLib.VariantType("(b)"),
                Gio.DBusCallFlags.NONE,
                2000,
                None,
            )
        except Exception:
            # Daemon not running: drop silently, Chrome would kill the host on stderr spam
            pass


if __name__ == "__main__":
    _ = gi
    raise SystemExit(main())
