import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot_window');

// Keep in sync with daemon/mail_context.py MAIL_APPS
const MAIL_APPS = ['mailspring', 'thunderbird', 'betterbird', 'evolution', 'geary'];

// Apps whose selections are never offered to the AI (terminals, secrets, AIShot itself)
// Apps whose content is mostly visual: quick-ask sends the window title + a window snapshot
const VISUAL_APPS = [
    'org.gnome.showtime', 'org.gnome.totem', 'totem', 'vlc', 'io.github.celluloid_player.celluloid', 'celluloid',
    'mpv', 'org.gnome.loupe', 'loupe', 'eog', 'org.gnome.eog', 'org.gnome.shotwell', 'shotwell',
    'gimp', 'org.gimp.gimp', 'inkscape', 'org.inkscape.inkscape', 'krita', 'org.kde.krita', 'blender',
    'darktable', 'org.kde.kdenlive', 'kdenlive', 'org.pitivi.pitivi', 'com.obsproject.studio', 'obs',
    'org.gnome.maps', 'gnome-maps', 'org.gnome.snapshot', 'figma-linux', 'drawio', 'org.gnome.photos',
];
// Terminals: title only (never their contents)
const TERMINAL_APPS = [
    'org.gnome.terminal', 'gnome-terminal', 'org.gnome.console', 'kgx', 'org.gnome.ptyxis', 'ptyxis',
    'kitty', 'alacritty', 'org.wezfurlong.wezterm', 'wezterm', 'com.gexperts.tilix', 'tilix', 'foot',
    'xterm', 'org.kde.konsole', 'konsole', 'com.mitchellh.ghostty', 'ghostty', 'terminator',
];

const DENY_APPS = [
    'io.github.aishot.daemon', 'aishot',
    'org.gnome.terminal', 'gnome-terminal', 'org.gnome.console', 'kgx', 'org.gnome.ptyxis', 'ptyxis',
    'kitty', 'alacritty', 'org.wezfurlong.wezterm', 'wezterm', 'com.gexperts.tilix', 'tilix', 'foot',
    'xterm', 'org.kde.konsole', 'konsole', 'com.mitchellh.ghostty', 'ghostty', 'terminator',
    'org.keepassxc.keepassxc', 'keepassxc', 'bitwarden', '1password', 'org.gnome.world.secrets',
    'secrets', 'org.gnome.seahorse.application', 'seahorse', 'proton pass',
];

const SETTLE_MS = 220;
const CHIP_TIMEOUT_MS = 4000;
const DUPLICATE_WINDOW_MS = 3000;
const MIN_CHARS = 2;
const MAX_CHARS = 20000;

export class SelectionWatcher {
    constructor(extension, dbusClient, settings, onTriggered) {
        this._extension = extension;
        this._dbus = dbusClient;
        this._settings = settings;
        this._onTriggered = onTriggered;

        this._selection = null;
        this._ownerId = 0;
        this._focusId = 0;
        this._settleId = 0;
        this._chipTimeoutId = 0;
        this._prewarmId = 0;
        this._chip = null;
        this._pendingText = '';
        this._pendingMeta = null;
        this._lastSent = {text: '', at: 0};
        this._lastPrewarmWin = 0;
    }

    enable() {
        this._selection = global.display.get_selection();
        this._ownerId = this._selection.connect('owner-changed', (_sel, type) => {
            if (type === Meta.SelectionType.SELECTION_PRIMARY)
                this._onPrimaryChanged();
        });
        this._focusId = global.display.connect('notify::focus-window', () => {
            this._hideChip();
            this._schedulePrewarm();
        });
    }

    disable() {
        if (this._ownerId && this._selection)
            this._selection.disconnect(this._ownerId);
        if (this._focusId)
            global.display.disconnect(this._focusId);
        this._ownerId = 0;
        this._focusId = 0;
        this._selection = null;
        for (const id of [this._settleId, this._chipTimeoutId, this._prewarmId]) {
            if (id)
                GLib.source_remove(id);
        }
        this._settleId = 0;
        this._chipTimeoutId = 0;
        this._prewarmId = 0;
        this._hideChip();
    }

