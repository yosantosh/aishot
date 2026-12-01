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
import {SelectionWatcher} from './selectionWatcher.js';
import {AIShotIndicator} from './panelIndicator.js';
import {PopupBinder} from './popupBinder.js';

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

        this._selectionWatcher = new SelectionWatcher(
            this,
            this._dbus,
            this._settings,
            sel => {
                this._pendingPlacement = {...sel, createdAt: Date.now()};
            }
        );
        this._selectionWatcher.enable();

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
            'quick-ask-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW,
            () => this._openQuickAsk()
        );

        this._syncIndicator();
        this._panelIconId = this._settings.connect('changed::show-panel-icon', () => this._syncIndicator());

        Main.wm.addKeybinding(
            'selection-ai-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL,
            () => this._selectionWatcher?.triggerNow()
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

        this._binder = new PopupBinder();
        this._dbus.subscribeSignal('PopupOwner', (title, ownerId, ownerPid, ownerTitle) => {
            this._binder?.setOwner(title, Number(ownerId), ownerPid, ownerTitle);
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
        Main.wm.removeKeybinding('selection-ai-shortcut');
        Main.wm.removeKeybinding('quick-ask-shortcut');
        if (this._panelIconId) {
            this._settings.disconnect(this._panelIconId);
            this._panelIconId = 0;
        }
        this._indicator?.destroy();
        this._indicator = null;
        this._selectionWatcher?.disable();
        this._selectionWatcher = null;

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
        this._binder?.destroy();
        this._binder = null;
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

    _openQuickAsk() {
        if (Main.overview.visible)
            Main.overview.hide();
        // Place the popup near the pointer, using the same placement path as selections
        const [x, y] = global.get_pointer();
        this._pendingPlacement = {x, y, w: 1, h: 1, createdAt: Date.now()};
        const send = meta => this._dbus.openQuickAsk(meta).catch(logError);
        if (this._selectionWatcher)
            this._selectionWatcher.collectQuickAskMeta(send);
        else
            send({});
    }

    _syncIndicator() {
        const show = this._settings.get_boolean('show-panel-icon');
        if (show && !this._indicator) {
            this._indicator = new AIShotIndicator(this, {
                quickAsk: () => this._openQuickAsk(),
                aiShot: () => this._openDirectAIMode(),
                history: () => this._dbus.openHistory().catch(logError),
                settings: () => this._dbus.openSettings().catch(logError),
            });
            Main.panel.addToStatusArea('aishot-indicator', this._indicator);
        } else if (!show && this._indicator) {
            this._indicator.destroy();
            this._indicator = null;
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
            this._binder?.trackPopup(title, metaWindow);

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
                    const pw = frame.width || 520;
                    const ph = frame.height || 156;
                    const expectedMaxH = Math.max(ph, 480);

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
                    let placedAbove = false;

                    // Prefer below selection if max auto-fit height fits; else try above, right, or left
                    if (ty + expectedMaxH > workArea.y + workArea.height) {
                        const aboveMaxY = rect.y - expectedMaxH - gap;
                        if (aboveMaxY >= workArea.y) {
                            ty = rect.y - ph - gap;
                            placedAbove = true;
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

                    let lastAutoX = Math.round(tx);
                    let lastAutoY = Math.round(ty);
                    let userMoved = false;
                    let applyingMove = true;
                    metaWindow.move_frame(false, lastAutoX, lastAutoY);
                    applyingMove = false;

                    const posId = metaWindow.connect('position-changed', () => {
                        if (applyingMove)
                            return;
                        const cur = metaWindow.get_frame_rect();
                        if (Math.abs(cur.x - lastAutoX) > 8 || Math.abs(cur.y - lastAutoY) > 8)
                            userMoved = true;
                    });

                    const sizeId = metaWindow.connect('size-changed', () => {
                        if (userMoved)
                            return;
                        try {
                            const cur = metaWindow.get_frame_rect();
                            const curW = cur.width || pw;
                            const curH = cur.height || ph;
                            const maxX = Math.max(workArea.x + 8, workArea.x + workArea.width - curW - 8);
                            const maxY = Math.max(workArea.y + 8, workArea.y + workArea.height - curH - 8);
                            const nx = Math.clamp(cur.x, workArea.x + 8, maxX);
                            const desiredY = placedAbove ? (rect.y - curH - gap) : cur.y;
                            const ny = Math.clamp(desiredY, workArea.y + 8, maxY);
                            if (Math.abs(nx - cur.x) > 1 || Math.abs(ny - cur.y) > 1) {
                                lastAutoX = Math.round(nx);
                                lastAutoY = Math.round(ny);
                                applyingMove = true;
                                metaWindow.move_frame(false, lastAutoX, lastAutoY);
                                applyingMove = false;
                            }
                        } catch {
                            // ignore
                        }
                    });

                    metaWindow.connect('unmanaged', () => {
                        try {
                            metaWindow.disconnect(posId);
                            metaWindow.disconnect(sizeId);
                        } catch {
                            // ignore
                        }
                    });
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
