import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const BUS_NAME = 'io.github.aishot.Daemon';
const OBJECT_PATH = '/io/github/aishot/Daemon';
const IFACE_NAME = 'io.github.aishot.Daemon';

Gio._promisify(Gio.DBusConnection.prototype, 'call', 'call_finish');

export class AIShotDBusClient {
    constructor(extensionPath) {
        this._extensionPath = extensionPath;
        this._signalSubs = [];
    }

    async _call(method, argTypes, args, replyType, timeoutMs = 10000) {
        const params = argTypes ? new GLib.Variant(`(${argTypes})`, args) : null;
        try {
            const res = await Gio.DBus.session.call(
                BUS_NAME,
                OBJECT_PATH,
                IFACE_NAME,
                method,
                params,
                new GLib.VariantType(replyType),
                Gio.DBusCallFlags.NONE,
                timeoutMs,
                null
            );
            return res.deepUnpack();
        } catch (err) {
            const msg = `${err?.message ?? err}`;
            if (msg.includes('ServiceUnknown') || msg.includes('NameHasNoOwner')) {
                await this._spawnDaemonFallback();
                const res = await Gio.DBus.session.call(
                    BUS_NAME,
                    OBJECT_PATH,
                    IFACE_NAME,
                    method,
                    params,
                    new GLib.VariantType(replyType),
                    Gio.DBusCallFlags.NONE,
                    timeoutMs,
                    null
                );
                return res.deepUnpack();
            }
            throw err;
        }
    }

    async _spawnDaemonFallback() {
        const candidates = [
            GLib.build_filenamev([this._extensionPath, '..', 'daemon', 'aishot_daemon.py']),
            GLib.build_filenamev([GLib.get_home_dir(), '.local', 'share', 'aishot', 'daemon', 'aishot_daemon.py']),
        ];
        const scriptPath = candidates.find(p => GLib.file_test(p, GLib.FileTest.EXISTS));
        if (!scriptPath)
            throw new Error('AIShot daemon script not found');

        const proc = Gio.Subprocess.new(
            ['/usr/bin/python3', scriptPath, '--daemon'],
            Gio.SubprocessFlags.NONE
        );
        void proc;

        // Wait briefly for bus registration
        for (let i = 0; i < 25; i++) {
            await new Promise(r => GLib.timeout_add(GLib.PRIORITY_DEFAULT, 80, () => {
                r();
                return GLib.SOURCE_REMOVE;
            }));
            try {
                await Gio.DBus.session.call(
                    BUS_NAME,
                    OBJECT_PATH,
                    IFACE_NAME,
                    'Ping',
                    null,
                    new GLib.VariantType('(s)'),
                    Gio.DBusCallFlags.NO_AUTO_START,
                    1000,
                    null
                );
                return;
            } catch {
                // Keep waiting
            }
        }
    }

    async getState() {
        const [raw] = await this._call('GetState', null, null, '(s)', 4000);
        return JSON.parse(raw);
    }

    async getProviders() {
        const [raw] = await this._call('GetProviders', null, null, '(s)', 4000);
        return JSON.parse(raw);
    }

    async getModels(providerId, forceRefresh = false) {
        const [raw] = await this._call('GetModels', 'sb', [providerId, forceRefresh], '(s)', 20000);
        return JSON.parse(raw);
    }

    async setSelection(providerId, modelId) {
        const [raw] = await this._call('SetSelection', 'ss', [providerId, modelId], '(s)', 4000);
        return JSON.parse(raw);
    }

    async triggerAIShot(fullPath, cropPath, selectionObj) {
        const [raw] = await this._call(
            'TriggerAIShot',
            'sss',
            [fullPath, cropPath, JSON.stringify(selectionObj)],
            '(s)',
            8000
        );
        return JSON.parse(raw);
    }

    prewarmContext(windowsList) {
        try {
            Gio.DBus.session.call(
                BUS_NAME,
                OBJECT_PATH,
                IFACE_NAME,
                'PrewarmContext',
                new GLib.Variant('(s)', [JSON.stringify(windowsList)]),
                new GLib.VariantType('(b)'),
                Gio.DBusCallFlags.NO_AUTO_START,
                1500,
                null,
                null
            );
        } catch {
            // Fire-and-forget optimization; never block UI
        }
    }

    async triggerTextSelection(text, meta) {
        const [raw] = await this._call(
            'TriggerTextSelection',
            'ss',
            [text, JSON.stringify(meta)],
            '(s)',
            8000
        );
        return JSON.parse(raw);
    }

    prewarmSelection(windowInfo) {
        try {
            Gio.DBus.session.call(
                BUS_NAME,
                OBJECT_PATH,
                IFACE_NAME,
                'PrewarmSelection',
                new GLib.Variant('(s)', [JSON.stringify(windowInfo || {})]),
                new GLib.VariantType('(b)'),
                Gio.DBusCallFlags.NO_AUTO_START,
                1500,
                null,
                null
            );
        } catch {
            // Fire-and-forget optimization; never block UI
        }
    }

    async openQuickAsk(meta = {}) {
        const [ok] = await this._call('OpenQuickAskWithContext', 's', [JSON.stringify(meta)], '(b)', 4000);
        return ok;
    }

    async openHistory() {
        const [ok] = await this._call('OpenHistory', null, null, '(b)', 4000);
        return ok;
    }

    async openSettings() {
        const [ok] = await this._call('OpenSettings', null, null, '(b)', 4000);
        return ok;
    }

    subscribeSignal(signalName, callback) {
        const id = Gio.DBus.session.signal_subscribe(
            BUS_NAME,
            IFACE_NAME,
            signalName,
            OBJECT_PATH,
            null,
            Gio.DBusSignalFlags.NONE,
            (_conn, _sender, _path, _iface, _sig, params) => {
                callback(...params.deepUnpack());
            }
        );
        this._signalSubs.push(id);
        return id;
    }

    destroy() {
        for (const id of this._signalSubs)
            Gio.DBus.session.signal_unsubscribe(id);
        this._signalSubs = [];
    }
}
