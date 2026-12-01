#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EXT_SRC="$ROOT_DIR/extension"
DAEMON_SCRIPT="$ROOT_DIR/daemon/aishot_daemon.py"

EXT_UUID="aishot@local"
EXT_DEST="$HOME/.local/share/gnome-shell/extensions/$EXT_UUID"
DBUS_DIR="$HOME/.local/share/dbus-1/services"
APP_DIR="$HOME/.local/share/applications"

echo "[1/5] Checking dependencies & compiling GSettings schema..."
if ! /usr/bin/python3 -c "import gi; gi.require_version('WebKit', '6.0')" 2>/dev/null; then
    echo "Warning: gir1.2-webkit-6.0 not installed; falling back to Markdown renderer. Install with: sudo apt-get install -y gir1.2-webkit-6.0"
fi
glib-compile-schemas --strict "$EXT_SRC/schemas"

echo "[2/5] Linking GNOME Shell extension -> $EXT_DEST"
mkdir -p "$(dirname "$EXT_DEST")"
ln -sfn "$EXT_SRC" "$EXT_DEST"

echo "[3/5] Installing D-Bus service -> $DBUS_DIR/io.github.aishot.Daemon.service"
mkdir -p "$DBUS_DIR"
chmod +x "$DAEMON_SCRIPT"
cat > "$DBUS_DIR/io.github.aishot.Daemon.service" <<EOF
[D-BUS Service]
Name=io.github.aishot.Daemon
Exec=/usr/bin/python3 $DAEMON_SCRIPT --gapplication-service
EOF

echo "[4/5] Installing app icon + desktop entry -> $APP_DIR/io.github.aishot.Daemon.desktop"
ICON_DIR="$HOME/.local/share/icons/hicolor"
mkdir -p "$ICON_DIR/scalable/apps" "$ICON_DIR/symbolic/apps"
# Raster logo: remove the old vector icon so the PNG sizes are used
rm -f "$ICON_DIR/scalable/apps/io.github.aishot.Daemon.svg"
cp "$ROOT_DIR/branding/aishot-symbolic.svg" "$ICON_DIR/symbolic/apps/io.github.aishot.Daemon-symbolic.svg"
for s in 16 32 48 64 128 256 512 1024; do
    if [ -f "$ROOT_DIR/branding/png/aishot-$s.png" ]; then
        mkdir -p "$ICON_DIR/${s}x${s}/apps"
        cp "$ROOT_DIR/branding/png/aishot-$s.png" "$ICON_DIR/${s}x${s}/apps/io.github.aishot.Daemon.png"
    fi
done
gtk-update-icon-cache -f -t "$ICON_DIR" >/dev/null 2>&1 || true
mkdir -p "$APP_DIR"
cat > "$APP_DIR/io.github.aishot.Daemon.desktop" <<EOF
[Desktop Entry]
Name=AIShot History
Comment=Quick on-screen AI screenshot history and provider settings
Exec=/usr/bin/python3 $DAEMON_SCRIPT
Icon=io.github.aishot.Daemon
Terminal=false
Type=Application
Categories=Utility;Graphics;
StartupNotify=false
EOF

echo "[4b] Registering browser page-context native host (Chrome / Chromium / Brave / Edge / Vivaldi)"
BROWSER_DIR="$ROOT_DIR/browser"
NATIVE_HOST="$BROWSER_DIR/native_host.py"
WEB_EXT_ID="efhhnehfdnoljoagkeeepfndilllkgkl"
chmod +x "$NATIVE_HOST"
for cfg in \
    "$HOME/.config/google-chrome" \
    "$HOME/.config/chromium" \
    "$HOME/.config/BraveSoftware/Brave-Browser" \
    "$HOME/.config/microsoft-edge" \
    "$HOME/.config/vivaldi"; do
    if [ -d "$cfg" ]; then
        mkdir -p "$cfg/NativeMessagingHosts"
        cat > "$cfg/NativeMessagingHosts/io.github.aishot.webcontext.json" <<EOF
{
  "name": "io.github.aishot.webcontext",
  "description": "AIShot page context relay",
  "path": "$NATIVE_HOST",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$WEB_EXT_ID/"]
}
EOF
    fi
done

echo "[5/5] Enabling extension $EXT_UUID..."
if command -v gnome-extensions >/dev/null 2>&1; then
    gnome-extensions enable "$EXT_UUID" 2>/dev/null || true
fi
# Ensure extension UUID is persisted in org.gnome.shell enabled-extensions even before next login
if command -v gsettings >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
    CUR_EXTS="$(gsettings get org.gnome.shell enabled-extensions 2>/dev/null || echo '[]')"
    NEW_EXTS="$(/usr/bin/python3 -c "
import ast, sys
raw = sys.argv[1].strip()
if raw.startswith('@as '): raw = '[]'
lst = ast.literal_eval(raw)
if '$EXT_UUID' not in lst:
    lst.append('$EXT_UUID')
print(str(lst))
" "$CUR_EXTS" 2>/dev/null || true)"
    if [ -n "$NEW_EXTS" ]; then
        gsettings set org.gnome.shell enabled-extensions "$NEW_EXTS" || true
    fi
fi

# Start daemon warm in background if dbus session is available
if command -v gdbus >/dev/null 2>&1 && [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    gdbus call --session \
        --dest io.github.aishot.Daemon \
        --object-path /io/github/aishot/Daemon \
        --method io.github.aishot.Daemon.Ping >/dev/null 2>&1 || true
fi

echo "Browser page context: open chrome://extensions, enable Developer mode, click 'Load unpacked' and pick $BROWSER_DIR"
echo "Done! Note: on Wayland, log out and back in once if GNOME Shell hasn't discovered the new extension directory yet."
