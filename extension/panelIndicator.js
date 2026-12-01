import Clutter from 'gi://Clutter';
import GObject from 'gi://GObject';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

// Top-bar button: left click opens the quick-ask popup; right click shows a small menu.
export const AIShotIndicator = GObject.registerClass(
class AIShotIndicator extends PanelMenu.Button {
    _init(extension, actions) {
        super._init(0.5, 'AIShot', false);
        this._actions = actions;

        const icon = new St.Icon({
            gicon: new Gio.FileIcon({
                file: Gio.File.new_for_path(
                    GLib.build_filenamev([extension.path, 'icons', 'aishot-ai-symbolic.svg'])
                ),
            }),
            style_class: 'system-status-icon',
        });
        this.add_child(icon);

        const add = (label, cb) => {
            const item = new PopupMenu.PopupMenuItem(label);
            item.connect('activate', cb);
            this.menu.addMenuItem(item);
        };
        add('Ask AIShot  (Ctrl+Alt+I)', () => this._actions.quickAsk());
        add('AI Screenshot  (Super+Shift+A)', () => this._actions.aiShot());
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        add('History', () => this._actions.history());
        add('Settings', () => this._actions.settings());

        // Left click opens quick-ask, right/middle click opens the menu. GNOME 50 drives the
        // PanelMenu.Button menu from a ClickGesture; older versions from the 'event' signal.
        if (this._clickGesture) {
            this._clickGesture.set_recognize_on_press(false);
            this._clickGesture.connect('recognize', gesture => {
                if (gesture.get_button() === Clutter.BUTTON_PRIMARY) {
                    // The built-in handler (connected first) already toggled the menu; undo it
                    this.menu.close();
                    this._actions.quickAsk();
                }
            });
        } else {
            this.connect('button-press-event', (_a, ev) => {
                if (ev.get_button() === Clutter.BUTTON_PRIMARY) {
                    this._actions.quickAsk();
                    return Clutter.EVENT_STOP;
                }
                this.menu.toggle();
                return Clutter.EVENT_STOP;
            });
        }
    }
});
