import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Mtk from 'gi://Mtk';
import Shell from 'gi://Shell';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Screenshot from 'resource:///org/gnome/shell/ui/screenshot.js';

import {AIShotDBusClient} from './dbusClient.js';
import {ScreenshotIntegration} from './screenshotIntegration.js';

const SHELL_KEYBINDINGS_SCHEMA = 'org.gnome.shell.keybindings';

export default class AIShotExtension extends Extension {
    enable() {
        this._settings = this.getSettings();
        this._dbus = new AIShotDBusClient(this.path);
        this._lastPrintMs = 0;
        this._pendingAIMode = false;
        this._pendingPlacement = null;
        this._trackedWindows = new Map();

        this._integration = new ScreenshotIntegration(
            this,
            this._dbus,
            this._settings,
            sel => {
                this._pendingPlacement = {
                    x: sel.x,
                    y: sel.y,
                    w: sel.w,
                    h: sel.h,
                    createdAt: Date.now(),
                };
            }
        );
        this._integration.enable();

        // Hook ScreenshotUI opening completion for double-press PrtScr switching
        this._uiOpenNotifyId = Main.screenshotUI.connect('notify::visible', () => {
            if (Main.screenshotUI.visible && this._pendingAIMode) {
                this._pendingAIMode = false;
                this._integration.setAIMode(true);
                Main.screenshotUI._selectionButton.checked = true;
            }
        });

        // Replace GNOME's show-screenshot-ui keybinding with single/double-PrtScr handler
        const uiModes = Shell.ActionMode.ALL & ~Shell.ActionMode.LOGIN_SCREEN;
        Main.wm.removeKeybinding('show-screenshot-ui');
        Main.wm.addKeybinding(
            'show-screenshot-ui',
            new Gio.Settings({schema_id: SHELL_KEYBINDINGS_SCHEMA}),
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            uiModes,
            () => this._onPrintPressed()
        );

        // Additional quick shortcuts (Direct AI Shot + Quick History)
        Main.wm.addKeybinding(
            'direct-ai-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            uiModes,
            () => this._openDirectAIMode()
        );

        Main.wm.addKeybinding(
            'history-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            uiModes,
            () => this._dbus.openHistory().catch(logError)
        );

        // Place floating AIShot output window beside user's selected region on Wayland
        this._windowCreatedId = global.display.connect('window-created', (_display, metaWindow) => {
            this._maybePlaceOutputWindow(metaWindow);
        });

        this._dbus.subscribeSignal('PinRequested', (title, pinned) => {
            const win = this._trackedWindows.get(title);
            if (!win)
                return;
            try {
                if (pinned)
                    win.make_above();
                else
                    win.unmake_above();
            } catch {
                // ignore
            }
        });
    }

    disable() {
        if (this._uiOpenNotifyId) {
            Main.screenshotUI.disconnect(this._uiOpenNotifyId);
            this._uiOpenNotifyId = 0;
        }
        if (this._windowCreatedId) {
            global.display.disconnect(this._windowCreatedId);
            this._windowCreatedId = 0;
        }

        Main.wm.removeKeybinding('direct-ai-shortcut');
        Main.wm.removeKeybinding('history-shortcut');

        // Restore GNOME's native show-screenshot-ui binding cleanly
        Main.wm.removeKeybinding('show-screenshot-ui');
        const uiModes = Shell.ActionMode.ALL & ~Shell.ActionMode.LOGIN_SCREEN;
        Main.wm.addKeybinding(
            'show-screenshot-ui',
            new Gio.Settings({schema_id: SHELL_KEYBINDINGS_SCHEMA}),
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            uiModes,
            Screenshot.showScreenshotUI
        );

        this._integration?.disable();
        this._integration = null;
        this._dbus?.destroy();
        this._dbus = null;
        this._trackedWindows.clear();
        this._settings = null;
    }

