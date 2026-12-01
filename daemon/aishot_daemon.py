#!/usr/bin/python3
"""AIShot persistent GTK4/Libadwaita background daemon & D-Bus service."""

from __future__ import annotations

import json
import logging
import os
import signal
import sys
import threading
from pathlib import Path
from typing import Any

# Ensure daemon/ package modules resolve regardless of cwd
DAEMON_DIR = Path(__file__).resolve().parent
if str(DAEMON_DIR) not in sys.path:
    sys.path.insert(0, str(DAEMON_DIR))

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gio, GLib, Gtk

from a11y_context import focused_window, prewarm as a11y_prewarm, prewarm_visible
from db import Database
from engine import AIShotEngine
from ui.history_window import HistoryWindow
from ui.popup_window import FloatingPopupWindow
from ui.settings_window import SettingsWindow
from ui.theme import install_css
from ui.web_renderer import prewarm_webkit


BUS_NAME = "io.github.aishot.Daemon"
MAX_QUICK_POPUPS = 8


def _window_at(selection: dict[str, Any]) -> dict[str, Any] | None:
    """The app window a screenshot was taken over (the extension sends target_pid + window list)."""
    pid = int(selection.get("target_pid") or 0)
    wins = selection.get("windows") or []
    return next((w for w in wins if int(w.get("pid") or 0) == pid), None) if pid else None