    // Context for the quick-ask popup: the window the user was in and what they had selected there.
    // Read before the popup takes focus; skipped for terminals/password managers.
    collectQuickAskMeta(callback) {
        const win = this._focusWindowInfo();
        if (!win || (this._isDenied(win) && !this._matches(win, TERMINAL_APPS))) {
            callback({window: null, selection: ''});
            return;
        }
        if (this._matches(win, TERMINAL_APPS)) {
            // Terminal: only which app/title it is, never its contents or selection
            callback({window: {...win, pid: 0}, selection: ''});
            return;
        }
        const own = this._primaryOwner;
        const selectionHere = own && own.id === win.id && Date.now() - own.at < 10 * 60 * 1000;
        this._readPrimary(text => {
            const meta = {
                window: win,
                selection: selectionHere ? text : '',
                selection_verified: Boolean(selectionHere && text),
            };
            if (!this._matches(win, VISUAL_APPS)) {
                callback(meta);
                return;
            }
            // Snapshot before the popup covers the window (~30 ms)
            this._captureFocusedWindow()
                .then(path => {
                    meta.window_image = path;
                })
                .catch(e => logError(e, 'AIShot window capture failed'))
                .finally(() => callback(meta));
        });
    }

    _matches(win, list) {
        if (!win)
            return false;
        const ids = [win.wm_class, win.gtk_app_id].map(s => (s || '').toLowerCase());
        return ids.some(id => id && list.some(d => id === d || id.startsWith(`${d}.`)));
    }

    // Called by the keyboard shortcut: send whatever is selected right now.
    triggerNow() {
        this._hideChip();
        const meta = this._collectMeta();
        if (this._isDenied(meta.window)) {
            Main.notify('AIShot', 'Text selection AI is disabled for this app.');
            return;
        }
        this._readPrimary(text => {
            if (!text) {
                Main.notify('AIShot', 'Select some text first, then press the shortcut.');
                return;
            }
            this._send(text, meta).catch(logError);
        });
    }

    _chipEnabled() {
        return this._settings.get_boolean('selection-ai-enabled');
    }

