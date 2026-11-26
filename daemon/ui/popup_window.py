"""Draggable floating GTK4/Libadwaita AI output window backed by system WebKit 6.0 HTML view."""

from __future__ import annotations

from pathlib import Path
from typing import Any, Callable

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
gi.require_version("Gdk", "4.0")
from gi.repository import Adw, Gdk, GLib, Gtk

from db import get_captures_dir
from engine import AIShotEngine
from prompt_builder import PRESET_PROMPTS, build_followup_prompt
from .markdown_renderer import _copy_text_to_clipboard
from .theme import install_css
from .web_renderer import HtmlWebView


class FloatingPopupWindow(Adw.Window):
    """Compact, draggable near-selection AI answer window rendering HTML/SVG directly in WebKit 6.0."""

    def __init__(
        self,
        app: Adw.Application,
        engine: AIShotEngine,
        session_id: str,
        *,
        on_open_history: Callable[[], None] | None = None,
        on_open_settings: Callable[[], None] | None = None,
        on_toggle_pin: Callable[[str, bool], None] | None = None,
    ) -> None:
        super().__init__(application=app)
        install_css()

        self.engine = engine
        self.session_id = session_id
        self._on_open_history = on_open_history
        self._on_open_settings = on_open_settings
        self._on_toggle_pin = on_toggle_pin

        self._pinned = True
        self._streaming = False
        self._turns: list[dict[str, Any]] = []
        self._stream_buffer: list[str] = []
        self._render_scheduled = False
        self._last_answer_text = ""

        session = self.engine.db.get_session(session_id)
        if not session:
            raise ValueError(f"Session {session_id} not found")
        self._session = session

        self.set_title(f"AIShot — {session_id[:8]}")
        self.set_default_size(520, 480)
        self.set_size_request(380, 300)
        self.set_decorated(False)
        self.add_css_class("aishot-popup-window")

        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect("key-pressed", self._on_key_pressed)
        self.add_controller(key_ctrl)

        self._build_ui()
        self._load_existing_messages()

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

        # ---- Draggable Header Bar ----
        handle = Gtk.WindowHandle()
        header = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        header.add_css_class("aishot-popup-header")
        handle.set_child(header)
        root.append(handle)

        title_lbl = Gtk.Label(label="AIShot")
        title_lbl.add_css_class("heading")
        header.append(title_lbl)

        self._model_btn = Gtk.MenuButton()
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

        # ---- Selection Context Strip ----
        crop_path = self._session.get("annotated_image_path") or self._session.get("crop_image_path") or ""
        full_path = self._session.get("full_image_path") or ""
        if crop_path or full_path:
            strip = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
            strip.add_css_class("aishot-context-strip")
            root.append(strip)

            thumb_src = crop_path if (crop_path and Path(crop_path).exists()) else full_path
            if thumb_src and Path(thumb_src).exists():
                pic = Gtk.Picture.new_for_filename(thumb_src)
                pic.set_content_fit(Gtk.ContentFit.CONTAIN)
                pic.set_size_request(86, 42)
                frame = Gtk.Frame()
                frame.add_css_class("aishot-thumb-frame")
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
            strip.append(info_lbl)

            if full_path and Path(full_path).exists():
                full_btn = Gtk.MenuButton(label="Full Screen")
                full_btn.add_css_class("flat")
                full_btn.add_css_class("aishot-chip")
                pop = Gtk.Popover()
                full_pic = Gtk.Picture.new_for_filename(full_path)
                full_pic.set_content_fit(Gtk.ContentFit.CONTAIN)
                full_pic.set_size_request(480, 270)
                pop.set_child(full_pic)
                full_btn.set_popover(pop)
                strip.append(full_btn)

        # ---- Unified System WebView Conversation Canvas ----
        self._web_view = HtmlWebView()
        root.append(self._web_view)

        # ---- Quick Chips + Follow-up Bar ----
        footer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        footer.add_css_class("aishot-footer")
        root.append(footer)

        chips_scroll = Gtk.ScrolledWindow()
        chips_scroll.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
        chips_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        chips_scroll.set_child(chips_box)
        footer.append(chips_scroll)

        for key, label in (
            ("explain", "Explain"),
            ("solve", "Solve"),
            ("define", "Define"),
            ("translate", "Translate"),
            ("fix_code", "Fix Code"),
            ("summarize", "Summarize"),
            ("visualize", "Visualize"),
        ):
            chip = Gtk.Button(label=label)
            chip.add_css_class("aishot-chip")
            chip.add_css_class("flat")
            if key == "visualize":
                chip.connect(
                    "clicked",
                    lambda _b: self._send_followup(
                        "Create a clear, labeled visual SVG diagram explaining this concept in context."
                    ),
                )
            else:
                chip.connect("clicked", lambda _b, k=key: self._send_followup(PRESET_PROMPTS[k]))
            chips_box.append(chip)

        input_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        footer.append(input_row)

        self._prompt_entry = Gtk.Entry()
        self._prompt_entry.set_hexpand(True)
        self._prompt_entry.set_placeholder_text("Ask follow-up or tell AI what to visualize...")
        self._prompt_entry.connect("activate", self._on_entry_activate)
        input_row.append(self._prompt_entry)

        self._send_btn = Gtk.Button.new_from_icon_name("go-next-symbolic")
        self._send_btn.add_css_class("suggested-action")
        self._send_btn.set_tooltip_text("Send follow-up")
        self._send_btn.connect("clicked", self._on_entry_activate)
        input_row.append(self._send_btn)

    def _update_model_badge(self) -> None:
        pid = self._session.get("provider_id", "")
        mid = self._session.get("model_id", "")
        short_mid = mid.split("/")[-1] if "/" in mid else mid
        if len(short_mid) > 24:
            short_mid = short_mid[:22] + "…"
        self._model_btn.set_label(f"{pid}: {short_mid} ▾")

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

    def set_streaming(self, active: bool, status_text: str = "") -> None:
        self._streaming = active
        self._spinner.set_visible(active)
        if active:
            self._spinner.start()
        else:
            self._spinner.stop()
        self._stop_btn.set_visible(active)
        self._send_btn.set_sensitive(not active)
        if status_text:
            self._status_lbl.set_text(status_text)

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
        self._turns.append({"role": "user", "content": user_prompt, "status": "done"})
        self._turns.append({"role": "assistant", "content": "", "status": "streaming"})
        self.begin_assistant_stream()

        msg_id, imgs = self.engine.queue_followup(
            self.session_id,
            user_prompt,
            provider_id=self._session["provider_id"],
            model_id=self._session["model_id"],
        )
        llm_prompt = build_followup_prompt(user_prompt)
        self.engine.run_session_turn_async(
            self.session_id,
            msg_id,
            llm_prompt,
            imgs,
            provider_id=self._session["provider_id"],
            model_id=self._session["model_id"],
            on_delta=lambda c: GLib.idle_add(self.push_delta, c),
            on_status=lambda s: GLib.idle_add(self._status_lbl.set_text, s),
            on_done=lambda txt, ms: GLib.idle_add(self.finish_stream, txt, ms),
            on_error=lambda err: GLib.idle_add(self.fail_stream, err),
        )

    def _rerun_with_current_model(self) -> None:
        self._send_followup("Please answer the original selected screen area using this model.")