def _owner_key(win: dict[str, Any] | None) -> str:
    """Stable key for the app window a quick-ask popup belongs to."""
    if not win:
        return "unknown"
    if win.get("id"):
        return f"id:{win['id']}"
    return f"pid:{win.get('pid', 0)}:{win.get('title', '')}"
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
    <method name="PrewarmContext">
      <arg type="s" direction="in" name="windows_json"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="TriggerTextSelection">
      <arg type="s" direction="in" name="selected_text"/>
      <arg type="s" direction="in" name="meta_json"/>
      <arg type="s" direction="out" name="json_result"/>
    </method>
    <method name="PushWebContext">
      <arg type="s" direction="in" name="context_json"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="PrewarmSelection">
      <arg type="s" direction="in" name="window_json"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="OpenQuickAsk">
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="OpenQuickAskWithContext">
      <arg type="s" direction="in" name="meta_json"/>
      <arg type="b" direction="out" name="ok"/>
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
    <signal name="PopupOwner">
      <arg type="s" name="window_title"/>
      <arg type="t" name="owner_window_id"/>
      <arg type="u" name="owner_pid"/>
      <arg type="s" name="owner_title"/>
    </signal>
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
        self._quick_sid = ""  # pre-built hidden quick-ask popup, not yet owned by any app window
        self._quick_by_owner: dict[str, str] = {}  # owner app-window key -> quick-ask session id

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
        # App icon for History/Settings/popup windows (installed into the hicolor theme by install.sh)
        Gtk.Window.set_default_icon_name(BUS_NAME)
        prewarm_webkit()
        self.hold()  # Keep daemon warm in background for <15ms popup opens

        self.db = Database()
        self.engine = AIShotEngine(self.db)
        a11y_prewarm()
        # Warm provider/model cache silently in background
        self.engine.auto_detect_all(refresh_models=False)
        GLib.timeout_add(1500, self._prebuild_quick_ask)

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
            elif method_name == "PrewarmContext":
                (win_raw,) = parameters.unpack()
                wins = json.loads(win_raw) if win_raw else []
                self.engine.prewarm_context(wins)
                self.engine.prewarm_provider(needs_vision=True)
                invocation.return_value(GLib.Variant("(b)", (True,)))
            elif method_name == "TriggerTextSelection":
                text, meta_raw = parameters.unpack()
                meta = json.loads(meta_raw) if meta_raw else {}
                result = self._handle_trigger_text_selection(text, meta)
                invocation.return_value(GLib.Variant("(s)", (json.dumps(result),)))
            elif method_name == "PushWebContext":
                (raw,) = parameters.unpack()
                ok = self.engine.web_context.push(json.loads(raw) if raw else {})
                invocation.return_value(GLib.Variant("(b)", (ok,)))
            elif method_name == "PrewarmSelection":
                (win_raw,) = parameters.unpack()
                win = json.loads(win_raw) if win_raw else {}
                if self.engine.is_doc_context_enabled() and win:
                    self.engine.doc_context.prewarm_for_window(win)
                    if self.engine.is_a11y_context_enabled() and win.get("pid"):
                        prewarm_visible(int(win["pid"]))
                self.engine.prewarm_provider(needs_vision=False)
                invocation.return_value(GLib.Variant("(b)", (True,)))
            elif method_name in ("OpenQuickAsk", "OpenQuickAskWithContext"):
                # OpenQuickAsk (no args) is kept for extension builds loaded before the context version
                args = parameters.unpack() if method_name == "OpenQuickAskWithContext" else ("",)
                self.open_quick_ask(json.loads(args[0]) if args[0] else {})
                invocation.return_value(GLib.Variant("(b)", (True,)))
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

    def _emit_popup_owner(self, title: str, owner: dict[str, Any]) -> None:
        """Tell the shell extension which app window this popup belongs to."""
        if self._dbus_conn is None or not title or not owner:
            return
        self._dbus_conn.emit_signal(
            None,
            OBJECT_PATH,
            BUS_NAME,
            "PopupOwner",
            GLib.Variant(
                "(stus)",
                (title, int(owner.get("id") or 0), int(owner.get("pid") or 0), str(owner.get("title") or "")),
            ),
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

    def _stream_into_popup(
        self, win: FloatingPopupWindow, sid: str, msg_id: int, prepare: Any
    ) -> None:
        """Run the slow prompt preparation off the GTK thread, then start the provider turn."""
        assert self.engine is not None
        engine = self.engine

        def _worker() -> None:
            try:
                images, prompt = prepare()
            except Exception as exc:
                engine.db.update_message(msg_id, content="", status="error", error_text=str(exc))
                GLib.idle_add(win.fail_stream, f"Could not prepare request: {exc}")
                return
            engine.run_session_turn_async(
                sid,
                msg_id,
                prompt,
                images,
                on_delta=lambda chunk, w=win: GLib.idle_add(w.push_delta, chunk),
                on_status=lambda status, w=win: GLib.idle_add(w._status_lbl.set_text, status),
                on_done=lambda txt, ms, w=win: (
                    GLib.idle_add(w.finish_stream, txt, ms),
                    GLib.idle_add(self._refresh_history_if_open),
                )[0],
                on_error=lambda err, w=win: GLib.idle_add(w.fail_stream, err),
            )

        threading.Thread(target=_worker, daemon=True).start()

    def _handle_trigger_aishot(
        self, full_path: str, crop_path: str, selection: dict[str, Any]
    ) -> dict[str, str]:
        assert self.engine is not None
        sid, msg_id = self.engine.begin_capture_session(full_path, crop_path, selection)
        win = self._create_popup(sid)
        win.set_owner(_window_at(selection))
        win.begin_assistant_stream()
        win.present()
        self._stream_into_popup(
            win,
            sid,
            msg_id,
            lambda: self.engine.prepare_capture_turn(sid, full_path, crop_path, selection),
        )
        return {"session_id": sid, "window_title": win.get_title() or ""}

    def _handle_trigger_text_selection(self, text: str, meta: dict[str, Any]) -> dict[str, str]:
        assert self.engine is not None
        text = (text or "").strip()
        if len(text) < 2:
            raise ValueError("Selection is empty")
        sid, msg_id, _pid, _mid = self.engine.begin_text_selection_session(text, meta)
        win = self._create_popup(sid)
        win.set_owner(meta.get("window"))
        win.begin_assistant_stream()
        win.present()
        self._stream_into_popup(
            win,
            sid,
            msg_id,
            lambda: self.engine.prepare_text_selection_turn(sid, text, meta),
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
            on_owner_changed=self._emit_popup_owner,
        )
        self._popups[session_id] = win

        def _on_close(_w: FloatingPopupWindow) -> bool:
            self._popups.pop(session_id, None)
            owned = [k for k, v in self._quick_by_owner.items() if v == session_id]
            for k in owned:
                self._quick_by_owner.pop(k, None)
            if owned or session_id == self._quick_sid:
                if not (self.engine.db.get_session(session_id) or {}).get("messages"):
                    self.engine.db.delete_session(session_id)
                if session_id == self._quick_sid:
                    self._quick_sid = ""
                GLib.timeout_add(400, self._prebuild_quick_ask)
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

    def open_quick_ask(self, meta: dict[str, Any] | None = None) -> None:
        """Toggle the quick-ask popup. A hidden window is pre-built so opening takes one frame;
        personalized suggestions are computed on a worker thread and filled in right after."""
        assert self.engine is not None
        meta = dict(meta or {})
        # Read the focused app now, before our popup takes focus. Covers extension builds that send
        # no window details; the extension's own info wins when present.
        if not (meta.get("window") or {}).get("title") and self.engine.is_a11y_context_enabled():
            fw = focused_window(0.2)
            if fw:
                meta["window"] = fw
        # Shortcut pressed while one of our quick-ask popups is focused (the extension then reports
        # that popup, or nothing, as the window): close that popup.
        win_meta = meta.get("window") or {}
        is_own_popup = (win_meta.get("title") or "").startswith("AIShot — ") or (
            win_meta.get("gtk_app_id") == BUS_NAME
        )
        if is_own_popup or not win_meta:
            for qsid in list(self._quick_by_owner.values()):
                qwin = self._popups.get(qsid)
                if qwin is not None and qwin.is_active():
                    qwin.close()
                    return

        # One quick-ask popup per app window: toggle the one already assigned to this window
        owner = _owner_key(win_meta)
        existing_sid = self._quick_by_owner.get(owner)
        existing = self._popups.get(existing_sid) if existing_sid else None
        if existing is not None:
            if existing.is_active():
                existing.close()
            else:
                existing.present()
                existing.focus_prompt()
            return

        win = self._popups.get(self._quick_sid) if self._quick_sid else None
        if win is None:
            self._quick_sid = self.engine.create_quick_ask_session()
            win = self._create_popup(self._quick_sid)
        sid = self._quick_sid
        self._quick_sid = ""  # adopted by this owner; a fresh hidden one is pre-built below
        self._quick_by_owner[owner] = sid
        win.set_owner(meta.get("window"))
        self._limit_quick_popups()
        GLib.timeout_add(400, self._prebuild_quick_ask)

        self.engine.prewarm_provider(needs_vision=False)
        # Never show chips/badge from a previous app while the new context is being built
        win.set_quick_context({})
        win.set_suggestions([])
        win.present()
        win.focus_prompt()

        engine = self.engine
        engine.mark_quick_context_pending(sid)

        def _suggest() -> None:
            try:
                chips, ctx = engine.build_quick_suggestions(meta)
            except Exception:
                chips, ctx = [], {}
            engine.attach_quick_context(sid, ctx)
            GLib.idle_add(lambda: (win.set_quick_context(ctx), win.set_suggestions(chips), False)[2])
            # Then let the chosen suggestion LLM refine them (instant chips stay if it's slow/fails)
            if engine.get_suggestion_provider():
                better = engine.llm_quick_suggestions(ctx, chips)
                if better:
                    GLib.idle_add(lambda: (win.set_suggestions(better), False)[1])

        threading.Thread(target=_suggest, daemon=True).start()

    def _limit_quick_popups(self) -> None:
        """Each popup holds a WebKit view (~60-100 MB); close the oldest beyond the limit.
        Conversations stay in History."""
        while len(self._quick_by_owner) > MAX_QUICK_POPUPS:
            oldest_owner = next(iter(self._quick_by_owner))
            old = self._popups.get(self._quick_by_owner.pop(oldest_owner))
            if old is not None:
                old.close()

    def _prebuild_quick_ask(self) -> bool:
        """Build (but do not show) the next quick-ask window in idle time."""
        if self.engine is None:
            return False
        if self._quick_sid and self._quick_sid in self._popups:
            return False
        self._quick_sid = self.engine.create_quick_ask_session()
        self._create_popup(self._quick_sid)
        return False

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
    # Stage timings go to the journal: journalctl --user -f | grep aishot.timing
    logging.basicConfig(
        level=logging.INFO if os.environ.get("AISHOT_TIMING", "1") == "1" else logging.WARNING,
        format="%(name)s: %(message)s",
    )
    app = AIShotApplication()
    return app.run(sys.argv)


if __name__ == "__main__":
    raise SystemExit(main())
