import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Tooltip} from 'resource:///org/gnome/shell/ui/screenshot.js';

Gio._promisify(Gio.File.prototype, 'replace_contents_bytes_async', 'replace_contents_finish');

export class ScreenshotIntegration {
    constructor(extension, dbusClient, settings, onSelectionCaptured) {
        this._extension = extension;
        this._dbus = dbusClient;
        this._settings = settings;
        this._onSelectionCaptured = onSelectionCaptured;

        this._ui = Main.screenshotUI;
        this._aiMode = false;
        this._activeProvider = this._settings.get_string('active-provider') || 'opencode';
        this._activeModel = '';
        this._providers = [];
        this._models = [];

        this._pressCoords = null;
        this._lastReleaseMeta = {isSingleClick: false, shiftHeld: false, clickX: 0, clickY: 0};
        this._windowsSnapshot = [];
        this._activePopup = null;
        this._signalIds = [];
        this._areaSignalIds = [];
        this._createdWidgets = [];
    }

    _icon(name) {
        const iconFile = Gio.File.new_for_path(
            GLib.build_filenamev([this._extension.path, 'icons', `${name}.svg`])
        );
        return new Gio.FileIcon({file: iconFile});
    }

    enable() {
        const ui = this._ui;
        if (!ui || !ui._panel || !ui._shotCastContainer)
            throw new Error('Main.screenshotUI structure not available');

        // 1. Add AI Toggle button right next to Shot / Cast buttons
        this._aiToggleBtn = new St.Button({
            style_class: 'screenshot-ui-shot-cast-button aishot-ai-toggle',
            toggle_mode: true,
            child: new St.Icon({gicon: this._icon('aishot-ai-symbolic'), icon_size: 16}),
        });
        this._aiToggleTooltip = new Tooltip(this._aiToggleBtn, {
            text: 'AI Shot Mode (Double-press PrtScr)',
            style_class: 'screenshot-ui-tooltip',
            visible: false,
        });
        // Keep GNOME's order: Screenshot, Screencast, then AI
        if (ui._castButton && ui._castButton.get_parent() === ui._shotCastContainer)
            ui._shotCastContainer.insert_child_above(this._aiToggleBtn, ui._castButton);
        else
            ui._shotCastContainer.add_child(this._aiToggleBtn);
        ui.add_child(this._aiToggleTooltip);
        this._createdWidgets.push(this._aiToggleBtn, this._aiToggleTooltip);

        this._signalIds.push([
            this._aiToggleBtn,
            this._aiToggleBtn.connect('notify::checked', () => {
                this._applyAIModeVisuals(this._aiToggleBtn.checked);
            }),
        ]);
        this._signalIds.push([
            ui._shotButton,
            ui._shotButton.connect('clicked', () => {
                if (this._aiMode)
                    this.setAIMode(false);
            }),
        ]);
        this._signalIds.push([
            ui._castButton,
            ui._castButton.connect('clicked', () => {
                if (this._aiMode)
                    this.setAIMode(false);
            }),
        ]);

        // 2. Add compact AI bar inside Main.screenshotUI._panel
        this._aiBar = new St.BoxLayout({
            style_class: 'aishot-bar',
            x_align: Clutter.ActorAlign.CENTER,
        });

        // Option 1: LLM Provider selector pill
        this._providerLabel = new St.Label({
            text: 'OpenCode ▾',
            y_align: Clutter.ActorAlign.CENTER,
        });
        const providerBox = new St.BoxLayout({style: 'spacing: 5px;'});
        providerBox.add_child(new St.Icon({gicon: this._icon('aishot-ai-symbolic'), icon_size: 14}));
        providerBox.add_child(this._providerLabel);
        this._providerBtn = new St.Button({
            style_class: 'aishot-pill-button',
            child: providerBox,
        });
        this._providerBtn.connect('clicked', () => this._openProviderPopup().catch(logError));
        this._aiBar.add_child(this._providerBtn);

        const providerTip = new Tooltip(this._providerBtn, {
            text: 'Option 1: Choose LLM Provider',
            style_class: 'screenshot-ui-tooltip',
            visible: false,
        });
        ui.add_child(providerTip);
        this._createdWidgets.push(providerTip);

        // Option 2: Model selector pill
        this._modelLabel = new St.Label({
            text: 'Loading model… ▾',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._modelBtn = new St.Button({
            style_class: 'aishot-pill-button',
            child: this._modelLabel,
        });
        this._modelBtn.connect('clicked', () => this._openModelPopup().catch(logError));
        this._aiBar.add_child(this._modelBtn);

        const modelTip = new Tooltip(this._modelBtn, {
            text: 'Option 2: Choose Model for Selected Provider',
            style_class: 'screenshot-ui-tooltip',
            visible: false,
        });
        ui.add_child(modelTip);
        this._createdWidgets.push(modelTip);

        // Auto-send toggle (lightning bolt)
        this._boltBtn = new St.Button({
            style_class: 'aishot-icon-button',
            toggle_mode: true,
            checked: this._settings.get_boolean('auto-send-on-release'),
            child: new St.Icon({gicon: this._icon('aishot-bolt-symbolic'), icon_size: 15}),
        });
        this._boltBtn.connect('notify::checked', () => {
            this._settings.set_boolean('auto-send-on-release', this._boltBtn.checked);
            this._syncHintLabel();
        });
        this._aiBar.add_child(this._boltBtn);
        const boltTip = new Tooltip(this._boltBtn, {
            text: 'Instant Auto-Send on Click/Drag Release (hold Shift to adjust manually)',
            style_class: 'screenshot-ui-tooltip',
            visible: false,
        });
        ui.add_child(boltTip);
        this._createdWidgets.push(boltTip);

        // History icon button
        this._historyBtn = new St.Button({
            style_class: 'aishot-icon-button',
            child: new St.Icon({gicon: this._icon('aishot-history-symbolic'), icon_size: 15}),
        });
        this._historyBtn.connect('clicked', () => {
            ui.close(true);
            this._dbus.openHistory().catch(logError);
        });
        this._aiBar.add_child(this._historyBtn);
        const histTip = new Tooltip(this._historyBtn, {
            text: 'Quick History (Super+Shift+H)',
            style_class: 'screenshot-ui-tooltip',
            visible: false,
        });
        ui.add_child(histTip);
        this._createdWidgets.push(histTip);

        // Settings icon button
        this._settingsBtn = new St.Button({
            style_class: 'aishot-icon-button',
            child: new St.Icon({gicon: this._icon('aishot-settings-symbolic'), icon_size: 15}),
        });
        this._settingsBtn.connect('clicked', () => {
            ui.close(true);
            this._dbus.openSettings().catch(logError);
        });
        this._aiBar.add_child(this._settingsBtn);
        const setTip = new Tooltip(this._settingsBtn, {
            text: 'Provider & API Key Settings',
            style_class: 'screenshot-ui-tooltip',
            visible: false,
        });
        ui.add_child(setTip);
        this._createdWidgets.push(setTip);

        ui._panel.add_child(this._aiBar);
        this._createdWidgets.push(this._aiBar);

        this._hintLabel = new St.Label({
            style_class: 'aishot-hint-label',
            x_align: Clutter.ActorAlign.CENTER,
            visible: false,
        });
        ui._panel.add_child(this._hintLabel);
        this._createdWidgets.push(this._hintLabel);

        // 3. Intercept Capture button / Enter key when AI Mode is active
        this._origOnCaptureButtonClicked = ui._onCaptureButtonClicked.bind(ui);
        ui._onCaptureButtonClicked = async () => {
            if (this._aiMode) {
                await this._triggerAICapture();
                return;
            }
            return await this._origOnCaptureButtonClicked();
        };

        // 4. Track click vs drag on _areaSelector and handle auto-send
        const area = ui._areaSelector;
        this._areaSignalIds.push([
            area,
            area.connect('captured-event', (_actor, event) => {
                const etype = event.type();
                if (etype === Clutter.EventType.BUTTON_PRESS || etype === Clutter.EventType.TOUCH_BEGIN) {
                    this._pressCoords = event.get_coords();
                } else if (etype === Clutter.EventType.BUTTON_RELEASE || etype === Clutter.EventType.TOUCH_END) {
                    const [rx, ry] = event.get_coords();
                    const scale = St.ThemeContext.get_for_stage(global.stage).scaleFactor;
                    let isSingleClick = false;
                    if (this._pressCoords) {
                        const dx = rx - this._pressCoords[0];
                        const dy = ry - this._pressCoords[1];
                        isSingleClick = Math.hypot(dx, dy) < (8 * scale);
                    }
                    const shiftHeld = (event.get_state() & Clutter.ModifierType.SHIFT_MASK) !== 0;
                    this._lastReleaseMeta = {
                        isSingleClick,
                        shiftHeld,
                        clickX: rx,
                        clickY: ry,
                    };
                }
                return Clutter.EVENT_PROPAGATE;
            }),
        ]);

        this._areaSignalIds.push([
            area,
            area.connect('drag-ended', () => {
                if (!this._aiMode)
                    return;
                if (!ui._selectionButton.checked)
                    return;
                const autoSend = this._settings.get_boolean('auto-send-on-release');
                if (!autoSend || this._lastReleaseMeta.shiftHeld)
                    return;

                // Defer 1 idle tick so UIAreaSelector finishes updating selection bounds & releasing grab
                GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                    if (this._aiMode && ui.visible)
                        this._triggerAICapture().catch(logError);
                    return GLib.SOURCE_REMOVE;
                });
            }),
        ]);

        // 5. Refresh provider/model state & prewarm open window/document context when ScreenshotUI opens
        this._signalIds.push([
            ui,
            ui.connect('notify::visible', () => {
                if (ui.visible) {
                    this._recheckScreencastSupport();
                    this._boltBtn.checked = this._settings.get_boolean('auto-send-on-release');
                    this._windowsSnapshot = this._collectOpenWindows();
                    this._dbus.prewarmContext(this._windowsSnapshot);
                    this._syncStateFromDaemon().catch(logError);
                } else {
                    this._closePopup();
                }
            }),
        ]);
        this._signalIds.push([
            ui,
            ui.connect('closed', () => {
                this._closePopup();
                this.setAIMode(false);
            }),
        ]);

        // Pre-warm daemon state asynchronously
        this._syncStateFromDaemon().catch(() => {});
        this._recheckScreencastSupport();
    }