    _onPrintPressed() {
        const now = GLib.get_monotonic_time() / 1000;
        const threshold = this._settings.get_int('double-press-ms') || 500;
        const isDouble = (now - this._lastPrintMs) <= threshold;
        this._lastPrintMs = now;

        if (isDouble && (Main.screenshotUI.visible || Main.screenshotUI._openingCoroutineInProgress)) {
            if (Main.screenshotUI.visible) {
                this._integration.setAIMode(true);
                Main.screenshotUI._selectionButton.checked = true;
            } else {
                this._pendingAIMode = true;
            }
            return;
        }

        if (!Main.screenshotUI.visible) {
            this._pendingAIMode = false;
            Screenshot.showScreenshotUI();
        }
    }

    _openDirectAIMode() {
        if (Main.screenshotUI.visible) {
            this._integration.setAIMode(true);
            Main.screenshotUI._selectionButton.checked = true;
            return;
        }
        this._pendingAIMode = true;
        Screenshot.showScreenshotUI();
    }

    _maybePlaceOutputWindow(metaWindow) {
        if (!metaWindow)
            return;
        const checkAndPlace = () => {
            const title = metaWindow.get_title() || '';
            const wmClass = metaWindow.get_wm_class() || '';
            const gtkAppId = metaWindow.get_gtk_application_id() || '';
            const isAIShotPopup =
                (gtkAppId === 'io.github.aishot.Daemon' || wmClass.includes('aishot')) &&
                title.startsWith('AIShot — ');

            if (!isAIShotPopup)
                return false;

            this._trackedWindows.set(title, metaWindow);
            metaWindow.connect('unmanaged', () => this._trackedWindows.delete(title));

            if (this._settings?.get_boolean('pin-output-window')) {
                try {
                    metaWindow.make_above();
                } catch {
                    // ignore
                }
            }

            const rect = this._pendingPlacement;
            if (!rect || (Date.now() - rect.createdAt) > 15000)
                return false;
            this._pendingPlacement = null;

            const place = () => {
                try {
                    const frame = metaWindow.get_frame_rect();
                    const pw = frame.width || 470;
                    const ph = frame.height || 440;

                    const monIdx = global.display.get_monitor_index_for_rect(
                        new Mtk.Rectangle({
                            x: rect.x,
                            y: rect.y,
                            width: Math.max(1, rect.w),
                            height: Math.max(1, rect.h),
                        })
                    );
                    const workArea = Main.layoutManager.getWorkAreaForMonitor(
                        monIdx >= 0 ? monIdx : Main.layoutManager.primaryIndex
                    );

                    const gap = 14;
                    let tx = rect.x;
                    let ty = rect.y + rect.h + gap;

                    // Prefer below selection; if clipped, try above, then right, then left
                    if (ty + ph > workArea.y + workArea.height) {
                        const aboveY = rect.y - ph - gap;
                        if (aboveY >= workArea.y) {
                            ty = aboveY;
                        } else if (rect.x + rect.w + gap + pw <= workArea.x + workArea.width) {
                            tx = rect.x + rect.w + gap;
                            ty = rect.y;
                        } else if (rect.x - pw - gap >= workArea.x) {
                            tx = rect.x - pw - gap;
                            ty = rect.y;
                        }
                    }

                    tx = Math.clamp(tx, workArea.x + 8, Math.max(workArea.x + 8, workArea.x + workArea.width - pw - 8));
                    ty = Math.clamp(ty, workArea.y + 8, Math.max(workArea.y + 8, workArea.y + workArea.height - ph - 8));

                    metaWindow.move_frame(false, Math.round(tx), Math.round(ty));
                } catch (e) {
                    logError(e, 'AIShot placement failed');
                }
                return GLib.SOURCE_REMOVE;
            };

            // Wait one frame after map so frame_rect dimensions are finalized
            GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, place);
            return true;
        };

        if (!checkAndPlace()) {
            const tid = metaWindow.connect('notify::title', () => {
                if (checkAndPlace())
                    metaWindow.disconnect(tid);
            });
            GLib.timeout_add(GLib.PRIORITY_DEFAULT, 2500, () => {
                try {
                    metaWindow.disconnect(tid);
                } catch {
                    // ignore
                }
                return GLib.SOURCE_REMOVE;
            });
        }
    }
}
