//! AIShot dark palette tokens and GPUI Kit theme setup.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{hsla, px, rgb, App, Hsla};

use crate::visual_parser::Tone;

pub const BG_CANVAS: u32 = 0x1b1d24;
pub const BG_CARD: u32 = 0x242733;
pub const BG_DIAGRAM: u32 = 0x13151b;
pub const BG_ELEVATED: u32 = 0x2b2f3e;
pub const BORDER_SUBTLE: u32 = 0x353b4e;
pub const TEXT_PRIMARY: u32 = 0xeef1f7;
pub const TEXT_MUTED: u32 = 0x9aa4bd;

pub const ACCENT_BLUE: u32 = 0x6ea8fe;
pub const ACCENT_GREEN: u32 = 0x57e389;
pub const ACCENT_AMBER: u32 = 0xf9f06b;
pub const ACCENT_RED: u32 = 0xff7b72;

pub fn apply_aishot_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(10.0);
        theme.background = rgb(BG_CANVAS).into();
        theme.foreground = rgb(TEXT_PRIMARY).into();
        theme.muted_foreground = rgb(TEXT_MUTED).into();
        theme.border = rgb(BORDER_SUBTLE).into();
        theme.primary = rgb(ACCENT_BLUE).into();
    });
}

pub fn tone_accent(tone: Tone) -> Hsla {
    match tone {
        Tone::Blue => rgb(ACCENT_BLUE).into(),
        Tone::Green => rgb(ACCENT_GREEN).into(),
        Tone::Amber => rgb(ACCENT_AMBER).into(),
        Tone::Red => rgb(ACCENT_RED).into(),
    }
}

pub fn tone_tint(tone: Tone) -> Hsla {
    match tone {
        Tone::Blue => hsla(216.0 / 360.0, 0.98, 0.71, 0.12),
        Tone::Green => hsla(142.0 / 360.0, 0.72, 0.62, 0.12),
        Tone::Amber => hsla(54.0 / 360.0, 0.92, 0.70, 0.12),
        Tone::Red => hsla(4.0 / 360.0, 1.0, 0.72, 0.12),
    }
}
