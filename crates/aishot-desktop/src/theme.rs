//! AIShot design tokens: OLED black canvas, white text, layered liquid glass, motion.
//! Rules and reasons: `.agents/skills/aishot-design-system/SKILL.md`.

use std::time::Duration;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    hsla, linear_color_stop, linear_gradient, point, px, rgb, App, BoxShadow, Hsla, Styled,
};

use crate::visual_parser::Tone;

pub const BG_CANVAS: u32 = 0x000000;
pub const BG_CARD: u32 = 0x0c0c0e;
pub const BG_ELEVATED: u32 = 0x141417;
pub const BG_DIAGRAM: u32 = 0x050506;
pub const BORDER_SUBTLE: u32 = 0x232327;
pub const TEXT_PRIMARY: u32 = 0xffffff;
pub const TEXT_MUTED: u32 = 0xa1a1aa;
/// Text on white primary buttons.
pub const TEXT_ON_PRIMARY: u32 = 0x000000;

pub const ACCENT_BLUE: u32 = 0x6ea8fe;
pub const ACCENT_GREEN: u32 = 0x4ade80;
pub const ACCENT_AMBER: u32 = 0xfbbf24;
pub const ACCENT_RED: u32 = 0xf87171;
/// Formulas, formula cards.
pub const ACCENT_PURPLE: u32 = 0xc4b5fd;
/// Examples, analogies.
pub const ACCENT_TEAL: u32 = 0x5eead4;
/// Typeset math glyphs: a soft white so formulas read as part of the text.
pub const MATH_INK: u32 = 0xf4f4f5;

pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 16.0;

/// Chip appear, hover, dismiss (used from Phase 8).
#[allow(dead_code)]
pub const MOTION_FAST: Duration = Duration::from_millis(120);
pub const MOTION_NORMAL: Duration = Duration::from_millis(180);
/// Answer window grow (used from Phase 18).
#[allow(dead_code)]
pub const MOTION_SLOW: Duration = Duration::from_millis(280);

pub fn apply_aishot_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(RADIUS_SM);
        theme.radius_lg = px(RADIUS_MD);
        theme.window_radius = px(RADIUS_LG);
        theme.background = rgb(BG_CANVAS).into();
        theme.foreground = rgb(TEXT_PRIMARY).into();
        theme.muted = rgb(BG_ELEVATED).into();
        theme.muted_foreground = rgb(TEXT_MUTED).into();
        theme.border = rgb(BORDER_SUBTLE).into();
        theme.popover = rgb(BG_CARD).into();
        theme.popover_foreground = rgb(TEXT_PRIMARY).into();
        theme.primary = rgb(TEXT_PRIMARY).into();
        theme.primary_hover = hsla(0.0, 0.0, 0.88, 1.0);
        theme.primary_active = hsla(0.0, 0.0, 0.78, 1.0);
        theme.primary_foreground = rgb(TEXT_ON_PRIMARY).into();
        theme.secondary = rgb(BG_ELEVATED).into();
        theme.secondary_hover = hsla(0.0, 0.0, 1.0, 0.10);
        theme.secondary_foreground = rgb(TEXT_PRIMARY).into();
        theme.accent = hsla(0.0, 0.0, 1.0, 0.08);
        theme.accent_foreground = rgb(TEXT_PRIMARY).into();
        theme.input = rgb(BORDER_SUBTLE).into();
        theme.ring = hsla(0.0, 0.0, 1.0, 0.55);
        theme.selection = hsla(216.0 / 360.0, 0.98, 0.71, 0.35);
        theme.danger = rgb(ACCENT_RED).into();
        theme.success = rgb(ACCENT_GREEN).into();
        theme.warning = rgb(ACCENT_AMBER).into();
        theme.info = rgb(ACCENT_BLUE).into();
    });
}

/// Layered glass variants. GPUI cannot refract the backdrop, so glass is tint + sheen + rim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glass {
    /// Root of a window opened with `WindowBackgroundAppearance::Blurred`; the OS blurs the
    /// desktop behind it and this tint keeps white text readable over any wallpaper.
    Window,
    /// Panel over our own image content (capture overlay toolbar), no OS blur available.
    Floating,
    /// Grouped content on the black canvas.
    Card,
}

impl Glass {
    /// Body fill as (top, bottom) colors of a vertical gradient.
    pub fn fill(self) -> (Hsla, Hsla) {
        match self {
            Self::Window => (hsla(0.0, 0.0, 0.0, 0.70), hsla(0.0, 0.0, 0.0, 0.76)),
            Self::Floating => (hsla(0.0, 0.0, 0.06, 0.78), hsla(0.0, 0.0, 0.02, 0.70)),
            Self::Card => (hsla(0.0, 0.0, 1.0, 0.05), hsla(0.0, 0.0, 1.0, 0.02)),
        }
    }

