"""Draggable floating GTK4/Libadwaita AI output window backed by system WebKit 6.0 HTML view."""

from __future__ import annotations

import threading
from pathlib import Path
from typing import Any, Callable

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Adw, Gdk, GdkPixbuf, GLib, Gtk

from db import get_captures_dir
from engine import AIShotEngine
from .markdown_renderer import _copy_text_to_clipboard
from .theme import install_css
from .web_renderer import HtmlWebView


def _context_badge_label(ctx: dict[str, Any]) -> str:
    kind = ctx.get("kind") or ""
    if not (ctx.get("text") or ctx.get("window_image")):
        return ""
    if ctx.get("file_name"):
        where = f" · {ctx['location']}" if ctx.get("location") else ""
        label = f"📄 {ctx['file_name']}{where}"
    elif kind == "media":
        first = (ctx.get("text") or "").splitlines()
        title = next((ln[7:] for ln in first if ln.startswith("Title: ")), "")
        artist = next((ln[8:] for ln in first if ln.startswith("Artist: ")), "")
        label = f"🎵 {title}" + (f" – {artist}" if artist else "")
    elif ctx.get("url"):
        label = f"🌐 {ctx.get('window_title') or ctx['url']}"
    elif ctx.get("source") == "mail store":
        label = f"✉ {ctx.get('location', 'email')}"
    elif ctx.get("window_image"):
        label = f"🖼 {ctx.get('window_title') or 'window snapshot'}"
    else:
        label = f"🪟 {ctx.get('window_title') or ctx.get('app') or 'window'}"
    return label if len(label) <= 48 else label[:47] + "…"


