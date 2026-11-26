"""SQLite-backed searchable History window with instant conversation preview & restore."""

from __future__ import annotations

import datetime
from pathlib import Path
from typing import Any, Callable

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gtk

from db import get_captures_dir
from engine import AIShotEngine
from .markdown_renderer import _copy_text_to_clipboard
from .theme import install_css
from .web_renderer import HtmlWebView


def _format_ts(ts_ms: int) -> str:
    dt = datetime.datetime.fromtimestamp(ts_ms / 1000.0)
    now = datetime.datetime.now()
    if dt.date() == now.date():
        return dt.strftime("Today %H:%M")
    return dt.strftime("%b %d, %H:%M")


class HistoryWindow(Adw.ApplicationWindow):
    """Split-pane SQLite history explorer for all AIShot captures and conversations."""

    def __init__(
        self,
        app: Adw.Application,
        engine: AIShotEngine,
        *,
        on_reopen_session: Callable[[str], None] | None = None,
    ) -> None:
        super().__init__(application=app, title="AIShot History")
        install_css()
        self.engine = engine
        self._on_reopen_session = on_reopen_session
        self._selected_session_id = ""
        self._pinned_only = False

        self.set_default_size(880, 560)
        self._build_ui()
        self.refresh_list()

        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect(
            "key-pressed",
            lambda _c, kv, _kc, _st: (self.close(), True)[1] if kv == Gdk.KEY_Escape else False,
        )
        self.add_controller(key_ctrl)

    def _build_ui(self) -> None:
        split = Adw.NavigationSplitView()
        self.set_content(split)

        # ---- Sidebar ----
        side_page = Adw.NavigationPage(title="History")
        side_toolbar = Adw.ToolbarView()
        side_header = Adw.HeaderBar()
        side_toolbar.add_top_bar(side_header)

        pin_filter = Gtk.ToggleButton()
        pin_filter.set_icon_name("view-pin-symbolic")
        pin_filter.set_tooltip_text("Pinned only")
        pin_filter.connect("toggled", self._on_pin_filter_toggled)
        side_header.pack_end(pin_filter)

        side_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        side_box.set_margin_top(6)
        side_box.set_margin_bottom(6)
        side_box.set_margin_start(8)
        side_box.set_margin_end(8)

        self._search_entry = Gtk.SearchEntry()
        self._search_entry.set_placeholder_text("Search captures & answers...")
        self._search_entry.connect("search-changed", lambda *_: self.refresh_list())
        side_box.append(self._search_entry)

        sc = Gtk.ScrolledWindow(vexpand=True)
        sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self._listbox = Gtk.ListBox()
        self._listbox.add_css_class("navigation-sidebar")
        self._listbox.connect("row-selected", self._on_row_selected)
        sc.set_child(self._listbox)
        side_box.append(sc)

        side_toolbar.set_content(side_box)
        side_page.set_child(side_toolbar)
        split.set_sidebar(side_page)

        # ---- Detail Pane ----
        detail_page = Adw.NavigationPage(title="Details")
        detail_toolbar = Adw.ToolbarView()
        detail_header = Adw.HeaderBar()
        detail_toolbar.add_top_bar(detail_header)

        self._reopen_btn = Gtk.Button(label="Continue in Popup")
        self._reopen_btn.add_css_class("suggested-action")
        self._reopen_btn.set_sensitive(False)
        self._reopen_btn.connect("clicked", self._on_reopen_clicked)
        detail_header.pack_end(self._reopen_btn)

        self._pin_btn = Gtk.ToggleButton()
        self._pin_btn.set_icon_name("view-pin-symbolic")
        self._pin_btn.set_tooltip_text("Pin capture")
        self._pin_btn.set_sensitive(False)
        self._pin_btn.connect("toggled", self._on_toggle_pin_session)
        detail_header.pack_end(self._pin_btn)

        self._del_btn = Gtk.Button.new_from_icon_name("user-trash-symbolic")
        self._del_btn.add_css_class("destructive-action")
        self._del_btn.set_tooltip_text("Delete entry")
        self._del_btn.set_sensitive(False)
        self._del_btn.connect("clicked", self._on_delete_clicked)
        detail_header.pack_end(self._del_btn)

        detail_scroll = Gtk.ScrolledWindow(vexpand=True)
        self._detail_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self._detail_box.set_margin_top(14)
        self._detail_box.set_margin_bottom(14)
        self._detail_box.set_margin_start(16)
        self._detail_box.set_margin_end(16)
        detail_scroll.set_child(self._detail_box)
        detail_toolbar.set_content(detail_scroll)
        detail_page.set_child(detail_toolbar)
        split.set_content(detail_page)

    def _on_pin_filter_toggled(self, btn: Gtk.ToggleButton) -> None:
        self._pinned_only = btn.get_active()
        self.refresh_list()

    def refresh_list(self) -> None:
        child = self._listbox.get_first_child()
        while child is not None:
            nxt = child.get_next_sibling()
            self._listbox.remove(child)
            child = nxt

        query = self._search_entry.get_text()
        sessions = self.engine.db.list_sessions(query=query, pinned_only=self._pinned_only, limit=150)

        for s in sessions:
            row = Gtk.ListBoxRow()
            row._session_id = s["id"]  # type: ignore[attr-defined]
            hbox = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
            hbox.set_margin_top(6)
            hbox.set_margin_bottom(6)
            hbox.set_margin_start(6)
            hbox.set_margin_end(6)

            thumb_path = s.get("annotated_image_path") or s.get("crop_image_path") or s.get("full_image_path") or ""
            if thumb_path and Path(thumb_path).exists():
                pic = Gtk.Picture.new_for_filename(thumb_path)
                pic.set_content_fit(Gtk.ContentFit.COVER)
                pic.set_size_request(52, 38)
                fr = Gtk.Frame()
                fr.add_css_class("aishot-thumb-frame")
                fr.set_child(pic)
                hbox.append(fr)

            vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, hexpand=True)
            title = s.get("title") or "Untitled capture"
            t_lbl = Gtk.Label(label=title, xalign=0.0, ellipsize=3)
            t_lbl.add_css_class("heading")
            sub = f"{'📌 ' if s.get('pinned') else ''}{s['provider_id']} • {_format_ts(s['updated_at'])}"
            s_lbl = Gtk.Label(label=sub, xalign=0.0, ellipsize=3)
            s_lbl.add_css_class("dim-label")
            vbox.append(t_lbl)
            vbox.append(s_lbl)
            hbox.append(vbox)

            row.set_child(hbox)
            self._listbox.append(row)

        first = self._listbox.get_row_at_index(0)
        if first is not None:
            self._listbox.select_row(first)
        else:
            self._show_empty_detail()

    def _show_empty_detail(self) -> None:
        self._selected_session_id = ""
        self._reopen_btn.set_sensitive(False)
        self._pin_btn.set_sensitive(False)
        self._del_btn.set_sensitive(False)
        self._clear_detail()
        lbl = Gtk.Label(label="No captures saved yet. Double-press PrtScr to try AI Shot!", wrap=True)
        lbl.add_css_class("dim-label")
        lbl.set_margin_top(48)
        self._detail_box.append(lbl)

    def _clear_detail(self) -> None:
        child = self._detail_box.get_first_child()
        while child is not None:
            nxt = child.get_next_sibling()
            self._detail_box.remove(child)
            child = nxt

    def _on_row_selected(self, _lb: Gtk.ListBox, row: Gtk.ListBoxRow | None) -> None:
        if row is None:
            return
        sid = getattr(row, "_session_id", "")
        if not sid:
            return
        session = self.engine.db.get_session(sid)
        if not session:
            return
        self._selected_session_id = sid
        self._reopen_btn.set_sensitive(True)
        self._pin_btn.set_sensitive(True)
        self._del_btn.set_sensitive(True)
        self._pin_btn.handler_block_by_func(self._on_toggle_pin_session)
        self._pin_btn.set_active(bool(session.get("pinned")))
        self._pin_btn.handler_unblock_by_func(self._on_toggle_pin_session)

        self._clear_detail()

        # Metadata header
        meta = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        badge = Gtk.Label(label=f"{session['provider_id']} / {session['model_id']}")
        badge.add_css_class("aishot-badge")
        meta.append(badge)
        ts = Gtk.Label(label=_format_ts(session["created_at"]), hexpand=True, xalign=1.0)
        ts.add_css_class("dim-label")
        meta.append(ts)
        self._detail_box.append(meta)

        # Images preview row
        img_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=10)
        for cap_label, path_key in (("Selected Area", "annotated_image_path"), ("Selected Area", "crop_image_path"), ("Full Screen", "full_image_path")):
            if path_key == "crop_image_path" and session.get("annotated_image_path"):
                continue
            p = session.get(path_key) or ""
            if p and Path(p).exists():
                card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
                pic = Gtk.Picture.new_for_filename(p)
                pic.set_content_fit(Gtk.ContentFit.CONTAIN)
                pic.set_size_request(240, 150)
                fr = Gtk.Frame()
                fr.add_css_class("aishot-thumb-frame")
                fr.set_child(pic)
                card.append(fr)
                cap = Gtk.Label(label=cap_label, xalign=0.0)
                cap.add_css_class("dim-label")
                card.append(cap)
                img_row.append(card)
        self._detail_box.append(img_row)

        # Messages rendered cleanly via WebKit 6.0 HTML view
        msgs = session.get("messages") or []
        wv = HtmlWebView()
        wv.set_size_request(-1, 340)
        wv.set_turns(msgs, is_streaming=False)
        self._detail_box.append(wv)

        btn_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        last_ans = next((m.get("content") or "" for m in reversed(msgs) if m.get("role") == "assistant"), "")
        if last_ans:
            copy_btn = Gtk.Button(label="Copy Latest Answer")
            copy_btn.add_css_class("aishot-chip")
            copy_btn.connect("clicked", lambda _b, t=last_ans: _copy_text_to_clipboard(t))
            btn_row.append(copy_btn)

        html_btn = Gtk.Button(label="Open HTML in Browser")
        html_btn.add_css_class("aishot-chip")
        html_btn.connect(
            "clicked",
            lambda _b, s_id=sid, title=session.get("title") or "AIShot": Gtk.UriLauncher.new(
                wv.save_html(get_captures_dir() / s_id / "conversation.html", title=title).as_uri()
            ).launch(self, None, None, None),
        )
        btn_row.append(html_btn)
        self._detail_box.append(btn_row)

    def _on_toggle_pin_session(self, btn: Gtk.ToggleButton) -> None:
        if self._selected_session_id:
            self.engine.db.update_session(self._selected_session_id, pinned=btn.get_active())
            self.refresh_list()

    def _on_delete_clicked(self, _btn: Gtk.Button) -> None:
        if self._selected_session_id:
            self.engine.db.delete_session(self._selected_session_id)
            self.refresh_list()

    def _on_reopen_clicked(self, _btn: Gtk.Button) -> None:
        if self._selected_session_id and self._on_reopen_session:
            self._on_reopen_session(self._selected_session_id)