    /// Hairline rim.
    pub fn border(self) -> Hsla {
        match self {
            Self::Window | Self::Floating => hsla(0.0, 0.0, 1.0, 0.14),
            Self::Card => hsla(0.0, 0.0, 1.0, 0.10),
        }
    }

    pub fn radius(self) -> f32 {
        match self {
            Self::Window | Self::Floating => RADIUS_LG,
            Self::Card => RADIUS_MD,
        }
    }

    /// Top inner highlight (the rim light) plus a lift shadow for floating surfaces.
    pub fn shadows(self) -> Vec<BoxShadow> {
        let rim = BoxShadow {
            color: hsla(0.0, 0.0, 1.0, if self == Self::Card { 0.06 } else { 0.12 }),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        };
        match self {
            Self::Card => vec![rim],
            Self::Window | Self::Floating => vec![
                rim,
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, 0.55),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(32.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
            ],
        }
    }
}

/// `.glass(Glass::…)` on any styled element.
pub trait GlassExt: Styled + Sized {
    fn glass(self, glass: Glass) -> Self {
        let (top, bottom) = glass.fill();
        self.bg(linear_gradient(
            180.0,
            linear_color_stop(top, 0.0),
            linear_color_stop(bottom, 1.0),
        ))
        .border_1()
        .border_color(glass.border())
        .rounded(px(glass.radius()))
        .shadow(glass.shadows())
    }
}

impl<T: Styled> GlassExt for T {}

pub fn tone_accent(tone: Tone) -> Hsla {
    match tone {
        Tone::Blue => rgb(ACCENT_BLUE).into(),
        Tone::Green => rgb(ACCENT_GREEN).into(),
        Tone::Amber => rgb(ACCENT_AMBER).into(),
        Tone::Red => rgb(ACCENT_RED).into(),
        Tone::Purple => rgb(ACCENT_PURPLE).into(),
        Tone::Teal => rgb(ACCENT_TEAL).into(),
    }
}

pub fn tone_tint(tone: Tone) -> Hsla {
    match tone {
        Tone::Blue => hsla(216.0 / 360.0, 0.98, 0.71, 0.10),
        Tone::Green => hsla(142.0 / 360.0, 0.69, 0.58, 0.10),
        Tone::Amber => hsla(43.0 / 360.0, 0.96, 0.56, 0.10),
        Tone::Red => hsla(0.0, 0.91, 0.71, 0.10),
        Tone::Purple => hsla(252.0 / 360.0, 0.95, 0.85, 0.10),
        Tone::Teal => hsla(171.0 / 360.0, 0.77, 0.64, 0.10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance of an opaque sRGB color.
    fn luminance(c: u32) -> f32 {
        let ch = |v: u32| {
            let s = v as f32 / 255.0;
            if s <= 0.039_28 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch((c >> 16) & 0xff) + 0.7152 * ch((c >> 8) & 0xff) + 0.0722 * ch(c & 0xff)
    }

    fn contrast(a: u32, b: u32) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn text_contrast_meets_wcag_aa_on_every_opaque_surface() {
        for bg in [BG_CANVAS, BG_CARD, BG_ELEVATED, BG_DIAGRAM] {
            assert!(contrast(TEXT_PRIMARY, bg) >= 4.5);
            assert!(contrast(TEXT_MUTED, bg) >= 4.5);
        }
        assert!(contrast(TEXT_ON_PRIMARY, TEXT_PRIMARY) >= 4.5);
    }

    #[test]
    fn window_glass_keeps_white_text_readable_over_a_white_wallpaper() {
        // Worst case: the blurred desktop behind the window is pure white.
        let (top, _) = Glass::Window.fill();
        let behind = 1.0f32;
        let composite = top.l * top.a + behind * (1.0 - top.a);
        let level = (composite * 255.0).round() as u32;
        let gray = (level << 16) | (level << 8) | level;
        assert!(
            contrast(TEXT_PRIMARY, gray) >= 4.5,
            "contrast over white = {}",
            contrast(TEXT_PRIMARY, gray)
        );
    }

    #[test]
    fn accents_are_readable_on_black() {
        for accent in [
            ACCENT_BLUE,
            ACCENT_GREEN,
            ACCENT_AMBER,
            ACCENT_RED,
            ACCENT_PURPLE,
            ACCENT_TEAL,
            MATH_INK,
        ] {
            assert!(contrast(accent, BG_CANVAS) >= 4.5);
        }
    }
}
