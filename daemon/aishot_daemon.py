#!/usr/bin/python3
"""AIShot persistent GTK4/Libadwaita background daemon & D-Bus service."""

from __future__ import annotations

import json
import os
import signal
import sys
from pathlib import Path
from typing import Any

# Ensure daemon/ package modules resolve regardless of cwd
DAEMON_DIR = Path(__file__).resolve().parent
if str(DAEMON_DIR) not in sys.path:
    sys.path.insert(0, str(DAEMON_DIR))

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gio, GLib

from db import Database
from engine import AIShotEngine
from ui.history_window import HistoryWindow
from ui.popup_window import FloatingPopupWindow
from ui.settings_window import SettingsWindow
from ui.theme import install_css
from ui.web_renderer import prewarm_webkit


BUS_NAME = "io.github.aishot.Daemon"
OBJECT_PATH = "/io/github/aishot/Daemon"

DBUS_XML = """
<node>
  <interface name="io.github.aishot.Daemon">
    <method name="Ping">
      <arg type="s" direction="out" name="status"/>
    </method>
    <method name="GetState">
      <arg type="s" direction="out" name="json_state"/>
    </method>
    <method name="GetProviders">
      <arg type="s" direction="out" name="json_providers"/>
    </method>
    <method name="GetModels">
      <arg type="s" direction="in" name="provider_id"/>
      <arg type="b" direction="in" name="force_refresh"/>
      <arg type="s" direction="out" name="json_models"/>
    </method>
    <method name="SetSelection">
      <arg type="s" direction="in" name="provider_id"/>
      <arg type="s" direction="in" name="model_id"/>
      <arg type="s" direction="out" name="json_selection"/>
    </method>
    <method name="AutoDetectAll">
      <arg type="b" direction="in" name="refresh_models"/>
      <arg type="s" direction="out" name="json_providers"/>
    </method>
    <method name="TriggerAIShot">
      <arg type="s" direction="in" name="full_path"/>
      <arg type="s" direction="in" name="crop_path"/>
      <arg type="s" direction="in" name="selection_json"/>
      <arg type="s" direction="out" name="json_result"/>
    </method>
    <method name="OpenHistory">
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="OpenSettings">
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="ReopenSession">
      <arg type="s" direction="in" name="session_id"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <signal name="PinRequested">
      <arg type="s" name="window_title"/>
      <arg type="b" name="pinned"/>
    </signal>
    <signal name="SelectionChanged">
      <arg type="s" name="provider_id"/>
      <arg type="s" name="model_id"/>
    </signal>
  </interface>
</node>
"""