    // GNOME Shell checks ScreencastSupported only once at startup; if the
    // screencast service was not yet ready, the cast button stays hidden.
    _recheckScreencastSupport() {
        const ui = this._ui;
        if (!ui || ui._screencastSupported || typeof ui._syncCastButton !== 'function')
            return;
        Gio.DBus.session.call(
            'org.gnome.Shell.Screencast',
            '/org/gnome/Shell/Screencast',
            'org.freedesktop.DBus.Properties',
            'Get',
            new GLib.Variant('(ss)', ['org.gnome.Shell.Screencast', 'ScreencastSupported']),
            new GLib.VariantType('(v)'),
            Gio.DBusCallFlags.NONE,
            3000,
            null,
            (conn, res) => {
                try {
                    const [v] = conn.call_finish(res).deepUnpack();
                    if (v.deepUnpack() === true && !ui._screencastSupported) {
                        ui._screencastSupported = true;
                        ui._syncCastButton();
                    }
                } catch {
                    // Service unavailable; leave GNOME's state untouched
                }
            }
        );
    }

    disable() {
        this._closePopup();
        if (this._ui && this._origOnCaptureButtonClicked)
            this._ui._onCaptureButtonClicked = this._origOnCaptureButtonClicked;

        for (const [obj, id] of this._signalIds) {
            try {
                obj.disconnect(id);
            } catch {
                // ignore
            }
        }
        this._signalIds = [];

        for (const [obj, id] of this._areaSignalIds) {
            try {
                obj.disconnect(id);
            } catch {
                // ignore
            }
        }
        this._areaSignalIds = [];

        this.setAIMode(false);
        for (const w of this._createdWidgets) {
            try {
                w.destroy();
            } catch {
                // ignore
            }
        }
        this._createdWidgets = [];
    }

