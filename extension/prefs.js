import Adw from 'gi://Adw';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

export default class AIShotPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();
        const page = new Adw.PreferencesPage({
            title: 'AIShot',
            icon_name: 'camera-photo-symbolic',
        });
        window.add(page);

        const group = new Adw.PreferencesGroup({
            title: 'Quick Capture & Providers',
            description: 'Open the full AIShot Settings window to configure LLM providers, API keys, and shortcuts.',
        });
        page.add(group);

        const openRow = new Adw.ActionRow({
            title: 'Open AIShot Provider & API Key Settings',
            subtitle: 'Configure OpenCode, Antigravity, Claude, Codex, and OpenAI-compatible keys',
        });
        const btn = new Gtk.Button({label: 'Open Settings', valign: Gtk.Align.CENTER});
        btn.add_css_class('suggested-action');
        btn.connect('clicked', () => {
            Gio.DBus.session.call(
                'io.github.aishot.Daemon',
                '/io/github/aishot/Daemon',
                'io.github.aishot.Daemon',
                'OpenSettings',
                null,
                null,
                Gio.DBusCallFlags.NONE,
                4000,
                null,
                null
            );
        });
        openRow.add_suffix(btn);
        group.add(openRow);

        const autoRow = new Adw.SwitchRow({
            title: 'Instant Auto-Send on Release',
            subtitle: 'Trigger AI immediately after clicking a word or dragging an area',
        });
        settings.bind('auto-send-on-release', autoRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        group.add(autoRow);

        const histRow = new Adw.ActionRow({
            title: 'Open Captured History',
            subtitle: 'Browse SQLite history of past screen questions & answers',
        });
        const histBtn = new Gtk.Button({label: 'Open History', valign: Gtk.Align.CENTER});
        histBtn.connect('clicked', () => {
            Gio.DBus.session.call(
                'io.github.aishot.Daemon',
                '/io/github/aishot/Daemon',
                'io.github.aishot.Daemon',
                'OpenHistory',
                null,
                null,
                Gio.DBusCallFlags.NONE,
                4000,
                null,
                null
            );
        });
        histRow.add_suffix(histBtn);
        group.add(histRow);
    }
}
