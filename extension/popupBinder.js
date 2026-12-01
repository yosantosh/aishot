import GLib from 'gi://GLib';

// Binds each AIShot popup to the app window it was opened on:
// - shown only while that app window (or the popup itself) is in front
// - hidden when the app window is minimized, covered by another app, or on another workspace
// - follows the app window when it moves
// - closed when the app window closes
export class PopupBinder {
    constructor() {
        this._bindings = new Map(); // popup MetaWindow -> binding
        this._pending = new Map(); // popup title -> owner info that arrived before the popup mapped
        this._popupsByTitle = new Map();
        this._focusId = global.display.connect('notify::focus-window', () => this._syncAll());
        this._wsId = global.workspace_manager.connect('active-workspace-changed', () => this._syncAll());
    }

    destroy() {
        global.display.disconnect(this._focusId);
        global.workspace_manager.disconnect(this._wsId);
        for (const popup of [...this._bindings.keys()])
            this._unbind(popup, false);
        this._pending.clear();
        this._popupsByTitle.clear();
    }

    // Called for every AIShot popup MetaWindow as soon as it is managed.
    trackPopup(title, popup) {
        this._popupsByTitle.set(title, popup);
        popup.connect('unmanaged', () => {
            this._popupsByTitle.delete(title);
            this._unbind(popup, false);
        });
        const owner = this._pending.get(title);
        if (owner) {
            this._pending.delete(title);
            this._bind(popup, owner);
        }
    }

    // D-Bus PopupOwner signal from the daemon.
    setOwner(title, ownerId, ownerPid, ownerTitle) {
        const info = {ownerId, ownerPid, ownerTitle};
        const popup = this._popupsByTitle.get(title);
        if (popup)
            this._bind(popup, info);
        else
            this._pending.set(title, info);
    }

    isBound(popup) {
        return this._bindings.has(popup);
    }

    _findOwner({ownerId, ownerPid, ownerTitle}) {
        const wins = global.display.list_all_windows();
        if (ownerId) {
            const byId = wins.find(w => w.get_id() === ownerId);
            if (byId)
                return byId;
        }
        if (ownerPid) {
            const same = wins.filter(w => w.get_pid() === ownerPid);
            return same.find(w => (w.get_title() || '') === ownerTitle) || same[0] || null;
        }
        return null;
    }

    _bind(popup, info) {
        const owner = this._findOwner(info);
        if (!owner || owner === popup)
            return;
        this._unbind(popup, false);

        const ownerRect = owner.get_frame_rect();
        const popRect = popup.get_frame_rect();
        const binding = {
            owner,
            offsetX: popRect.x - ownerRect.x,
            offsetY: popRect.y - ownerRect.y,
            hidden: false,
            moving: false,
            ids: [],
            popupIds: [],
        };
        binding.ids.push(owner.connect('unmanaged', () => {
            // App window closed: its AIShot popup goes too (the chat stays in History)
            this._unbind(popup, false);
            try {
                popup.delete(global.get_current_time());
            } catch {
                // ignore
            }
        }));
        binding.ids.push(owner.connect('notify::minimized', () => this._sync(popup)));
        binding.ids.push(owner.connect('workspace-changed', () => this._sync(popup)));
        binding.ids.push(owner.connect('position-changed', () => this._follow(popup)));
        // Remember a new offset when the user drags the popup itself
        binding.popupIds.push(popup.connect('position-changed', () => {
            if (binding.moving)
                return;
            const o = owner.get_frame_rect();
            const p = popup.get_frame_rect();
            binding.offsetX = p.x - o.x;
            binding.offsetY = p.y - o.y;
        }));
        this._bindings.set(popup, binding);
        this._sync(popup);
    }

    _unbind(popup, restore = true) {
        const b = this._bindings.get(popup);
        if (!b)
            return;
        for (const id of b.ids) {
            try {
                b.owner.disconnect(id);
            } catch {
                // ignore
            }
        }
        for (const id of b.popupIds) {
            try {
                popup.disconnect(id);
            } catch {
                // ignore
            }
        }
        this._bindings.delete(popup);
        if (restore && b.hidden)
            this._show(popup, b);
    }

    _follow(popup) {
        const b = this._bindings.get(popup);
        if (!b || b.hidden)
            return;
        const o = b.owner.get_frame_rect();
        b.moving = true;
        try {
            popup.move_frame(false, o.x + b.offsetX, o.y + b.offsetY);
        } catch {
            // ignore
        } finally {
            b.moving = false;
        }
    }

    _syncAll() {
        for (const popup of this._bindings.keys())
            this._sync(popup);
    }

    // Visible only while its owner is usable and in front (or while the popup itself has focus).
    _sync(popup) {
        const b = this._bindings.get(popup);
        if (!b)
            return;
        const focus = global.display.get_focus_window();
        const activeWs = global.workspace_manager.get_active_workspace();
        const ownerOnWs = b.owner.is_on_all_workspaces() || b.owner.get_workspace() === activeWs;
        const ownerFront = focus === b.owner || focus === popup ||
            (focus && focus.get_transient_for && focus.get_transient_for() === b.owner);
        // Keep visible while another AIShot window (settings/history/another popup) has focus
        const focusIsAIShot = focus && (focus.get_gtk_application_id() === 'io.github.aishot.Daemon');
        const show = !b.owner.minimized && ownerOnWs && (ownerFront || (focusIsAIShot && !b.hidden));
        if (show && b.hidden)
            this._show(popup, b);
        else if (!show && !b.hidden)
            this._hide(popup, b);
    }

    _hide(popup, b) {
        b.hidden = true;
        const actor = popup.get_compositor_private();
        if (actor)
            actor.hide();
        // Keep it out of Alt+Tab / overview while hidden
        try {
            popup.minimize();
        } catch {
            // ignore
        }
    }

    _show(popup, b) {
        b.hidden = false;
        try {
            popup.unminimize();
        } catch {
            // ignore
        }
        const actor = popup.get_compositor_private();
        if (actor)
            actor.show();
        this._follow(popup);
        GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            try {
                if (!b.hidden)
                    popup.raise();
            } catch {
                // ignore
            }
            return GLib.SOURCE_REMOVE;
        });
    }
}