    setAIMode(enabled) {
        this._aiMode = Boolean(enabled);
        if (this._aiToggleBtn && this._aiToggleBtn.checked !== this._aiMode)
            this._aiToggleBtn.checked = this._aiMode;
        else
            this._applyAIModeVisuals(this._aiMode);
    }

    isAIMode() {
        return this._aiMode;
    }

    _applyAIModeVisuals(enabled) {
        this._aiMode = Boolean(enabled);
        const ui = this._ui;
        if (this._aiMode) {
            if (ui._castButton.checked)
                ui._shotButton.checked = true;
            ui._shotButton.add_style_class_name('aishot-dimmed');
            ui._captureButton.add_style_class_name('aishot-capture-active');
            if (!ui._selectionButton.checked && !ui._screenButton.checked && !ui._windowButton.checked)
                ui._selectionButton.checked = true;
        } else {
            ui._shotButton.remove_style_class_name('aishot-dimmed');
            ui._captureButton.remove_style_class_name('aishot-capture-active');
        }
        this._syncHintLabel();
    }

    _syncHintLabel() {
        if (!this._hintLabel)
            return;
        if (!this._aiMode) {
            this._hintLabel.visible = false;
            return;
        }
        const auto = this._settings.get_boolean('auto-send-on-release');
        this._hintLabel.text = auto
            ? 'AI Shot: Click a word or drag an area to ask instantly (Shift+drag to adjust)'
            : 'AI Shot: Select area, then press Capture or Enter';
        this._hintLabel.visible = true;
    }