class AIShotApplication(Adw.Application):
    """Single-instance Adwaita service managing DBus API, provider engine, and floating windows."""

    def __init__(self) -> None:
        super().__init__(
            application_id=BUS_NAME,
            flags=Gio.ApplicationFlags.FLAGS_NONE,
        )
        self.add_main_option(
            "daemon",
            ord("d"),
            GLib.OptionFlags.NONE,
            GLib.OptionArg.NONE,
            "Run silently in background daemon mode",
            None,
        )
        self.add_main_option(
            "settings",
            ord("s"),
            GLib.OptionFlags.NONE,
            GLib.OptionArg.NONE,
            "Open AIShot Settings window",
            None,
        )
        self.db: Database | None = None
        self.engine: AIShotEngine | None = None
        self._dbus_reg_id = 0
        self._dbus_conn: Gio.DBusConnection | None = None
        self._node_info = Gio.DBusNodeInfo.new_for_xml(DBUS_XML)
        self._popups: dict[str, FloatingPopupWindow] = {}
        self._history_win: HistoryWindow | None = None
        self._settings_win: SettingsWindow | None = None
        self._start_settings = False
        self._start_daemon = False

    def do_handle_local_options(self, options: GLib.VariantDict) -> int:
        if options.contains("daemon"):
            self._start_daemon = True
        if options.contains("settings"):
            self._start_settings = True
        return -1

    def do_dbus_register(self, connection: Gio.DBusConnection, object_path: str) -> bool:
        if not Adw.Application.do_dbus_register(self, connection, object_path):
            return False
        self._dbus_conn = connection
        iface = self._node_info.lookup_interface(BUS_NAME)
        self._dbus_reg_id = connection.register_object(
            OBJECT_PATH,
            iface,
            self._on_dbus_method_call,
            None,
            None,
        )
        return True

    def do_dbus_unregister(self, connection: Gio.DBusConnection, object_path: str) -> None:
        if self._dbus_reg_id:
            try:
                connection.unregister_object(self._dbus_reg_id)
            except Exception:
                pass
            self._dbus_reg_id = 0
        self._dbus_conn = None
        Adw.Application.do_dbus_unregister(self, connection, object_path)

    def do_startup(self) -> None:
        Adw.Application.do_startup(self)
        install_css()
        prewarm_webkit()
        self.hold()  # Keep daemon warm in background for <15ms popup opens

        self.db = Database()
        self.engine = AIShotEngine(self.db)
        # Warm provider/model cache silently in background
        self.engine.auto_detect_all(refresh_models=False)

    def do_activate(self) -> None:
        # When invoked directly from terminal/launcher without D-Bus method, open History (or Settings).
        if self._start_settings:
            self._start_settings = False
            self.open_settings()
        elif not self._start_daemon:
            self.open_history()
        self._start_daemon = False

    def do_shutdown(self) -> None:
        if self.db is not None:
            self.db.close()
        Adw.Application.do_shutdown(self)

    # ------------------------------------------------------------------
    # D-Bus Method Dispatch
    # ------------------------------------------------------------------

    def _on_dbus_method_call(
        self,
        _connection: Gio.DBusConnection,
        _sender: str,
        _object_path: str,
        _interface_name: str,
        method_name: str,
        parameters: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        assert self.engine is not None
        try:
            if method_name == "Ping":
                invocation.return_value(GLib.Variant("(s)", ("ok",)))
            elif method_name == "GetState":
                pid = self.engine.get_active_provider_id()
                mid = self.engine.get_active_model_id(pid)
                provs = self.engine.list_providers_fast()
                models = self.engine.get_models(pid, force_refresh=False)
                payload = json.dumps(
                    {
                        "active_provider": pid,
                        "active_model": mid,
                        "providers": provs,
                        "models": models,
                    }
                )
                invocation.return_value(GLib.Variant("(s)", (payload,)))
            elif method_name == "GetProviders":
                payload = json.dumps(self.engine.list_providers_fast())
                invocation.return_value(GLib.Variant("(s)", (payload,)))
            elif method_name == "GetModels":
                pid, force = parameters.unpack()
                models = self.engine.get_models(pid, force_refresh=bool(force))
                invocation.return_value(GLib.Variant("(s)", (json.dumps(models),)))
            elif method_name == "SetSelection":
                pid, mid = parameters.unpack()
                res = self.engine.set_selection(pid, mid)
                self._emit_selection_changed(res["provider_id"], res["model_id"])
                invocation.return_value(GLib.Variant("(s)", (json.dumps(res),)))
            elif method_name == "AutoDetectAll":
                (refresh,) = parameters.unpack()
                res = self.engine.auto_detect_all(refresh_models=bool(refresh))
                invocation.return_value(GLib.Variant("(s)", (json.dumps(res),)))
            elif method_name == "TriggerAIShot":
                full_path, crop_path, sel_raw = parameters.unpack()
                sel = json.loads(sel_raw) if sel_raw else {}
                result = self._handle_trigger_aishot(full_path, crop_path, sel)
                invocation.return_value(GLib.Variant("(s)", (json.dumps(result),)))
            elif method_name == "OpenHistory":
                self.open_history()
                invocation.return_value(GLib.Variant("(b)", (True,)))
            elif method_name == "OpenSettings":
                self.open_settings()
                invocation.return_value(GLib.Variant("(b)", (True,)))
            elif method_name == "ReopenSession":
                (sid,) = parameters.unpack()
                ok = self._open_popup_for_session(sid)
                invocation.return_value(GLib.Variant("(b)", (ok,)))
            else:
                invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    f"Unknown method: {method_name}",
                )
        except Exception as exc:
            invocation.return_dbus_error("io.github.aishot.Error", str(exc))

    def _emit_pin_requested(self, title: str, pinned: bool) -> None:
        if self._dbus_conn is not None and title:
            self._dbus_conn.emit_signal(
                None,
                OBJECT_PATH,
                BUS_NAME,
                "PinRequested",
                GLib.Variant("(sb)", (title, pinned)),
            )

    def _emit_selection_changed(self, provider_id: str, model_id: str) -> None:
        if self._dbus_conn is not None:
            self._dbus_conn.emit_signal(
                None,
                OBJECT_PATH,
                BUS_NAME,
                "SelectionChanged",
                GLib.Variant("(ss)", (provider_id, model_id)),
            )

    # ------------------------------------------------------------------
    # Window orchestration
    # ------------------------------------------------------------------

    def _handle_trigger_aishot(
        self, full_path: str, crop_path: str, selection: dict[str, Any]
    ) -> dict[str, str]:
        assert self.engine is not None
        sid, msg_id, llm_images, prompt = self.engine.create_capture_session(
            full_path, crop_path, selection
        )
        win = self._create_popup(sid)
        win.begin_assistant_stream()
        win.present()

        self.engine.run_session_turn_async(
            sid,
            msg_id,
            prompt,
            llm_images,
            on_delta=lambda chunk, w=win: GLib.idle_add(w.push_delta, chunk),
            on_status=lambda status, w=win: GLib.idle_add(w._status_lbl.set_text, status),
            on_done=lambda txt, ms, w=win: (
                GLib.idle_add(w.finish_stream, txt, ms),
                GLib.idle_add(self._refresh_history_if_open),
            )[0],
            on_error=lambda err, w=win: GLib.idle_add(w.fail_stream, err),
        )
        return {"session_id": sid, "window_title": win.get_title() or ""}

    def _create_popup(self, session_id: str) -> FloatingPopupWindow:
        assert self.engine is not None
        existing = self._popups.get(session_id)
        if existing is not None:
            return existing

        win = FloatingPopupWindow(
            self,
            self.engine,
            session_id,
            on_open_history=self.open_history,
            on_open_settings=self.open_settings,
            on_toggle_pin=self._emit_pin_requested,
        )
        self._popups[session_id] = win

        def _on_close(_w: FloatingPopupWindow) -> bool:
            self._popups.pop(session_id, None)
            return False

        win.connect("close-request", _on_close)
        return win

    def _open_popup_for_session(self, session_id: str) -> bool:
        assert self.engine is not None
        if not self.engine.db.get_session(session_id):
            return False
        win = self._create_popup(session_id)
        win.present()
        return True

    def open_history(self) -> None:
        assert self.engine is not None
        if self._history_win is None:
            self._history_win = HistoryWindow(
                self,
                self.engine,
                on_reopen_session=lambda sid: self._open_popup_for_session(sid),
            )
            self._history_win.connect("close-request", lambda *_: (setattr(self, "_history_win", None), False)[1])
        else:
            self._history_win.refresh_list()
        self._history_win.present()

    def open_settings(self) -> None:
        assert self.engine is not None
        if self._settings_win is None:
            self._settings_win = SettingsWindow(self, self.engine)
            self._settings_win.connect("close-request", lambda *_: (setattr(self, "_settings_win", None), False)[1])
        self._settings_win.present()

    def _refresh_history_if_open(self) -> bool:
        if self._history_win is not None:
            self._history_win.refresh_list()
        return False


def main() -> int:
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    app = AIShotApplication()
    return app.run(sys.argv)


if __name__ == "__main__":
    raise SystemExit(main())