    _onPrimaryChanged() {
        // The PRIMARY selection is system-wide; remember which window it was made in so quick-ask
        // only uses it for that window (not for every app opened afterwards).
        const fw = global.display.get_focus_window();
        this._primaryOwner = {id: fw ? fw.get_id() : 0, at: Date.now()};
        this._hideChip();
        if (!this._chipEnabled() || Main.screenshotUI?.visible)
            return;
        // Start extracting the document while the user is still dragging
        this._schedulePrewarm(0);
        if (this._settleId)
            GLib.source_remove(this._settleId);
        this._settleId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, SETTLE_MS, () => this._onSettleTick());
    }

    _onSettleTick() {
        // Wait until the mouse button is released so we read the finished selection
        const [, , mods] = global.get_pointer();
        if (mods & Clutter.ModifierType.BUTTON1_MASK)
            return GLib.SOURCE_CONTINUE;
        this._settleId = 0;

        const meta = this._collectMeta();
        if (this._isDenied(meta.window))
            return GLib.SOURCE_REMOVE;
        this._readPrimary(text => {
            if (!text)
                return;
            const now = Date.now();
            if (text === this._lastSent.text && now - this._lastSent.at < DUPLICATE_WINDOW_MS)
                return;
            this._pendingText = text;
            this._pendingMeta = meta;
            this._showChip(meta.x, meta.y);
        });
        return GLib.SOURCE_REMOVE;
    }

    _readPrimary(callback) {
        St.Clipboard.get_default().get_text(St.ClipboardType.PRIMARY, (_clip, text) => {
            const t = (text || '').trim();
            callback(t.length >= MIN_CHARS ? t.slice(0, MAX_CHARS) : '');
        });
    }

    _focusWindowInfo() {
        const w = global.display.get_focus_window();
        if (!w)
            return null;
        const r = w.get_frame_rect();
        return {
            id: w.get_id(),
            pid: w.get_pid(),
            title: w.get_title() || '',
            wm_class: w.get_wm_class() || '',
            gtk_app_id: w.get_gtk_application_id() || '',
            focused: true,
            minimized: false,
            rect: {x: r.x, y: r.y, w: r.width, h: r.height},
        };
    }

    _collectMeta() {
        const [x, y] = global.get_pointer();
        return {x, y, window: this._focusWindowInfo()};
    }

    _isDenied(win) {
        if (!win)
            return false;
        const ids = [win.wm_class, win.gtk_app_id].map(s => (s || '').toLowerCase());
        return ids.some(id => id && DENY_APPS.some(d => id === d || id.startsWith(`${d}.`)));
    }

    _schedulePrewarm(delayMs = 400) {
        if (this._prewarmId)
            GLib.source_remove(this._prewarmId);
        this._prewarmId = GLib.timeout_add(GLib.PRIORITY_DEFAULT_IDLE, delayMs, () => {
            this._prewarmId = 0;
            const win = this._focusWindowInfo();
            if (win && !this._isDenied(win) && (this._chipEnabled() || win.id !== this._lastPrewarmWin)) {
                this._lastPrewarmWin = win.id;
                this._dbus.prewarmSelection(win);
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    async _send(text, meta) {
        this._lastSent = {text, at: Date.now()};
        if (this._onTriggered)
            this._onTriggered({x: meta.x, y: meta.y, w: 1, h: 1});
        // Mail app with local-mail access turned off: send a snapshot of the window instead
        if (this._isMailApp(meta.window) && !this._settings.get_boolean('allow-email-storage')) {
            try {
                meta.window_image = await this._captureFocusedWindow();
            } catch (e) {
                logError(e, 'AIShot window capture failed');
            }
        }
        this._dbus.triggerTextSelection(text, meta).catch(logError);
    }

    _isMailApp(win) {
        if (!win)
            return false;
        const hay = `${win.wm_class} ${win.gtk_app_id}`.toLowerCase();
        return MAIL_APPS.some(k => hay.includes(k));
    }

    async _captureFocusedWindow() {
        const dir = GLib.build_filenamev([
            GLib.get_user_data_dir(), 'aishot', 'captures', `sel-${GLib.uuid_string_random()}`,
        ]);
        GLib.mkdir_with_parents(dir, 0o700);
        const path = GLib.build_filenamev([dir, 'window.png']);
        const file = Gio.File.new_for_path(path);
        const stream = file.replace(null, false, Gio.FileCreateFlags.PRIVATE, null);
        try {
            await new Shell.Screenshot().screenshot_window(false, false, stream);
        } finally {
            stream.close(null);
        }
        return path;
    }

    _showChip(px, py) {
        this._hideChip();
        const box = new St.BoxLayout({style_class: 'aishot-ask-chip-box'});
        box.add_child(new St.Label({text: '✦ Ask AI', y_align: Clutter.ActorAlign.CENTER}));
        const chip = new St.Button({
            style_class: 'aishot-ask-chip',
            child: box,
            reactive: true,
            can_focus: false,
            track_hover: true,
        });
        chip.connect('clicked', () => {
            const text = this._pendingText;
            const meta = this._pendingMeta;
            this._hideChip();
            if (text && meta)
                this._send(text, meta).catch(logError);
        });
        Main.layoutManager.addTopChrome(chip);
        this._chip = chip;

        const [, , cw, ch] = chip.get_preferred_size();
        const monitor = Main.layoutManager.monitors[global.display.get_current_monitor()] ||
            Main.layoutManager.primaryMonitor;
        let x = px + 12;
        let y = py + 16;
        if (monitor) {
            x = Math.clamp(x, monitor.x + 4, monitor.x + monitor.width - cw - 4);
            if (y + ch > monitor.y + monitor.height - 4)
                y = py - ch - 12;
        }
        chip.set_position(Math.round(x), Math.round(y));
        chip.opacity = 0;
        chip.ease({opacity: 255, duration: 110, mode: Clutter.AnimationMode.EASE_OUT_QUAD});

        this._chipTimeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, CHIP_TIMEOUT_MS, () => {
            this._chipTimeoutId = 0;
            this._hideChip();
            return GLib.SOURCE_REMOVE;
        });
    }

    _hideChip() {
        if (this._chipTimeoutId) {
            GLib.source_remove(this._chipTimeoutId);
            this._chipTimeoutId = 0;
        }
        if (this._chip) {
            Main.layoutManager.removeChrome(this._chip);
            this._chip.destroy();
            this._chip = null;
        }
    }
}