    async _syncStateFromDaemon() {
        const state = await this._dbus.getState();
        this._activeProvider = state.active_provider || this._activeProvider;
        this._activeModel = state.active_model || '';
        this._providers = state.providers || [];
        this._models = state.models || [];
        this._settings.set_string('active-provider', this._activeProvider);
        this._updateBarLabels();
    }

    _updateBarLabels() {
        const pObj = this._providers.find(p => p.provider_id === this._activeProvider);
        const pName = pObj ? pObj.display_name : this._activeProvider;
        this._providerLabel.text = `${pName} ▾`;

        let mLabel = this._activeModel || 'Select model';
        const mObj = this._models.find(m => m.model_id === this._activeModel);
        if (mObj?.display_name)
            mLabel = mObj.display_name;
        else if (mLabel.includes('/'))
            mLabel = mLabel.split('/').pop();

        if (mLabel.length > 26)
            mLabel = `${mLabel.slice(0, 24)}…`;
        this._modelLabel.text = `${mLabel} ▾`;
    }

    _closePopup() {
        if (!this._activePopup)
            return;
        const {actor, grabbed} = this._activePopup;
        this._activePopup = null;
        if (grabbed) {
            try {
                this._ui._grabHelper.ungrab({actor});
            } catch {
                // ignore
            }
        }
        try {
            actor.destroy();
        } catch {
            // ignore
        }
    }

    _showPopupAbove(anchorBtn, popupActor, focusActor = null) {
        this._closePopup();
        const bin = this._ui._primaryMonitorBin;
        bin.add_child(popupActor);

        // Position directly above anchor button within primary monitor bounds
        const [bx, by] = anchorBtn.get_transformed_position();
        const [bw] = anchorBtn.get_transformed_size();
        const [, , pw, ph] = popupActor.get_preferred_size();
        const monitor = Main.layoutManager.primaryMonitor;
        const mLeft = monitor ? monitor.x + 12 : 12;
        const mRight = monitor ? monitor.x + monitor.width - pw - 12 : global.stage.width - pw - 12;

        const targetX = Math.clamp(Math.round(bx + bw / 2 - pw / 2), mLeft, Math.max(mLeft, mRight));
        const targetY = Math.max(16, Math.round(by - ph - 10));
        popupActor.set_position(targetX, targetY);

        const grabbed = this._ui._grabHelper.grab({
            actor: popupActor,
            focus: focusActor,
            onUngrab: () => this._closePopup(),
        });
        this._activePopup = {actor: popupActor, grabbed};
    }

