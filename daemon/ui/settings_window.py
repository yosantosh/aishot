"""Libadwaita PreferencesWindow for 1-click provider auto-detection, OpenAI-compatible APIs, and shortcuts."""

from __future__ import annotations

import threading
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

        self._build_providers_page()
        self._build_behavior_page()

        key_ctrl = Gtk.EventControllerKey()
        key_ctrl.connect(
            "key-pressed",
            lambda _c, kv, _kc, _st: (self.close(), True)[1] if kv == Gdk.KEY_Escape else False,
        )
        self.add_controller(key_ctrl)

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
            title="Auto-Detect & Sync All Providers",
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
            subtitle="Any base URL supporting /v1/chat/completions & /v1/models",
        )
        custom_btn = Gtk.Button(label="Add Custom...")
        custom_btn.set_valign(Gtk.Align.CENTER)
        custom_btn.connect("clicked", lambda *_: self._open_add_api_dialog("custom"))
        custom_row.add_suffix(custom_btn)
        presets_group.add(custom_row)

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

                save_row = Adw.ActionRow(title="Save & Test Connection")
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
                    title="One-Click Connect & Refresh Models",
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
