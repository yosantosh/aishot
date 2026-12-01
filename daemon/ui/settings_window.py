"""Libadwaita PreferencesWindow for 1-click provider auto-detection, OpenAI-compatible APIs, and shortcuts."""

from __future__ import annotations

import threading
import time
from typing import Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, Gtk

from engine import AIShotEngine
from providers.openai_compat_provider import OPENAI_PRESETS
from secrets import get_api_key, store_api_key
from .theme import install_css


class SettingsWindow(Adw.PreferencesWindow):
    """AIShot configuration UI with 1-click provider auto-detection and Keyring API key storage."""

    def __init__(self, app: Adw.Application, engine: AIShotEngine) -> None:
        super().__init__(application=app, title="AIShot Settings")
        install_css()
        self.engine = engine
        self.set_default_size(680, 580)

        self._gsettings = self._load_gsettings()

        self._build_providers_page()
        self._build_behavior_page()
        self._build_memory_page()

        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect(
            "key-pressed",
            lambda _c, kv, _kc, _st: (self.close(), True)[1] if kv == Gdk.KEY_Escape else False,
        )
        self.add_controller(key_ctrl)

    @staticmethod
    def _load_gsettings() -> Gio.Settings | None:
        from pathlib import Path

        schema_id = "org.gnome.shell.extensions.aishot"
        # Try local extension schemas dir first, then default schema source
        candidates = [
            Path(__file__).resolve().parents[2] / "extension" / "schemas",
            Path.home() / ".local" / "share" / "gnome-shell" / "extensions" / "aishot@local" / "schemas",
        ]
        for sdir in candidates:
            if (sdir / "gschemas.compiled").exists():
                try:
                    src = Gio.SettingsSchemaSource.new_from_directory(
                        str(sdir), Gio.SettingsSchemaSource.get_default(), False
                    )
                    schema = src.lookup(schema_id, True)
                    if schema is not None:
                        return Gio.Settings.new_full(schema, None, None)
                except Exception:
                    pass
        try:
            default_src = Gio.SettingsSchemaSource.get_default()
            if default_src and default_src.lookup(schema_id, True):
                return Gio.Settings.new(schema_id)
        except Exception:
            pass
        return None

    # ------------------------------------------------------------------
    # Page 1: Providers & 1-Click Auto-Detect
    # ------------------------------------------------------------------

    def _build_providers_page(self) -> None:
        self._prov_page = Adw.PreferencesPage(
            title="Providers & Models",
            icon_name="network-server-symbolic",
        )
        self.add(self._prov_page)

        sync_group = Adw.PreferencesGroup(
            title="One-Click Provider Engine",
            description="Auto-detect installed CLIs (OpenCode, Antigravity, Claude, Codex) and local servers (Ollama, LM Studio).",
        )
        self._prov_page.add(sync_group)

        sync_row = Adw.ActionRow(
            title="Auto-Detect &amp; Sync All Providers",
            subtitle="Discovers binaries, active services, and caches all available models",
        )
        self._sync_spinner = Gtk.Spinner()
        self._sync_spinner.set_visible(False)
        sync_row.add_suffix(self._sync_spinner)

        self._sync_btn = Gtk.Button(label="Detect & Sync Now")
        self._sync_btn.add_css_class("suggested-action")
        self._sync_btn.set_valign(Gtk.Align.CENTER)
        self._sync_btn.connect("clicked", self._on_sync_all_clicked)
        sync_row.add_suffix(self._sync_btn)
        sync_group.add(sync_row)

        self._build_suggestion_provider_group()

        self._providers_group = Adw.PreferencesGroup(
            title="Configured Providers",
            description="Tap any provider to inspect status, pick its default model, or configure API credentials.",
        )
        self._prov_page.add(self._providers_group)
        self._provider_rows: list[Gtk.Widget] = []
        self._rebuild_provider_rows()

        # Quick 1-click preset integration group
        presets_group = Adw.PreferencesGroup(
            title="One-Click Add OpenAI-Compatible Provider",
            description="Connect OpenAI, OpenRouter, Groq, Gemini API, Ollama, LM Studio, or any custom endpoint.",
        )
        self._prov_page.add(presets_group)

        for key, preset in OPENAI_PRESETS.items():
            row = Adw.ActionRow(
                title=preset["display_name"],
                subtitle=preset["base_url"],
            )
            add_btn = Gtk.Button(label="Connect")
            add_btn.set_valign(Gtk.Align.CENTER)
            add_btn.connect("clicked", lambda _b, k=key: self._open_add_api_dialog(k))
            row.add_suffix(add_btn)
            presets_group.add(row)

        custom_row = Adw.ActionRow(
            title="Custom OpenAI-Compatible Endpoint",
            subtitle="Any base URL supporting /v1/chat/completions &amp; /v1/models",
        )
        custom_btn = Gtk.Button(label="Add Custom...")
        custom_btn.set_valign(Gtk.Align.CENTER)
        custom_btn.connect("clicked", lambda *_: self._open_add_api_dialog("custom"))
        custom_row.add_suffix(custom_btn)
        presets_group.add(custom_row)

    def _build_suggestion_provider_group(self) -> None:
        """Default provider + model that writes the quick-ask (Ctrl+Alt+I) starter suggestions."""
        group = Adw.PreferencesGroup(
            title="Suggestion Provider",
            description="Used to write the personalized starter suggestions in the Ctrl+Alt+I popup. Instant "
            "suggestions appear first; the AI-written ones replace them when they arrive. Pick a fast model.",
        )
        self._prov_page.add(group)

        providers = [p for p in self.engine.list_providers_fast() if p.get("enabled")]
        self._sugg_pids = ["off"] + [p["provider_id"] for p in providers]
        labels = ["Off (instant suggestions only)"] + [
            f"{p['display_name']}" + ("" if p.get("connected") else " (not connected)") for p in providers
        ]
        self._sugg_provider_row = Adw.ComboRow(title="Default Provider", model=Gtk.StringList.new(labels))
        self._sugg_model_row = Adw.ComboRow(title="Default Model")
        self._sugg_model_row.set_enable_search(True)
        self._sugg_model_ids: list[str] = []

        cur = self.engine.get_suggestion_provider()
        cur_pid, cur_mid = cur if cur else ("off", "")
        self._sugg_provider_row.set_selected(self._sugg_pids.index(cur_pid) if cur_pid in self._sugg_pids else 0)
        self._fill_suggestion_models(cur_pid, cur_mid)

        self._sugg_provider_row.connect("notify::selected", self._on_sugg_provider_changed)
        self._sugg_model_row.connect("notify::selected", self._on_sugg_model_changed)
        group.add(self._sugg_provider_row)
        group.add(self._sugg_model_row)

        test_row = Adw.ActionRow(title="Test Suggestion Speed")
        self._sugg_test_row = test_row
        test_btn = Gtk.Button(label="Test")
        test_btn.set_valign(Gtk.Align.CENTER)

        def _run_test(_b: Gtk.Button) -> None:
            test_btn.set_sensitive(False)
            test_row.set_subtitle("Testing…")

            def _worker() -> None:
                t0 = time.monotonic()
                chips = self.engine.llm_quick_suggestions(
                    {"app": "papers", "file_name": "biology.pdf", "location": "page 12",
                     "text": "Osmosis is the diffusion of water across a semipermeable membrane from low to high solute concentration."},
                    [],
                    timeout_s=20.0,
                )
                ms = int((time.monotonic() - t0) * 1000)
                msg = (f"{ms} ms: " + " · ".join(c["label"] for c in chips)) if chips else f"No suggestions after {ms} ms"
                GLib.idle_add(lambda: (test_row.set_subtitle(msg), test_btn.set_sensitive(True), False)[2])

            threading.Thread(target=_worker, daemon=True).start()

        test_btn.connect("clicked", _run_test)
        test_row.add_suffix(test_btn)
        group.add(test_row)

    def _fill_suggestion_models(self, pid: str, selected_mid: str = "") -> None:
        if pid == "off":
            self._sugg_model_ids = []
            self._sugg_model_row.set_model(Gtk.StringList.new(["—"]))
            self._sugg_model_row.set_sensitive(False)
            return
        models = self.engine.get_models(pid, force_refresh=False)
        cfg = self.engine.db.get_provider_config(pid) or {}
        self._sugg_model_ids = [m["model_id"] for m in models]
        if not self._sugg_model_ids and cfg.get("default_model"):
            self._sugg_model_ids = [cfg["default_model"]]
        names = [next((m["display_name"] for m in models if m["model_id"] == mid), mid) for mid in self._sugg_model_ids]
        self._sugg_model_row.set_model(Gtk.StringList.new(names or ["No models found"]))
        self._sugg_model_row.set_sensitive(bool(self._sugg_model_ids))
        want = selected_mid or cfg.get("default_model") or ""
        if want in self._sugg_model_ids:
            self._sugg_model_row.set_selected(self._sugg_model_ids.index(want))
        elif self._sugg_model_ids:
            self._sugg_model_row.set_selected(0)

    def _on_sugg_provider_changed(self, row: Adw.ComboRow, _ps: Any) -> None:
        idx = row.get_selected()
        if not 0 <= idx < len(self._sugg_pids):
            return
        pid = self._sugg_pids[idx]
        self._fill_suggestion_models(pid)
        mid = self._sugg_model_ids[self._sugg_model_row.get_selected()] if self._sugg_model_ids else ""
        self.engine.set_suggestion_provider(pid, mid)

    def _on_sugg_model_changed(self, row: Adw.ComboRow, _ps: Any) -> None:
        pidx = self._sugg_provider_row.get_selected()
        midx = row.get_selected()
        if not 0 <= pidx < len(self._sugg_pids) or not 0 <= midx < len(self._sugg_model_ids):
            return
        self.engine.set_suggestion_provider(self._sugg_pids[pidx], self._sugg_model_ids[midx])

    def _rebuild_provider_rows(self) -> None:
        for w in self._provider_rows:
            self._providers_group.remove(w)
        self._provider_rows.clear()

        providers = self.engine.list_providers_fast()
        for p in providers:
            pid = p["provider_id"]
            kind = p["kind"]
            status_text = (
                f"Connected • {p['model_count']} models • {p['reason']}"
                if p["connected"]
                else f"Not connected • {p['reason']}"
            )
            exp = Adw.ExpanderRow(title=p["display_name"], subtitle=status_text)

            badge = Gtk.Label(label="Ready" if p["connected"] else "Setup")
            badge.add_css_class("aishot-status-ok" if p["connected"] else "aishot-status-warn")
            badge.set_valign(Gtk.Align.CENTER)
            exp.add_suffix(badge)

            # Active toggle
            enable_row = Adw.SwitchRow(title="Enabled in PrtScr Bar")
            enable_row.set_active(bool(p.get("enabled", True)))
            enable_row.connect(
                "notify::active",
                lambda sw, _ps, p_id=pid: self.engine.db.set_provider_enabled(p_id, sw.get_active()),
            )
            exp.add_row(enable_row)

            # Default model chooser
            models = self.engine.get_models(pid, force_refresh=False)
            model_ids = [m["model_id"] for m in models]
            if model_ids:
                model_labels = Gtk.StringList.new([m["display_name"] for m in models])
                combo = Adw.ComboRow(title="Default Model", model=model_labels)
                cur_def = p.get("default_model") or ""
                if cur_def in model_ids:
                    combo.set_selected(model_ids.index(cur_def))

                def _on_model_sel(cr: Adw.ComboRow, _ps: Any, p_id: str = pid, mids: list[str] = model_ids) -> None:
                    idx = cr.get_selected()
                    if 0 <= idx < len(mids):
                        self.engine.set_selection(p_id, mids[idx])

                combo.connect("notify::selected", _on_model_sel)
                exp.add_row(combo)

            # OpenAI-compatible API key & Base URL editor
            if kind == "openai_compat":
                url_row = Adw.EntryRow(title="Base URL")
                url_row.set_text(p.get("base_url") or "")
                exp.add_row(url_row)

                key_row = Adw.PasswordEntryRow(title="API Key (stored in GNOME Keyring)")
                key_row.set_text(get_api_key(pid))
                exp.add_row(key_row)

                save_row = Adw.ActionRow(title="Save &amp; Test Connection")
                save_btn = Gtk.Button(label="Save & Sync")
                save_btn.add_css_class("suggested-action")
                save_btn.set_valign(Gtk.Align.CENTER)

                def _save_api(_b: Gtk.Button, p_id: str = pid, ur: Adw.EntryRow = url_row, kr: Adw.PasswordEntryRow = key_row) -> None:
                    cfg = self.engine.db.get_provider_config(p_id) or {}
                    self.engine.db.upsert_provider_config(
                        provider_id=p_id,
                        kind="openai_compat",
                        display_name=cfg.get("display_name", p_id),
                        base_url=ur.get_text().strip().rstrip("/"),
                        default_model=cfg.get("default_model", ""),
                        extra=cfg.get("extra", {}),
                        enabled=True,
                        sort_order=cfg.get("sort_order", 70),
                    )
                    store_api_key(p_id, kr.get_text().strip())
                    self._run_connect_one(p_id)

                save_btn.connect("clicked", _save_api)
                save_row.add_suffix(save_btn)

                if pid != "openai-default":
                    del_btn = Gtk.Button(label="Remove")
                    del_btn.add_css_class("destructive-action")
                    del_btn.set_valign(Gtk.Align.CENTER)
                    del_btn.connect(
                        "clicked",
                        lambda _b, p_id=pid: (self.engine.remove_provider(p_id), self._rebuild_provider_rows()),
                    )
                    save_row.add_suffix(del_btn)
                exp.add_row(save_row)
            else:
                conn_row = Adw.ActionRow(
                    title="One-Click Connect &amp; Refresh Models",
                    subtitle=p.get("binary_path") or p.get("base_url") or "",
                )
                conn_btn = Gtk.Button(label="Connect / Refresh")
                conn_btn.set_valign(Gtk.Align.CENTER)
                conn_btn.connect("clicked", lambda _b, p_id=pid: self._run_connect_one(p_id))
                conn_row.add_suffix(conn_btn)
                exp.add_row(conn_row)

            self._providers_group.add(exp)
            self._provider_rows.append(exp)

    def _on_sync_all_clicked(self, _btn: Gtk.Button) -> None:
        self._sync_btn.set_sensitive(False)
        self._sync_spinner.set_visible(True)
        self._sync_spinner.start()

        def _worker() -> None:
            self.engine.auto_detect_all(refresh_models=True)
            GLib.idle_add(self._on_sync_all_done)

        threading.Thread(target=_worker, daemon=True).start()

    def _on_sync_all_done(self) -> bool:
        self._sync_spinner.stop()
        self._sync_spinner.set_visible(False)
        self._sync_btn.set_sensitive(True)
        self._rebuild_provider_rows()
        self.add_toast(Adw.Toast.new("Providers synced and models cached"))
        return False

    def _run_connect_one(self, provider_id: str) -> None:
        def _worker() -> None:
            ok, msg, _ = self.engine.one_click_connect(provider_id)
            GLib.idle_add(self._on_connect_one_done, ok, msg)

        threading.Thread(target=_worker, daemon=True).start()

    def _on_connect_one_done(self, ok: bool, msg: str) -> bool:
        self._rebuild_provider_rows()
        self.add_toast(Adw.Toast.new(msg))
        return False

    def _open_add_api_dialog(self, preset_key: str) -> None:
        preset = OPENAI_PRESETS.get(preset_key, {})
        dlg = Adw.MessageDialog(
            transient_for=self,
            heading=f"Connect {preset.get('display_name', 'Custom OpenAI API')}",
            body="Enter endpoint details. API keys are encrypted in GNOME Keyring.",
        )
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        name_e = Gtk.Entry(placeholder_text="Display Name", text=preset.get("display_name", "Custom API"))
        url_e = Gtk.Entry(placeholder_text="Base URL (https://.../v1)", text=preset.get("base_url", ""))
        key_e = Gtk.PasswordEntry(placeholder_text="API Key (leave blank for local servers)")
        key_e.set_show_peek_icon(True)
        model_e = Gtk.Entry(placeholder_text="Default Model (optional)", text=preset.get("default_model", ""))
        for w in (name_e, url_e, key_e, model_e):
            box.append(w)
        dlg.set_extra_child(box)
        dlg.add_response("cancel", "Cancel")
        dlg.add_response("connect", "One-Click Connect")
        dlg.set_response_appearance("connect", Adw.ResponseAppearance.SUGGESTED)

        def _on_resp(_d: Adw.MessageDialog, resp: str) -> None:
            if resp != "connect":
                return
            name = name_e.get_text().strip()
            url = url_e.get_text().strip()
            key = key_e.get_text().strip()
            d_model = model_e.get_text().strip()
            req_key = bool(preset.get("requires_api_key", bool(key)))

            def _worker() -> None:
                res = self.engine.add_openai_profile(
                    display_name=name,
                    base_url=url,
                    api_key=key,
                    default_model=d_model,
                    preset=preset_key,
                    requires_api_key=req_key,
                )
                GLib.idle_add(self._on_connect_one_done, res["connected"], res["message"])

            threading.Thread(target=_worker, daemon=True).start()

        dlg.connect("response", _on_resp)
        dlg.present()

    # ------------------------------------------------------------------
    # Page 2: Behavior, Shortcuts & Prompts
    # ------------------------------------------------------------------

    def _build_behavior_page(self) -> None:
        page = Adw.PreferencesPage(
            title="Speed & Shortcuts",
            icon_name="preferences-desktop-keyboard-shortcuts-symbolic",
        )
        self.add(page)

        speed_group = Adw.PreferencesGroup(title="Quick Capture Flow")
        page.add(speed_group)

        auto_row = Adw.SwitchRow(
            title="Instant Auto-Send on Click / Drag Release",
            subtitle="Immediately query AI as soon as you release the mouse/touchpad (hold Shift to adjust handles manually)",
        )
        auto_val = self._gsettings.get_boolean("auto-send-on-release") if self._gsettings else True
        auto_row.set_active(auto_val)
        if self._gsettings:
            self._gsettings.bind("auto-send-on-release", auto_row, "active", Gio.SettingsBindFlags.DEFAULT)
        speed_group.add(auto_row)

        dbl_row = Adw.SpinRow.new_with_range(200, 1000, 50)
        dbl_row.set_title("Double-PrtScr Window (ms)")
        dbl_row.set_subtitle("Press PrtScr twice within this window to switch straight into AI Shot mode")
        dbl_row.set_value(self._gsettings.get_int("double-press-ms") if self._gsettings else 500)
        if self._gsettings:
            dbl_row.connect(
                "notify::value",
                lambda r, _ps: self._gsettings.set_int("double-press-ms", int(r.get_value())),
            )
        speed_group.add(dbl_row)

        pin_row = Adw.SwitchRow(
            title="Keep Floating AI Window on Top",
            subtitle="Floats the answer popup above other windows beside your selection",
        )
        pin_row.set_active(self._gsettings.get_boolean("pin-output-window") if self._gsettings else True)
        if self._gsettings:
            self._gsettings.bind("pin-output-window", pin_row, "active", Gio.SettingsBindFlags.DEFAULT)
        speed_group.add(pin_row)

        sc_group = Adw.PreferencesGroup(
            title="Keyboard Shortcuts",
            description="Single PrtScr opens normal Screenshot/Cast UI; double-press PrtScr opens AI Shot mode directly.",
        )
        page.add(sc_group)

        ai_sc_row = Adw.EntryRow(title="Direct AI Shot Shortcut")
        ai_sc_row.set_text((self._gsettings.get_strv("direct-ai-shortcut") or ["<Super><Shift>a"])[0] if self._gsettings else "<Super><Shift>a")
        ai_sc_row.set_show_apply_button(True)
        if self._gsettings:
            ai_sc_row.connect(
                "apply",
                lambda r: self._gsettings.set_strv("direct-ai-shortcut", [r.get_text().strip()]),
            )
        sc_group.add(ai_sc_row)

        hist_sc_row = Adw.EntryRow(title="Quick History Shortcut")
        hist_sc_row.set_text((self._gsettings.get_strv("history-shortcut") or ["<Super><Shift>h"])[0] if self._gsettings else "<Super><Shift>h")
        hist_sc_row.set_show_apply_button(True)
        if self._gsettings:
            hist_sc_row.connect(
                "apply",
                lambda r: self._gsettings.set_strv("history-shortcut", [r.get_text().strip()]),
            )
        sc_group.add(hist_sc_row)

        quick_sc_row = Adw.EntryRow(title="Quick Ask Popup Shortcut")
        quick_sc_row.set_text(
            (self._gsettings.get_strv("quick-ask-shortcut") or ["<Control><Alt>i"])[0]
            if self._gsettings
            else "<Control><Alt>i"
        )
        quick_sc_row.set_show_apply_button(True)
        if self._gsettings:
            quick_sc_row.connect(
                "apply",
                lambda r: self._gsettings.set_strv("quick-ask-shortcut", [r.get_text().strip()]),
            )
        sc_group.add(quick_sc_row)

        panel_row = Adw.SwitchRow(
            title="Show AIShot Icon in Top Bar",
            subtitle="Click it to open the quick-ask popup; right-click for screenshot, history, and settings",
        )
        panel_row.set_active(self._gsettings.get_boolean("show-panel-icon") if self._gsettings else True)
        if self._gsettings:
            self._gsettings.bind("show-panel-icon", panel_row, "active", Gio.SettingsBindFlags.DEFAULT)
        sc_group.add(panel_row)

        sel_group = Adw.PreferencesGroup(
            title="Ask AI on Selected Text",
            description="Highlight a word, line, or paragraph in a PDF, document, spreadsheet, editor, or web page. "
            "The surrounding page/paragraph/rows of the open file are added as context automatically.",
        )
        page.add(sel_group)

        sel_row = Adw.SwitchRow(
            title="Show “Ask AI” Chip After Selecting Text",
            subtitle="A small chip appears next to the pointer for 4 s; click it to ask. Terminals and password managers are ignored.",
        )
        sel_row.set_active(self._gsettings.get_boolean("selection-ai-enabled") if self._gsettings else False)
        if self._gsettings:
            self._gsettings.bind("selection-ai-enabled", sel_row, "active", Gio.SettingsBindFlags.DEFAULT)
        sel_group.add(sel_row)

        sel_sc_row = Adw.EntryRow(title="Ask AI About Selection Shortcut (works even with the chip off)")
        sel_sc_row.set_text((self._gsettings.get_strv("selection-ai-shortcut") or ["<Super>e"])[0] if self._gsettings else "<Super>e")
        sel_sc_row.set_show_apply_button(True)
        if self._gsettings:
            sel_sc_row.connect(
                "apply",
                lambda r: self._gsettings.set_strv("selection-ai-shortcut", [r.get_text().strip()]),
            )
        sel_group.add(sel_sc_row)

        mail_row = Adw.SwitchRow(
            title="Use Local Email Storage for Context",
            subtitle="Read your mail app's local messages (Mailspring, Thunderbird, Evolution, Geary; read-only, "
            "never copied) so a selection in an email gets the whole message. When off, a snapshot of the "
            "mail window is sent instead.",
        )
        mail_row.set_active(self.engine.is_email_storage_allowed())

        def _on_mail_toggle(sw: Adw.SwitchRow, _ps: Any) -> None:
            on = sw.get_active()
            self.engine.db.set_kv("allow_email_storage", "1" if on else "0")
            if self._gsettings:
                self._gsettings.set_boolean("allow-email-storage", on)

        mail_row.connect("notify::active", _on_mail_toggle)
        sel_group.add(mail_row)

        a11y_row = Adw.SwitchRow(
            title="Read Surrounding Text from Other Apps",
            subtitle="Uses the desktop accessibility API to read the paragraph/message around a selection in apps "
            "without a readable file (notes, chat, editors). Limited to 0.25 s so answers stay fast.",
        )
        a11y_row.set_active(self.engine.is_a11y_context_enabled())
        a11y_row.connect(
            "notify::active",
            lambda sw, _ps: self.engine.db.set_kv("a11y_context_enabled", "1" if sw.get_active() else "0"),
        )
        sel_group.add(a11y_row)

        self._build_fast_lane_group(page)

        prompt_group = Adw.PreferencesGroup(
            title="Custom Default Prompt Override (Optional)",
            description="Leave blank for automatic context-aware intent guessing.",
        )
        page.add(prompt_group)

        prompt_row = Adw.EntryRow(title="Custom Prompt Instruction")
        prompt_row.set_text(self.engine.db.get_kv("custom_system_prompt", ""))
        prompt_row.set_show_apply_button(True)
        prompt_row.connect(
            "apply",
            lambda r: self.engine.db.set_kv("custom_system_prompt", r.get_text().strip()),
        )
        prompt_group.add(prompt_row)

    def _build_fast_lane_group(self, page: Adw.PreferencesPage) -> None:
        group = Adw.PreferencesGroup(
            title="Fast Lane (≈1–2 s answers)",
            description="Direct streaming API used for text selections and screenshots. Coding-agent CLIs "
            "(OpenCode, Codex, Claude, Antigravity) carry 2–10 s of startup and system-prompt overhead, so they "
            "are only used when no fast provider is ready. Add a Groq, Gemini, or OpenRouter key on the "
            "Providers page, or run Ollama locally.",
        )
        page.add(group)

        candidates = [
            c for c in self.engine.db.list_provider_configs()
            if c["kind"] == "openai_compat" and c.get("enabled")
        ]
        ids = ["auto", "off"] + [c["id"] for c in candidates]
        labels = ["Automatic (Groq → Gemini → OpenRouter → Ollama)", "Off (always use selected provider)"] + [
            c["display_name"] for c in candidates
        ]
        combo = Adw.ComboRow(title="Fast Lane Provider", model=Gtk.StringList.new(labels))
        cur = self.engine.db.get_kv("fast_lane_provider", "auto")
        combo.set_selected(ids.index(cur) if cur in ids else 0)

        status_row = Adw.ActionRow(title="Currently Used")
        self._fast_status_row = status_row

        def _refresh_status() -> None:
            fast = self.engine.get_fast_lane()
            status_row.set_subtitle(
                f"{fast[0]} • {fast[1]}" if fast else "No fast provider ready, using your selected provider"
            )

        def _on_sel(cr: Adw.ComboRow, _ps: Any) -> None:
            idx = cr.get_selected()
            if 0 <= idx < len(ids):
                self.engine.set_fast_lane(ids[idx])
                _refresh_status()

        combo.connect("notify::selected", _on_sel)
        group.add(combo)

        shots_row = Adw.SwitchRow(
            title="Use Fast Lane for Screenshots Too",
            subtitle="Requires a vision-capable model; turn off to send screenshots to the provider chosen in the PrtScr bar",
        )
        shots_row.set_active(self.engine.db.get_kv("fast_lane_for_screenshots", "1") == "1")
        shots_row.connect(
            "notify::active",
            lambda sw, _ps: self.engine.db.set_kv("fast_lane_for_screenshots", "1" if sw.get_active() else "0"),
        )
        group.add(shots_row)

        style_row = Adw.SwitchRow(
            title="Short Answers (Recommended)",
            subtitle="Answer-first, capped length. Turn off for longer, more detailed explanations (slower).",
        )
        style_row.set_active(self.engine.answer_style() == "fast")
        style_row.connect(
            "notify::active",
            lambda sw, _ps: self.engine.db.set_kv("answer_style", "fast" if sw.get_active() else "rich"),
        )
        group.add(style_row)

        fmt_ids = ["auto", "html", "markdown"]
        fmt_row = Adw.ComboRow(
            title="Answer Rendering",
            subtitle="Automatic: the AI picks Markdown for plain answers and HTML (cards, tables, SVG diagrams) when "
            "visuals help. HTML only: every answer, including follow-ups, is forced to HTML (slightly slower).",
            model=Gtk.StringList.new(["Automatic (AI decides)", "HTML only", "Markdown only (fastest)"]),
        )
        cur_fmt = self.engine.render_format()
        fmt_row.set_selected(fmt_ids.index(cur_fmt))
        fmt_row.connect(
            "notify::selected",
            lambda cr, _ps: self.engine.db.set_kv("render_format", fmt_ids[cr.get_selected()])
            if 0 <= cr.get_selected() < len(fmt_ids)
            else None,
        )
        group.add(fmt_row)

        test_btn = Gtk.Button(label="Test Latency")
        test_btn.set_valign(Gtk.Align.CENTER)

        def _run_test(_b: Gtk.Button) -> None:
            test_btn.set_sensitive(False)
            status_row.set_subtitle("Testing…")

            def _worker() -> None:
                msg = self.engine.measure_fast_lane_latency()
                GLib.idle_add(lambda: (status_row.set_subtitle(msg), test_btn.set_sensitive(True), False)[2])

            threading.Thread(target=_worker, daemon=True).start()

        test_btn.connect("clicked", _run_test)
        status_row.add_suffix(test_btn)
        group.add(status_row)
        _refresh_status()

    # ------------------------------------------------------------------
    # Page 3: Document Context & Two-Tier Memory
    # ------------------------------------------------------------------

    def _build_memory_page(self) -> None:
        page = Adw.PreferencesPage(
            title="Memory & Docs",
            icon_name="document-open-recent-symbolic",
        )
        self.add(page)

        ctx_group = Adw.PreferencesGroup(
            title="Live Desktop &amp; Document Awareness",
            description="Reads open window titles/tabs and nearby pages from local PDF, Excel, Word, Markdown, and code files.",
        )
        page.add(ctx_group)

        doc_sw = Adw.SwitchRow(
            title="Enable Open Document &amp; Window Context",
            subtitle="Pre-warms surrounding pages at PrtScr and indexes full docs in background for deep follow-ups",
        )
        doc_sw.set_active(self.engine.is_doc_context_enabled())
        doc_sw.connect(
            "notify::active",
            lambda sw, _ps: self.engine.db.set_kv("doc_context_enabled", "1" if sw.get_active() else "0"),
        )
        ctx_group.add(doc_sw)

        mem_cfg_group = Adw.PreferencesGroup(
            title="Two-Tier Hybrid Memory",
            description="Short-term TTL memory tracks recent tasks; Long-term FTS5 memory persists personalized facts across all providers.",
        )
        page.add(mem_cfg_group)

        mem_sw = Adw.SwitchRow(
            title="Enable Personalized Memory",
            subtitle="Injects active Short-Term context and relevant Long-Term memories in &lt;2ms",
        )
        mem_sw.set_active(self.engine.memory.is_enabled())
        mem_sw.connect(
            "notify::active",
            lambda sw, _ps: self.engine.db.set_kv("memory_enabled", "1" if sw.get_active() else "0"),
        )
        mem_cfg_group.add(mem_sw)

        distill_sw = Adw.SwitchRow(
            title="Background LLM Memory Distillation",
            subtitle="Periodically consolidates recent captures into Long-Term memories asynchronously (0 capture delay)",
        )
        distill_sw.set_active(self.engine.memory.is_llm_distill_enabled())
        distill_sw.connect(
            "notify::active",
            lambda sw, _ps: self.engine.db.set_kv("memory_llm_distill", "1" if sw.get_active() else "0"),
        )
        mem_cfg_group.add(distill_sw)

        ttl_options = ["1 hour", "4 hours", "24 hours"]
        ttl_values = [1, 4, 24]
        ttl_row = Adw.ComboRow(title="Short-Term Memory Expiry (TTL)", model=Gtk.StringList.new(ttl_options))
        cur_ttl = self.engine.memory.get_short_ttl_hours()
        if cur_ttl in ttl_values:
            ttl_row.set_selected(ttl_values.index(cur_ttl))
        else:
            ttl_row.set_selected(1)
        ttl_row.connect(
            "notify::selected",
            lambda cr, _ps: self.engine.db.set_kv(
                "short_memory_ttl_hours", str(ttl_values[cr.get_selected()] if cr.get_selected() < len(ttl_values) else 4)
            ),
        )
        mem_cfg_group.add(ttl_row)

        actions_row = Adw.ActionRow(
            title="Manage Memory Store",
            subtitle="Consolidate recent episodes into Long-Term memory or clear Short-Term buffer",
        )
        consolidate_btn = Gtk.Button(label="Consolidate Now", valign=Gtk.Align.CENTER)
        consolidate_btn.add_css_class("suggested-action")

        def _on_consolidate(_b: Gtk.Button) -> None:
            consolidate_btn.set_sensitive(False)
            self.engine.consolidate_memories_async(
                on_done=lambda cnt: GLib.idle_add(
                    lambda: (
                        consolidate_btn.set_sensitive(True),
                        self._rebuild_memory_lists(),
                        self.add_toast(Adw.Toast.new(f"Consolidated {cnt} memory update(s)")),
                        False,
                    )[-1]
                )
            )

        consolidate_btn.connect("clicked", _on_consolidate)
        actions_row.add_suffix(consolidate_btn)

        clear_short_btn = Gtk.Button(label="Clear Short-Term", valign=Gtk.Align.CENTER)
        clear_short_btn.connect(
            "clicked",
            lambda *_: (
                self.engine.db.clear_short_memories(),
                self._rebuild_memory_lists(),
                self.add_toast(Adw.Toast.new("Short-Term memory cleared")),
            ),
        )
        actions_row.add_suffix(clear_short_btn)
        mem_cfg_group.add(actions_row)

        self._long_mem_group = Adw.PreferencesGroup(title="Long-Term Memories")
        page.add(self._long_mem_group)
        self._short_mem_group = Adw.PreferencesGroup(title="Active Short-Term Episodes")
        page.add(self._short_mem_group)
        self._mem_rows: list[tuple[Adw.PreferencesGroup, Gtk.Widget]] = []
        self._rebuild_memory_lists()

    def _rebuild_memory_lists(self) -> None:
        for grp, w in self._mem_rows:
            grp.remove(w)
        self._mem_rows.clear()

        long_rows = self.engine.db.list_long_memories(limit=30)
        if not long_rows:
            empty = Adw.ActionRow(title="No long-term memories yet", subtitle="Memories consolidate automatically as you use AIShot")
            self._long_mem_group.add(empty)
            self._mem_rows.append((self._long_mem_group, empty))
        else:
            for lm in long_rows:
                row = Adw.ActionRow(
                    title=lm["content"],
                    subtitle=f"[{lm['category']}] • used {lm['access_count']}× • {lm['keywords']}",
                )
                del_btn = Gtk.Button.new_from_icon_name("user-trash-symbolic")
                del_btn.add_css_class("flat")
                del_btn.set_valign(Gtk.Align.CENTER)
                del_btn.connect(
                    "clicked",
                    lambda _b, mid=lm["id"]: (self.engine.db.delete_long_memory(mid), self._rebuild_memory_lists()),
                )
                row.add_suffix(del_btn)
                self._long_mem_group.add(row)
                self._mem_rows.append((self._long_mem_group, row))

        short_rows = self.engine.db.list_short_memories(limit=15)
        if not short_rows:
            empty_s = Adw.ActionRow(title="Short-term buffer is empty")
            self._short_mem_group.add(empty_s)
            self._mem_rows.append((self._short_mem_group, empty_s))
        else:
            for sm in short_rows:
                where = sm.get("doc_name") or sm.get("app_name") or "screen"
                row = Adw.ActionRow(title=sm["summary"], subtitle=f"{where} • {sm.get('topic_tags', '')}")
                self._short_mem_group.add(row)
                self._mem_rows.append((self._short_mem_group, row))