    async _openProviderPopup() {
        if (this._activePopup) {
            this._closePopup();
            return;
        }
        try {
            this._providers = await this._dbus.getProviders();
        } catch (e) {
            logError(e);
        }

        const popup = new St.BoxLayout({
            style_class: 'aishot-popup-menu',
            orientation: Clutter.Orientation.VERTICAL,
            reactive: true,
            width: 280,
        });
        popup.add_child(new St.Label({style_class: 'aishot-popup-title', text: 'Select LLM Provider'}));

        for (const p of this._providers) {
            if (!p.enabled)
                continue;
            const rowBtn = new St.Button({
                style_class: 'aishot-popup-item',
                x_expand: true,
            });
            if (p.provider_id === this._activeProvider)
                rowBtn.add_style_class_name('selected');

            const rowBox = new St.BoxLayout({
                orientation: Clutter.Orientation.VERTICAL,
                x_expand: true,
            });
            const top = new St.BoxLayout({x_expand: true, style: 'spacing: 6px;'});
            top.add_child(new St.Label({
                text: p.connected ? '●' : '○',
                style_class: p.connected ? 'aishot-status-dot-on' : 'aishot-status-dot-off',
            }));
            top.add_child(new St.Label({
                text: p.display_name,
                style_class: 'aishot-popup-item-title',
                x_expand: true,
            }));
            top.add_child(new St.Label({
                text: `${p.model_count || 0}`,
                style_class: 'aishot-popup-item-sub',
            }));
            rowBox.add_child(top);
            rowBox.add_child(new St.Label({
                text: p.reason || p.kind,
                style_class: 'aishot-popup-item-sub',
            }));
            rowBtn.set_child(rowBox);

            rowBtn.connect('clicked', () => {
                this._closePopup();
                this._selectProvider(p.provider_id).catch(logError);
            });
            popup.add_child(rowBtn);
        }

        const manageBtn = new St.Button({
            style_class: 'aishot-popup-item',
            child: new St.Label({text: '⚙  Add API Key / Manage Providers…', style_class: 'aishot-popup-item-title'}),
        });
        manageBtn.connect('clicked', () => {
            this._closePopup();
            this._ui.close(true);
            this._dbus.openSettings().catch(logError);
        });
        popup.add_child(manageBtn);

        this._showPopupAbove(this._providerBtn, popup);
    }

    async _selectProvider(providerId) {
        const res = await this._dbus.setSelection(providerId, '');
        this._activeProvider = res.provider_id;
        this._activeModel = res.model_id;
        this._settings.set_string('active-provider', this._activeProvider);
        this._models = await this._dbus.getModels(this._activeProvider, false);
        this._updateBarLabels();
    }

