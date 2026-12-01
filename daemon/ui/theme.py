"""Shared GTK4/Libadwaita CSS styling for AIShot floating windows."""

from __future__ import annotations

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gtk


_CSS = """
.aishot-popup-window {
    background-color: #1b1d24;
    color: #eef1f7;
    border-radius: 16px;
    border: 1px solid rgba(255, 255, 255, 0.16);
}

.aishot-popup-header {
    padding: 6px 10px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.09);
    background-color: #22252f;
    border-top-left-radius: 16px;
    border-top-right-radius: 16px;
}

.aishot-popup-header button.flat {
    min-width: 26px;
    min-height: 26px;
    padding: 2px 4px;
}

.aishot-popup-header menubutton.aishot-badge > button {
    min-height: 24px;
    padding: 2px 8px;
}

.aishot-badge {
    font-size: 11px;
    font-weight: 600;
    padding: 3px 9px;
    border-radius: 999px;
    background-color: alpha(@accent_bg_color, 0.22);
    color: #99c1f1;
}

.aishot-chip {
    font-size: 10.5px;
    font-weight: 600;
    padding: 0px 8px;
    min-height: 19px;
    border-radius: 999px;
    background-color: rgba(255, 255, 255, 0.08);
    color: #eef1f7;
}

.aishot-prompt-entry {
    min-height: 26px;
    padding: 0 8px;
    font-size: 12.5px;
    border-radius: 8px;
}

.aishot-prompt-entry > text {
    min-height: 24px;
}

.aishot-send-btn {
    min-width: 26px;
    min-height: 26px;
    padding: 0 4px;
    border-radius: 8px;
}

.aishot-owner-label {
    font-size: 10px;
    color: rgba(238, 241, 247, 0.42);
    padding: 0 6px;
}

.aishot-ctx-badge {
    font-size: 10.5px;
    min-height: 18px;
    padding: 0 6px;
    border-radius: 6px;
    color: rgba(238, 241, 247, 0.62);
}

.aishot-ctx-badge:hover {
    color: #eef1f7;
    background-color: rgba(255, 92, 92, 0.16);
}

.aishot-chip-flow,
.aishot-chip-flow > flowboxchild {
    padding: 0;
    margin: 0;
    background: none;
    min-height: 0;
}

.aishot-chip:hover {
    background-color: alpha(@accent_bg_color, 0.28);
}

.aishot-context-strip {
    padding: 6px 12px;
    background-color: #20232c;
    border-bottom: 1px solid rgba(255, 255, 255, 0.08);
}

.aishot-thumb-frame {
    border-radius: 8px;
    border: 1px solid alpha(@window_fg_color, 0.14);
    background-color: #111216;
}

.aishot-h1 {
    font-size: 17px;
    font-weight: 800;
    margin-top: 6px;
    margin-bottom: 2px;
}

.aishot-h2 {
    font-size: 15px;
    font-weight: 700;
    margin-top: 5px;
    margin-bottom: 2px;
}

.aishot-h3 {
    font-size: 13.5px;
    font-weight: 700;
    margin-top: 4px;
    margin-bottom: 1px;
}

.aishot-body {
    font-size: 13.2px;
    line-height: 1.45;
}

.aishot-quote {
    border-left: 3px solid @accent_color;
    padding-left: 10px;
    opacity: 0.88;
}

.aishot-code-card {
    border-radius: 10px;
    border: 1px solid alpha(@window_fg_color, 0.12);
    background-color: #16181e;
}

.aishot-code-header {
    padding: 4px 10px;
    background-color: rgba(255, 255, 255, 0.05);
    border-bottom: 1px solid rgba(255, 255, 255, 0.08);
    border-top-left-radius: 10px;
    border-top-right-radius: 10px;
    font-size: 11px;
    color: rgba(255, 255, 255, 0.7);
}

.aishot-code-view {
    font-family: monospace;
    font-size: 12px;
    background-color: transparent;
    color: #e6edf3;
    padding: 8px 10px;
}

.aishot-table {
    border-radius: 8px;
    border: 1px solid alpha(@window_fg_color, 0.14);
}

.aishot-table-head {
    font-weight: 700;
    background-color: alpha(@window_fg_color, 0.08);
    padding: 5px 8px;
}

.aishot-table-cell {
    padding: 4px 8px;
    border-top: 1px solid alpha(@window_fg_color, 0.07);
}

.aishot-user-bubble {
    background-color: alpha(@accent_bg_color, 0.16);
    border: 1px solid alpha(@accent_bg_color, 0.28);
    border-radius: 12px;
    padding: 7px 11px;
    font-size: 12.5px;
}

.aishot-footer {
    padding: 5px 7px;
    border-top: 1px solid rgba(255, 255, 255, 0.09);
    background-color: #22252f;
    border-bottom-left-radius: 16px;
    border-bottom-right-radius: 16px;
}

.aishot-top-grab {
    min-height: 5px;
    padding-top: 3px;
    padding-bottom: 0px;
    background-color: #1b1d24;
    border-top-left-radius: 16px;
    border-top-right-radius: 16px;
}

.aishot-top-grab-pill {
    min-width: 30px;
    min-height: 3px;
    border-radius: 999px;
    background-color: rgba(255, 255, 255, 0.16);
}

.aishot-chrome-toggle {
    min-width: 24px;
    min-height: 24px;
    padding: 0 3px;
    border-radius: 8px;
    color: rgba(238, 241, 247, 0.72);
}

.aishot-chrome-toggle:hover,
.aishot-chrome-toggle:checked {
    background-color: rgba(255, 255, 255, 0.10);
    color: #eef1f7;
}

.aishot-error-box {
    background-color: alpha(@error_bg_color, 0.16);
    border: 1px solid alpha(@error_color, 0.4);
    border-radius: 10px;
    padding: 8px 12px;
}

.aishot-status-ok {
    color: @success_color;
    font-weight: 600;
    font-size: 11.5px;
}

.aishot-status-warn {
    color: @warning_color;
    font-weight: 600;
    font-size: 11.5px;
}
"""

_INSTALLED = False


def install_css() -> None:
    global _INSTALLED
    if _INSTALLED:
        return
    display = Gdk.Display.get_default()
    if not display:
        return
    provider = Gtk.CssProvider()
    provider.load_from_string(_CSS)
    Gtk.StyleContext.add_provider_for_display(
        display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    )
    _INSTALLED = True
