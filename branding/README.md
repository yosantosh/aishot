# AIShot logo

White rounded tile with a blue capture viewfinder, a cursor pointing at the target, and an AI chat bubble with a sparkle: "point at anything on screen, get an AI answer".

Source artwork: `aishot-logo-source.png` (the original `Logo.png`, 1254 × 1254).

## Files

| File | Use |
|---|---|
| `aishot-icon-1024.png` | Master icon: tile cut out with transparent rounded corners and a soft shadow |
| `png/aishot-{16…1024}.png` | All app-icon sizes (launchers, dock, Alt+Tab, window icons, stores) |
| `aishot-icon-ios-1024.png` | Full-bleed square for iOS / Play Store (the platform applies its own mask) |
| `aishot-symbolic.svg` | One-colour glyph for top bars and toolbars (GNOME symbolic, macOS menu-bar template, Android notification) |
| `old/` | Previous logo, kept for reference |

## Colors

| Role | Hex (approx.) |
|---|---|
| Tile | `#FFFFFF` |
| Viewfinder, cursor | `#1E2A55` → `#2B6BF3` |
| Chat bubble | `#3B82F6` → `#1D4ED8` |
| Sparkle | `#FFFFFF` |

## Platform notes

- **Linux:** `scripts/install.sh` installs the PNG sizes into `~/.local/share/icons/hicolor` as `io.github.aishot.Daemon`.
- **Windows (.ico):** combine `png/aishot-16/32/48/256.png`.
- **macOS (.icns):** build from `png/aishot-1024.png` (already has transparent margins and rounded corners).
- **iOS:** use `aishot-icon-ios-1024.png` (no transparency, no rounded corners).
- **Android adaptive icon:** background layer = white; foreground layer = the artwork from the source, scaled to the central 66% safe zone.
- **Website:** `landing/public/favicon.png` (48 px), `logo.png` (256 px), `apple-touch-icon.png` (180 px).
- A vector (SVG) master can be traced from the source later; the current files are raster.