class FloatingPopupWindow(Adw.Window):
    """Compact, draggable near-selection AI answer window rendering HTML/SVG directly in WebKit 6.0."""

    # Starts compact at 57% of the full width and widens with the content up to the full width.
    MAX_POPUP_WIDTH = 520
    DEFAULT_POPUP_WIDTH = round(MAX_POPUP_WIDTH * 0.57)  # 296 px
    DEFAULT_MAX_POPUP_HEIGHT = 480
    MIN_POPUP_WIDTH = DEFAULT_POPUP_WIDTH
    MIN_POPUP_HEIGHT = 96
    INITIAL_POPUP_HEIGHT = 112
    # Window width that is not content: 1px borders + WebView side padding (12px each side)
    CONTENT_SIDE_PADDING = 26

    def __init__(
        self,
        app: Adw.Application,
        engine: AIShotEngine,
        session_id: str,
        *,
        on_open_history: Callable[[], None] | None = None,
        on_open_settings: Callable[[], None] | None = None,
        on_toggle_pin: Callable[[str, bool], None] | None = None,
        on_owner_changed: Callable[[str, dict[str, Any]], None] | None = None,
    ) -> None:
        super().__init__(application=app)
        install_css()

        self.engine = engine
        self.session_id = session_id
        self._on_open_history = on_open_history
        self._on_open_settings = on_open_settings
        self._on_toggle_pin = on_toggle_pin
        self._on_owner_changed = on_owner_changed
        self.owner: dict[str, Any] = {}

        self._pinned = True
        self._streaming = False
        self._turns: list[dict[str, Any]] = []
        self._stream_buffer: list[str] = []
        self._render_scheduled = False
        self._last_answer_text = ""

        self._chrome_expanded = False
        self._last_content_height = 40
        self._content_width_target = self.DEFAULT_POPUP_WIDTH
        self._resize_source_id = 0
        self._last_auto_size = (self.DEFAULT_POPUP_WIDTH, self.INITIAL_POPUP_HEIGHT)
        self._user_resized = False
        self._applying_auto_resize = False

        session = self.engine.db.get_session(session_id)
        if not session:
            raise ValueError(f"Session {session_id} not found")
        self._session = session

        self.set_title(f"AIShot — {session_id[:8]}")
        self.set_default_size(self.DEFAULT_POPUP_WIDTH, self.INITIAL_POPUP_HEIGHT)
        self.set_size_request(self.MIN_POPUP_WIDTH, self.MIN_POPUP_HEIGHT)
        self.set_decorated(False)
        self.set_overflow(Gtk.Overflow.HIDDEN)
        self.add_css_class("aishot-popup-window")

        self.connect("notify::default-width", self._on_default_size_changed)
        self.connect("notify::default-height", self._on_default_size_changed)
        self.connect("close-request", self._on_close_cleanup)

        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect("key-pressed", self._on_key_pressed)
        self.add_controller(key_ctrl)

        self._build_ui()
        self._load_existing_messages()

    def _on_close_cleanup(self, *_args: Any) -> bool:
        if self._resize_source_id:
            GLib.source_remove(self._resize_source_id)
            self._resize_source_id = 0
        return False

    def _on_default_size_changed(self, *_args: Any) -> None:
        if self._applying_auto_resize or not self.get_mapped():
            return
        cur_w, cur_h = self.get_default_size()
        if cur_w <= 0 or cur_h <= 0:
            return
        auto_w, auto_h = self._last_auto_size
        if abs(cur_w - auto_w) > 6 or abs(cur_h - auto_h) > 6:
            self._user_resized = True

    def _on_key_pressed(self, _ctrl: Gtk.EventControllerKey, keyval: int, _keycode: int, _state: Gdk.ModifierType) -> bool:
        if keyval == Gdk.KEY_Escape:
            if self._streaming:
                self.engine.cancel_session(self.session_id)
            else:
                self.close()
            return True
        return False

    def _build_ui(self) -> None:
        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self.set_content(root)

        # ---- Collapsible Top Chrome (Header Bar + Selection Context Strip, hidden by default) ----
        self._top_chrome_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self._top_chrome_box.set_visible(False)
        root.append(self._top_chrome_box)

        handle = Gtk.WindowHandle()
        header = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=2)
        header.add_css_class("aishot-popup-header")
        handle.set_child(header)
        self._top_chrome_box.append(handle)

        title_lbl = Gtk.Label(label="AIShot")
        title_lbl.add_css_class("heading")
        title_lbl.set_margin_end(4)
        header.append(title_lbl)

        self._model_lbl = Gtk.Label(xalign=0.0)
        self._model_lbl.set_ellipsize(3)
        self._model_lbl.set_max_width_chars(22)
        self._model_btn = Gtk.MenuButton()
        self._model_btn.set_child(self._model_lbl)
        self._model_btn.add_css_class("flat")
        self._model_btn.add_css_class("aishot-badge")
        self._update_model_badge()
        self._model_popover = Gtk.Popover()
        self._model_btn.set_popover(self._model_popover)
        self._model_popover.connect("show", self._populate_model_popover)
        header.append(self._model_btn)

        self._spinner = Gtk.Spinner()
        self._spinner.set_visible(False)
        header.append(self._spinner)

        self._status_lbl = Gtk.Label(label="", xalign=0.0)
        self._status_lbl.add_css_class("dim-label")
        self._status_lbl.set_hexpand(True)
        self._status_lbl.set_ellipsize(3)
        header.append(self._status_lbl)

        self._stop_btn = Gtk.Button.new_from_icon_name("media-playback-stop-symbolic")
        self._stop_btn.set_tooltip_text("Stop generation")
        self._stop_btn.add_css_class("flat")
        self._stop_btn.set_visible(False)
        self._stop_btn.connect("clicked", lambda *_: self.engine.cancel_session(self.session_id))
        header.append(self._stop_btn)

        open_html_btn = Gtk.Button.new_from_icon_name("web-browser-symbolic")
        open_html_btn.set_tooltip_text("Open rendered HTML in browser")
        open_html_btn.add_css_class("flat")
        open_html_btn.connect("clicked", self._on_open_in_browser)
        header.append(open_html_btn)

        copy_btn = Gtk.Button.new_from_icon_name("edit-copy-symbolic")
        copy_btn.set_tooltip_text("Copy latest answer")
        copy_btn.add_css_class("flat")
        copy_btn.connect("clicked", self._on_copy_all)
        header.append(copy_btn)

        hist_btn = Gtk.Button.new_from_icon_name("document-open-recent-symbolic")
        hist_btn.set_tooltip_text("Open History")
        hist_btn.add_css_class("flat")
        hist_btn.connect("clicked", lambda *_: self._on_open_history() if self._on_open_history else None)
        header.append(hist_btn)

        cfg_btn = Gtk.Button.new_from_icon_name("emblem-system-symbolic")
        cfg_btn.set_tooltip_text("Open Settings")
        cfg_btn.add_css_class("flat")
        cfg_btn.connect("clicked", lambda *_: self._on_open_settings() if self._on_open_settings else None)
        header.append(cfg_btn)

        self._pin_btn = Gtk.ToggleButton()
        self._pin_btn.set_icon_name("view-pin-symbolic")
        self._pin_btn.set_active(self._pinned)
        self._pin_btn.set_tooltip_text("Keep floating window above")
        self._pin_btn.add_css_class("flat")
        self._pin_btn.connect("toggled", self._on_pin_toggled)
        header.append(self._pin_btn)

        close_btn = Gtk.Button.new_from_icon_name("window-close-symbolic")
        close_btn.set_tooltip_text("Close (Esc)")
        close_btn.add_css_class("flat")
        close_btn.connect("clicked", lambda *_: self.close())
        header.append(close_btn)

        self._context_strip = self._build_context_strip()
        if self._context_strip is not None:
            self._top_chrome_box.append(self._context_strip)

        # ---- Slim Top Drag Handle (visible while top bar is hidden) ----
        self._top_grab_handle = Gtk.WindowHandle()
        grab_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL)
        grab_box.add_css_class("aishot-top-grab")
        grab_pill = Gtk.Box()
        grab_pill.add_css_class("aishot-top-grab-pill")
        grab_pill.set_hexpand(True)
        grab_pill.set_halign(Gtk.Align.CENTER)
        grab_pill.set_valign(Gtk.Align.CENTER)
        grab_box.append(grab_pill)
        self._top_grab_handle.set_child(grab_box)
        root.append(self._top_grab_handle)

        # ---- Unified System WebView Conversation Canvas ----
        self._web_view = HtmlWebView(
            on_content_height=self._on_web_content_height,
            on_content_width=self._on_web_content_width,
        )
        root.append(self._web_view)

        # ---- Quick Chips + Follow-up Bar (wrapped in WindowHandle for easy dragging) ----
        footer_handle = Gtk.WindowHandle()
        self._footer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        self._footer.add_css_class("aishot-footer")
        footer_handle.set_child(self._footer)
        root.append(footer_handle)

        # Preset chips (Explain/Solve/...) are not shown: screenshot and selection answers start clean.
        # Quick-ask popups get a row of personalized starter suggestions instead (set_suggestions).
        # Chips wrap onto a second line instead of scrolling, so no scrollbar is ever shown
        self._chips_box = Gtk.FlowBox()
        self._chips_box.set_selection_mode(Gtk.SelectionMode.NONE)
        self._chips_box.set_homogeneous(False)
        self._chips_box.set_max_children_per_line(4)
        self._chips_box.set_min_children_per_line(1)
        self._chips_box.set_row_spacing(3)
        self._chips_box.set_column_spacing(4)
        self._chips_box.set_activate_on_single_click(False)
        self._chips_box.add_css_class("aishot-chip-flow")
        self._chips_scroll = self._chips_box  # same show/hide handle as before
        self._chips_scroll.set_visible(False)

        self._owner_lbl = Gtk.Label(xalign=0.0)
        self._owner_lbl.add_css_class("aishot-owner-label")
        self._owner_lbl.set_ellipsize(3)
        self._owner_lbl.set_visible(False)
        self._footer.append(self._owner_lbl)

        self._ctx_badge = Gtk.Button()
        self._ctx_badge.add_css_class("flat")
        self._ctx_badge.add_css_class("aishot-ctx-badge")
        self._ctx_badge.set_halign(Gtk.Align.START)
        self._ctx_badge.set_visible(False)
        self._ctx_badge.connect("clicked", self._on_ctx_badge_clicked)
        self._footer.append(self._ctx_badge)
        self._footer.append(self._chips_scroll)

        input_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=4)
        self._footer.append(input_row)

        self._prompt_entry = Gtk.Entry()
        self._prompt_entry.set_hexpand(True)
        is_quick = (self._session.get("selection") or {}).get("mode") == "quick"
        self._prompt_entry.set_placeholder_text(
            "Ask AIShot anything…" if is_quick else "Ask follow-up or tell AI what to visualize..."
        )
        self._prompt_entry.add_css_class("aishot-prompt-entry")
        self._prompt_entry.connect("activate", self._on_entry_activate)
        input_row.append(self._prompt_entry)

        self._send_btn = Gtk.Button.new_from_icon_name("go-next-symbolic")
        self._send_btn.add_css_class("suggested-action")
        self._send_btn.add_css_class("aishot-send-btn")
        self._send_btn.set_tooltip_text("Send follow-up")
        self._send_btn.connect("clicked", self._on_send_or_stop_clicked)
        input_row.append(self._send_btn)

        self._toggle_chrome_btn = Gtk.ToggleButton()
        self._toggle_chrome_btn.set_icon_name("view-more-symbolic")
        self._toggle_chrome_btn.add_css_class("flat")
        self._toggle_chrome_btn.add_css_class("aishot-chrome-toggle")
        self._toggle_chrome_btn.set_tooltip_text("Show controls & selection preview")
        self._toggle_chrome_btn.connect("toggled", self._on_toggle_chrome)
        input_row.append(self._toggle_chrome_btn)

    @staticmethod
    def _load_scaled_picture(image_path: str, max_w: int, max_h: int) -> Gtk.Picture:
        """Load a pre-scaled Gtk.Picture so natural sizing cannot inflate parent containers."""
        try:
            pb = GdkPixbuf.Pixbuf.new_from_file_at_scale(image_path, max_w, max_h, True)
            fmt = Gdk.MemoryFormat.R8G8B8A8 if pb.get_has_alpha() else Gdk.MemoryFormat.R8G8B8
            tex = Gdk.MemoryTexture.new(
                pb.get_width(),
                pb.get_height(),
                fmt,
                pb.read_pixel_bytes(),
                pb.get_rowstride(),
            )
            pic = Gtk.Picture.new_for_paintable(tex)
            pic.set_size_request(min(max_w, pb.get_width()), min(max_h, pb.get_height()))
        except Exception:
            pic = Gtk.Picture.new_for_filename(image_path)
            pic.set_size_request(max_w, max_h)
        pic.set_content_fit(Gtk.ContentFit.CONTAIN)
        pic.set_can_shrink(True)
        return pic

    def _build_context_strip(self) -> Gtk.Box | None:
        crop_path = self._session.get("annotated_image_path") or self._session.get("crop_image_path") or ""
        full_path = self._session.get("full_image_path") or ""
        if not crop_path and not full_path:
            return None

        strip = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        strip.add_css_class("aishot-context-strip")

        thumb_src = crop_path if (crop_path and Path(crop_path).exists()) else full_path
        if thumb_src and Path(thumb_src).exists():
            pic = self._load_scaled_picture(thumb_src, 78, 42)
            frame = Gtk.Frame()
            frame.add_css_class("aishot-thumb-frame")
            frame.set_valign(Gtk.Align.CENTER)
            frame.set_halign(Gtk.Align.START)
            frame.set_child(pic)
            strip.append(frame)

        sel = self._session.get("selection") or {}
        mode_label = (
            "Word / Point Click"
            if sel.get("is_single_click")
            else f"{sel.get('mode', 'area').title()} Selection ({sel.get('w', 0)}×{sel.get('h', 0)})"
        )
        info_lbl = Gtk.Label(label=mode_label, xalign=0.0, hexpand=True)
        info_lbl.add_css_class("dim-label")
        info_lbl.set_ellipsize(3)
        info_lbl.set_valign(Gtk.Align.CENTER)
        strip.append(info_lbl)

        dctx = sel.get("doc_context") or {}
        pdoc = dctx.get("primary_doc") or {}
        if pdoc and pdoc.get("file_name"):
            fname = pdoc["file_name"]
            if len(fname) > 22:
                fname = fname[:20] + "…"
            udesc = f" • {pdoc['unit_desc']}" if pdoc.get("unit_desc") else ""
            doc_badge = Gtk.Label(label=f"📄 {fname}{udesc}")
            doc_badge.add_css_class("aishot-badge")
            doc_badge.set_ellipsize(3)
            doc_badge.set_valign(Gtk.Align.CENTER)
            open_files = dctx.get("open_files") or []
            if open_files:
                doc_badge.set_tooltip_text("Accessible open docs:\n" + "\n".join(open_files[:6]))
            strip.append(doc_badge)

        if full_path and Path(full_path).exists():
            full_btn = Gtk.MenuButton(label="Full Screen")
            full_btn.add_css_class("flat")
            full_btn.add_css_class("aishot-chip")
            full_btn.set_valign(Gtk.Align.CENTER)
            pop = Gtk.Popover()
            full_pic = self._load_scaled_picture(full_path, 480, 270)
            pop.set_child(full_pic)
            full_btn.set_popover(pop)
            strip.append(full_btn)

        return strip

    def _on_toggle_chrome(self, btn: Gtk.ToggleButton) -> None:
        self._chrome_expanded = btn.get_active()
        self._top_chrome_box.set_visible(self._chrome_expanded)
        self._top_grab_handle.set_visible(not self._chrome_expanded)
        btn.set_tooltip_text(
            "Hide controls & selection preview"
            if self._chrome_expanded
            else "Show controls & selection preview"
        )
        if self._resize_source_id:
            GLib.source_remove(self._resize_source_id)
            self._resize_source_id = 0
        self._apply_adaptive_height()

    def _measure_chrome_height(self, width: int) -> int:
        total = 2  # 1px top + bottom window border
        for widget in (self._top_chrome_box, self._top_grab_handle, self._footer):
            if widget.get_visible():
                _, nat_h, _, _ = widget.measure(Gtk.Orientation.VERTICAL, width)
                total += nat_h
        return total

    def _on_web_content_height(self, content_h: int) -> None:
        self._last_content_height = max(1, content_h)
        if self._user_resized:
            return
        if self._resize_source_id == 0:
            self._apply_adaptive_height()
            self._resize_source_id = GLib.timeout_add(45, self._flush_adaptive_height)

    def _on_web_content_width(self, content_w: int) -> None:
        # Grow only: once a wider answer has appeared, keep the width so the window doesn't jump
        target = min(self.MAX_POPUP_WIDTH, max(self.DEFAULT_POPUP_WIDTH, content_w + self.CONTENT_SIDE_PADDING))
        if target > self._content_width_target:
            self._content_width_target = target
            if not self._user_resized and self._resize_source_id == 0:
                self._apply_adaptive_height()

    def _flush_adaptive_height(self) -> bool:
        self._resize_source_id = 0
        self._apply_adaptive_height()
        return False

    def _apply_adaptive_height(self) -> None:
        if self._user_resized:
            return
        cur_w, cur_h = self.get_default_size()
        target_w = max(self._content_width_target, cur_w if cur_w >= self.MIN_POPUP_WIDTH else 0)
        chrome_h = self._measure_chrome_height(target_w)
        desired_h = self._last_content_height + chrome_h
        target_h = max(self.MIN_POPUP_HEIGHT, min(self.DEFAULT_MAX_POPUP_HEIGHT, desired_h))

        if abs(target_h - cur_h) >= 2 or target_w != cur_w:
            self._last_auto_size = (target_w, target_h)
            self._applying_auto_resize = True
            try:
                self.set_default_size(target_w, target_h)
                self.queue_resize()
            finally:
                self._applying_auto_resize = False

    def _update_model_badge(self) -> None:
        pid = self._session.get("provider_id", "")
        mid = self._session.get("model_id", "")
        short_mid = mid.split("/")[-1] if "/" in mid else mid
        if len(short_mid) > 24:
            short_mid = short_mid[:22] + "…"
        self._model_lbl.set_text(f"{pid}: {short_mid} ▾")

    def _populate_model_popover(self, _popover: Gtk.Popover) -> None:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        box.set_size_request(290, 320)
        box.set_margin_top(6)
        box.set_margin_bottom(6)
        box.set_margin_start(6)
        box.set_margin_end(6)

        search = Gtk.SearchEntry()
        search.set_placeholder_text("Switch provider / model & re-run...")
        box.append(search)

        sc = Gtk.ScrolledWindow(vexpand=True)
        sc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        listbox = Gtk.ListBox()
        listbox.set_selection_mode(Gtk.SelectionMode.NONE)
        sc.set_child(listbox)
        box.append(sc)

        providers = self.engine.list_providers_fast()
        rows_data: list[tuple[Gtk.ListBoxRow, str]] = []

        for p in providers:
            if not p.get("enabled") or not p.get("available"):
                continue
            pid = p["provider_id"]
            models = self.engine.get_models(pid, force_refresh=False)
            for m in models[:40]:
                mid = m["model_id"]
                row = Gtk.ListBoxRow()
                btn = Gtk.Button()
                btn.add_css_class("flat")
                lbl_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=1, hexpand=True)
                t_lbl = Gtk.Label(label=f"{p['display_name']} — {m['display_name']}", xalign=0.0, ellipsize=3)
                s_lbl = Gtk.Label(label=mid, xalign=0.0, ellipsize=3)
                s_lbl.add_css_class("dim-label")
                lbl_box.append(t_lbl)
                lbl_box.append(s_lbl)
                btn.set_child(lbl_box)

                def _pick(_b: Gtk.Button, p_id: str = pid, m_id: str = mid) -> None:
                    self._model_popover.popdown()
                    self.engine.set_selection(p_id, m_id)
                    self._session["provider_id"] = p_id
                    self._session["model_id"] = m_id
                    self._update_model_badge()
                    self._rerun_with_current_model()

                btn.connect("clicked", _pick)
                row.set_child(btn)
                listbox.append(row)
                rows_data.append((row, f"{pid} {p['display_name']} {mid} {m['display_name']}".lower()))

        def _filter(_entry: Gtk.SearchEntry) -> None:
            q = search.get_text().strip().lower()
            for r, hay in rows_data:
                r.set_visible(not q or q in hay)

        search.connect("search-changed", _filter)
        self._model_popover.set_child(box)

    def _on_pin_toggled(self, btn: Gtk.ToggleButton) -> None:
        self._pinned = btn.get_active()
        if self._on_toggle_pin:
            self._on_toggle_pin(self.get_title() or "", self._pinned)

    def _on_copy_all(self, _btn: Gtk.Button) -> None:
        if self._last_answer_text:
            _copy_text_to_clipboard(self._last_answer_text)
            self._status_lbl.set_text("Copied to clipboard")

    def _on_open_in_browser(self, _btn: Gtk.Button) -> None:
        html_path = self._save_conversation_html()
        launcher = Gtk.UriLauncher.new(html_path.as_uri())
        launcher.launch(self, None, None, None)

    def _save_conversation_html(self) -> Path:
        out_path = get_captures_dir() / self.session_id / "conversation.html"
        return self._web_view.save_html(out_path, title=self._session.get("title") or "AIShot Output")

    def _load_existing_messages(self) -> None:
        msgs = self._session.get("messages") or []
        self._turns = [dict(m) for m in msgs]
        has_streaming = any(m.get("status") == "streaming" for m in self._turns)
        for m in reversed(self._turns):
            if m.get("role") == "assistant" and m.get("content"):
                self._last_answer_text = m["content"]
                if m.get("latency_ms"):
                    self._status_lbl.set_text(f"{m['latency_ms'] / 1000.0:.1f}s")
                break
        self._web_view.set_turns(self._turns, is_streaming=has_streaming)
        if has_streaming:
            self.set_streaming(True, "Thinking...")

    def set_owner(self, win: dict[str, Any] | None) -> None:
        """Record which app window this popup belongs to and show it as a small label."""
        self.owner = dict(win or {})
        title = (self.owner.get("title") or "").strip()
        app = (self.owner.get("wm_class") or "").strip()
        label = title or app
        if not label:
            self._owner_lbl.set_visible(False)
            return
        for suffix in (" - Google Chrome", " — Mozilla Firefox", " - Chromium", " — Papers"):
            if suffix in label:
                label = label.split(suffix)[0]
        self._owner_lbl.set_label(("↳ " + label)[:44] + ("…" if len(label) > 43 else ""))
        self._owner_lbl.set_tooltip_text(f"Assigned to: {title or app}")
        self._owner_lbl.set_visible(True)
        if self._on_owner_changed:
            self._on_owner_changed(self.get_title() or "", self.owner)

    def focus_prompt(self) -> None:
        self._prompt_entry.grab_focus()

    def set_suggestions(self, chips: list[dict[str, str]]) -> None:
        """Show personalized starter chips; they disappear once the first question is sent."""
        self._chips_box.remove_all()
        has_turns = any(t.get("role") == "user" for t in self._turns)
        for chip in chips if not has_turns else []:
            btn = Gtk.Button(label=chip["label"])
            btn.add_css_class("aishot-chip")
            btn.add_css_class("flat")
            btn.set_tooltip_text(chip["prompt"])
            btn.connect("clicked", lambda _b, p=chip["prompt"]: self._send_followup(p))
            self._chips_box.append(btn)
        self._chips_scroll.set_visible(bool(chips) and not has_turns)
        self._apply_adaptive_height()

    def set_quick_context(self, ctx: dict[str, Any]) -> None:
        """Small badge showing what AIShot knows about where you were; click it to drop the context."""
        label = _context_badge_label(ctx)
        self._ctx_badge.set_visible(bool(label))
        if not label:
            return
        self._ctx_badge.set_label(label)
        self._ctx_badge.set_tooltip_text(
            f"{ctx.get('source') or 'Context'} — click to ask without this context"
        )

    def _on_ctx_badge_clicked(self, _btn: Gtk.Button) -> None:
        self.engine.clear_quick_context(self.session_id)
        self._ctx_badge.set_visible(False)
        self._apply_adaptive_height()

    def _hide_suggestions(self) -> None:
        if self._chips_scroll.get_visible():
            self._chips_scroll.set_visible(False)
            self._apply_adaptive_height()

    def set_streaming(self, active: bool, status_text: str = "") -> None:
        self._streaming = active
        self._spinner.set_visible(active)
        if active:
            self._spinner.start()
            self._send_btn.set_icon_name("media-playback-stop-symbolic")
            self._send_btn.set_tooltip_text("Stop generation (Esc)")
            self._send_btn.remove_css_class("suggested-action")
            self._send_btn.add_css_class("destructive-action")
        else:
            self._spinner.stop()
            self._send_btn.set_icon_name("go-next-symbolic")
            self._send_btn.set_tooltip_text("Send follow-up")
            self._send_btn.remove_css_class("destructive-action")
            self._send_btn.add_css_class("suggested-action")
        self._stop_btn.set_visible(active)
        self._send_btn.set_sensitive(True)
        if status_text:
            self._status_lbl.set_text(status_text)

    def _on_send_or_stop_clicked(self, *_args: Any) -> None:
        if self._streaming:
            self.engine.cancel_session(self.session_id)
            return
        self._on_entry_activate()

    def begin_assistant_stream(self) -> None:
        if not any(t.get("status") == "streaming" for t in self._turns):
            self._turns.append({"role": "assistant", "content": "", "status": "streaming"})
        self._stream_buffer = []
        self.set_streaming(True, "Thinking...")
        self._web_view.set_turns(self._turns, streaming_text="", is_streaming=True)

    def push_delta(self, chunk: str) -> None:
        self._stream_buffer.append(chunk)
        if not self._render_scheduled:
            self._render_scheduled = True
            GLib.timeout_add(65, self._flush_render)

    def _flush_render(self) -> bool:
        self._render_scheduled = False
        if self._stream_buffer:
            txt = "".join(self._stream_buffer)
            self._last_answer_text = txt
            self._web_view.set_turns(self._turns, streaming_text=txt, is_streaming=True)
        return False

    def finish_stream(self, final_text: str, latency_ms: int) -> None:
        self._render_scheduled = False
        txt = final_text or "".join(self._stream_buffer)
        self._last_answer_text = txt
        self._stream_buffer = []

        updated = False
        for t in reversed(self._turns):
            if t.get("role") == "assistant" and t.get("status") == "streaming":
                t["content"] = txt
                t["status"] = "done"
                t["latency_ms"] = latency_ms
                updated = True
                break
        if not updated:
            self._turns.append({"role": "assistant", "content": txt, "status": "done", "latency_ms": latency_ms})

        self._web_view.set_turns(self._turns, is_streaming=False)
        self._save_conversation_html()
        self.set_streaming(False, f"{latency_ms / 1000.0:.1f}s")

    def fail_stream(self, error_text: str) -> None:
        self._render_scheduled = False
        self._stream_buffer = []
        updated = False
        for t in reversed(self._turns):
            if t.get("role") == "assistant" and t.get("status") == "streaming":
                t["status"] = "error"
                t["error_text"] = error_text
                updated = True
                break
        if not updated:
            self._turns.append({"role": "assistant", "content": "", "status": "error", "error_text": error_text})

        self._web_view.set_turns(self._turns, is_streaming=False)
        self.set_streaming(False, "Failed")

    def _on_entry_activate(self, *_args: Any) -> None:
        text = self._prompt_entry.get_text().strip()
        if not text or self._streaming:
            return
        self._prompt_entry.set_text("")
        self._send_followup(text)

    def _send_followup(self, user_prompt: str) -> None:
        if self._streaming:
            return
        self._hide_suggestions()
        self._turns.append({"role": "user", "content": user_prompt, "status": "done"})
        self._turns.append({"role": "assistant", "content": "", "status": "streaming"})
        self.begin_assistant_stream()

        pid, mid = self._session["provider_id"], self._session["model_id"]
        engine, sid = self.engine, self.session_id

        def _worker() -> None:
            # Quick-ask: a fast first question waits (<=0.45 s) for the "what was I doing" context
            engine.wait_quick_context(sid)
            try:
                msg_id, imgs, llm_prompt = engine.queue_followup(sid, user_prompt, provider_id=pid, model_id=mid)
            except Exception as exc:
                GLib.idle_add(self.fail_stream, str(exc))
                return
            engine.run_session_turn_async(
                sid,
                msg_id,
                llm_prompt,
                imgs,
                provider_id=pid,
                model_id=mid,
                on_delta=lambda c: GLib.idle_add(self.push_delta, c),
                on_status=lambda s: GLib.idle_add(self._status_lbl.set_text, s),
                on_done=lambda txt, ms: GLib.idle_add(self.finish_stream, txt, ms),
                on_error=lambda err: GLib.idle_add(self.fail_stream, err),
            )

        threading.Thread(target=_worker, daemon=True).start()

    def _rerun_with_current_model(self) -> None:
        self._send_followup("Please answer the original selected screen area using this model.")