    async _openModelPopup() {
        if (this._activePopup) {
            this._closePopup();
            return;
        }
        try {
            this._models = await this._dbus.getModels(this._activeProvider, false);
        } catch (e) {
            logError(e);
        }

        const popup = new St.BoxLayout({
            style_class: 'aishot-popup-menu',
            orientation: Clutter.Orientation.VERTICAL,
            reactive: true,
            width: 320,
        });
        popup.add_child(new St.Label({style_class: 'aishot-popup-title', text: 'Select Model'}));

        const searchEntry = new St.Entry({
            style_class: 'aishot-popup-search',
            hint_text: 'Filter models…',
            can_focus: true,
        });
        popup.add_child(searchEntry);

        const listBox = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            style: 'spacing: 2px;',
        });
        const scroll = new St.ScrollView({
            style: 'max-height: 280px;',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            child: listBox,
        });
        popup.add_child(scroll);

        const renderItems = filterText => {
            listBox.destroy_all_children();
            const q = filterText.trim().toLowerCase();
            let shown = 0;
            for (const m of this._models) {
                const hay = `${m.model_id} ${m.display_name} ${m.group_name}`.toLowerCase();
                if (q && !hay.includes(q))
                    continue;
                if (shown >= 80)
                    break;
                shown++;

                const btn = new St.Button({style_class: 'aishot-popup-item', x_expand: true});
                if (m.model_id === this._activeModel)
                    btn.add_style_class_name('selected');

                const vb = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL});
                const prefix = m.is_recent ? '★ ' : '';
                vb.add_child(new St.Label({
                    text: `${prefix}${m.display_name}`,
                    style_class: 'aishot-popup-item-title',
                }));
                if (m.display_name !== m.model_id) {
                    vb.add_child(new St.Label({
                        text: m.model_id,
                        style_class: 'aishot-popup-item-sub',
                    }));
                }
                btn.set_child(vb);

                btn.connect('clicked', () => {
                    this._closePopup();
                    this._selectModel(m.model_id).catch(logError);
                });
                listBox.add_child(btn);
            }
            if (shown === 0) {
                listBox.add_child(new St.Label({
                    text: 'No matching models',
                    style_class: 'aishot-popup-item-sub',
                    style: 'padding: 10px;',
                }));
            }
        };

        renderItems('');
        searchEntry.clutter_text.connect('text-changed', () => renderItems(searchEntry.get_text()));

        this._showPopupAbove(this._modelBtn, popup, searchEntry);
    }

    async _selectModel(modelId) {
        const res = await this._dbus.setSelection(this._activeProvider, modelId);
        this._activeProvider = res.provider_id;
        this._activeModel = res.model_id;
        this._updateBarLabels();
    }

    async _writeTexturePng(texture, rect, scale, filePath) {
        const stream = Gio.MemoryOutputStream.new_resizable();
        const [x, y, w, h] = rect ?? [0, 0, -1, -1];
        await Shell.Screenshot.composite_to_stream(
            texture,
            x, y, w, h,
            scale,
            null, 0, 0, 1,
            stream
        );
        stream.close(null);
        const bytes = stream.steal_as_bytes();
        const file = Gio.File.new_for_path(filePath);
        await file.replace_contents_bytes_async(
            bytes,
            null,
            false,
            Gio.FileCreateFlags.REPLACE_DESTINATION,
            null
        );
    }

    _collectOpenWindows() {
        try {
            const focusWin = global.display.get_focus_window();
            const wins = global.display.get_tab_list(Meta.TabList.NORMAL, null) || [];
            return wins.map(w => {
                const r = w.get_frame_rect();
                return {
                    id: w.get_id(),
                    pid: w.get_pid(),
                    title: w.get_title() || '',
                    wm_class: w.get_wm_class() || '',
                    gtk_app_id: w.get_gtk_application_id() || '',
                    focused: w === focusWin,
                    minimized: Boolean(w.minimized),
                    rect: {x: r.x, y: r.y, w: r.width, h: r.height},
                };
            });
        } catch {
            return [];
        }
    }

    _findWindowAtPoint(windows, px, py) {
        for (const w of windows) {
            if (w.minimized || !w.rect)
                continue;
            const r = w.rect;
            if (px >= r.x && px <= r.x + r.w && py >= r.y && py <= r.y + r.h)
                return w;
        }
        return windows.find(w => w.focused) || windows[0] || null;
    }

    async _triggerAICapture() {
        const ui = this._ui;
        const stageContent = ui._stageScreenshot?.get_content();
        if (!stageContent)
            return;

        const stageTexture = stageContent.get_texture();
        const scale = ui._scale || 1;
        const captureId = GLib.uuid_string_random();
        const baseDir = GLib.build_filenamev([GLib.get_user_data_dir(), 'aishot', 'captures', captureId]);
        GLib.mkdir_with_parents(baseDir, 0o755);

        const fullPath = GLib.build_filenamev([baseDir, 'full.png']);
        const cropPath = GLib.build_filenamev([baseDir, 'crop.png']);

        let mode = 'area';
        let [gx, gy, gw, gh] = [0, 0, global.stage.width, global.stage.height];
        let cropTex = stageTexture;
        let cropScale = scale;
        let cropRect = null;
        let cropBox = {crop_x: gx, crop_y: gy, crop_w: gw, crop_h: gh};
        let isSingleClick = false;
        let clickX = 0;
        let clickY = 0;

        if (ui._selectionButton.checked) {
            mode = 'area';
            [gx, gy, gw, gh] = ui._areaSelector.getGeometry();
            isSingleClick = Boolean(this._lastReleaseMeta?.isSingleClick);
            clickX = this._lastReleaseMeta?.clickX ?? (gx + gw / 2);
            clickY = this._lastReleaseMeta?.clickY ?? (gy + gh / 2);

            let cx = gx;
            let cy = gy;
            let cw = gw;
            let ch = gh;
            if (isSingleClick) {
                // Expand click region to capture full word/line context around clicked point
                const sf = St.ThemeContext.get_for_stage(global.stage).scaleFactor;
                const padW = Math.round(190 * sf);
                const padH = Math.round(75 * sf);
                cx = Math.max(0, Math.round(clickX - padW));
                cy = Math.max(0, Math.round(clickY - padH));
                const maxX = Math.min(global.stage.width, Math.round(clickX + padW));
                const maxY = Math.min(global.stage.height, Math.round(clickY + padH));
                cw = Math.max(40, maxX - cx);
                ch = Math.max(40, maxY - cy);
            }
            cropRect = [
                Math.round(cx * scale),
                Math.round(cy * scale),
                Math.round(cw * scale),
                Math.round(ch * scale),
            ];
            cropBox = {crop_x: cx, crop_y: cy, crop_w: cw, crop_h: ch};
        } else if (ui._screenButton.checked) {
            mode = 'screen';
            const index = ui._screenSelectors.findIndex(s => s.checked);
            const mon = Main.layoutManager.monitors[index >= 0 ? index : Main.layoutManager.primaryIndex];
            gx = mon.x;
            gy = mon.y;
            gw = mon.width;
            gh = mon.height;
            cropRect = [
                Math.round(gx * scale),
                Math.round(gy * scale),
                Math.round(gw * scale),
                Math.round(gh * scale),
            ];
            cropBox = {crop_x: gx, crop_y: gy, crop_w: gw, crop_h: gh};
        } else if (ui._windowButton.checked) {
            mode = 'window';
            const win = ui._windowSelectors.flatMap(s => s.windows()).find(w => w.checked);
            if (!win || !win.windowContent)
                return;
            cropTex = win.windowContent.get_texture();
            cropScale = win.bufferScale || 1;
            cropRect = null;
            const [wx, wy] = win.get_transformed_position();
            const [ww, wh] = win.get_transformed_size();
            gx = Math.round(wx);
            gy = Math.round(wy);
            gw = Math.round(ww);
            gh = Math.round(wh);
            cropBox = {crop_x: gx, crop_y: gy, crop_w: gw, crop_h: gh};
        }

        // Write both full-screen and selected-area PNGs concurrently
        await Promise.all([
            this._writeTexturePng(stageTexture, null, scale, fullPath),
            this._writeTexturePng(cropTex, cropRect, cropScale, cropPath),
        ]);

        const windows = (this._windowsSnapshot && this._windowsSnapshot.length)
            ? this._windowsSnapshot
            : this._collectOpenWindows();
        const hitX = (mode === 'area' && this._lastReleaseMeta?.clickX)
            ? this._lastReleaseMeta.clickX
            : Math.round(gx + gw / 2);
        const hitY = (mode === 'area' && this._lastReleaseMeta?.clickY)
            ? this._lastReleaseMeta.clickY
            : Math.round(gy + gh / 2);
        const targetWin = this._findWindowAtPoint(windows, hitX, hitY);

        const selectionMeta = {
            mode,
            is_single_click: isSingleClick,
            x: Math.round(gx),
            y: Math.round(gy),
            w: Math.round(gw),
            h: Math.round(gh),
            click_x: Math.round(clickX),
            click_y: Math.round(clickY),
            stage_w: Math.round(global.stage.width),
            stage_h: Math.round(global.stage.height),
            scale,
            target_pid: targetWin ? targetWin.pid : 0,
            windows: windows.slice(0, 15),
            ...cropBox,
        };

        if (this._onSelectionCaptured)
            this._onSelectionCaptured(selectionMeta);

        ui.close(true);
        await this._dbus.triggerAIShot(fullPath, cropPath, selectionMeta);
    }
}
