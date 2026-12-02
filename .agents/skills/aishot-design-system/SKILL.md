---
name: aishot-design-system
description: >-
  AIShot's visual design system: OLED black canvas, white text, liquid glass surfaces, and
  motion rules for every AIShot surface (Ask AI chip, answer popup, capture overlay toolbar,
  main window). Use whenever you design, style, animate, or review any AIShot GPUI UI, pick
  colors, add a translucent or blurred surface, add an animation, or touch
  crates/aishot-desktop/src/theme.rs. Pairs with liquid-glass and motion-design (vendored from
  GitHub), gpui-kit-design-guides (general rules), and aishot-gpui-ui (architecture).
---

This skill applies the vendored skills to AIShot's GPUI stack. Read them for the reasoning:
- `liquid-glass` (xenitV1/liquid-glass-skill): glass belongs to floating chrome, never to reading content; regular vs clear; rim light; Reduce Transparency/Motion fallbacks. Its `references/platforms.md` confirms our constraint: on Windows and Linux there is no system Liquid Glass, so we combine a window material (acrylic/vibrancy behind the window) with glass drawn inside our own rendering. GPUI cannot refract the backdrop, so AIShot glass is tier "layered glass" (tint + sheen + rim + shadow), with no refraction.
- `motion-design` (LottieFiles/motion-design-skill): timing and easing tables, entrance/exit and state-feedback patterns. The durations below follow its "fast UI" tier.
- `frontend-design` (anthropics/skills): use it for self-critique so screens do not look like templates.

# AIShot design system: OLED black, white text, liquid glass, motion

Theme in one line: **pure black canvas, white text, glass only where something floats, motion only where something changes.**

All tokens live in `crates/aishot-desktop/src/theme.rs`. Never hard-code a color, radius, or duration in a view; add a token instead.

## 1. Color

| Token | Value | Use |
|---|---|---|
| `BG_CANVAS` | `#000000` | Window canvas. True black, so OLED pixels switch off |
| `BG_CARD` | `#0c0c0e` | Opaque card on the canvas (lists, settings groups) |
| `BG_ELEVATED` | `#141417` | Hovered or raised opaque surface |
| `BG_DIAGRAM` | `#050506` | SVG diagram background |
| `BORDER_SUBTLE` | `#232327` | Hairline separators on black |
| `TEXT_PRIMARY` | `#ffffff` | Body text and icons |
| `TEXT_MUTED` | `#a1a1aa` | Secondary text (8:1 on black) |
| Accents | blue `#6ea8fe`, green `#4ade80`, amber `#fbbf24`, red `#f87171` | Status and semantic cards only |

Rules:
- Primary buttons are **white with black text**. Accents are never used for decoration, only for meaning (success, warning, error, info, selection).
- Body text is always `TEXT_PRIMARY` or `TEXT_MUTED`. Never put text below 4.5:1 contrast. On glass, the tint must keep white text at 4.5:1 or more over a white desktop (see section 2).
- Do not use pure white large fills (OLED burn and glare). The largest white areas allowed are buttons and text.

## 2. Liquid glass

Glass means: a translucent tint, a soft vertical sheen, a 1 px top inner highlight, a hairline border, and (where the OS supports it) a real blur of what is behind the window.

Use the `GlassExt::glass(Glass::…)` helper from `theme.rs`. Do not rebuild the recipe by hand.

| Variant | Where | How it is built |
|---|---|---|
| `Glass::Window` | Root of floating windows over the desktop: answer popup, Ask AI chip | Window opened with `window_background: WindowBackgroundAppearance::Blurred` (Windows acrylic, macOS `NSVisualEffectView`). Root fill is black at 72% so white text stays readable over any wallpaper |
| `Glass::Floating` | Panels drawn over an image inside our own window, with no OS blur: capture overlay toolbar over the frozen screenshot | Darker gradient tint (70% to 62% black), inset highlight, drop shadow |
| `Glass::Card` | Grouped content on the black canvas: main window cards, answer cards | Barely-there white gradient (5% to 2%) with a 10% white hairline |

Rules:
- Glass is for things that **float above** other content. The main window canvas itself stays opaque black.
- Never stack glass on glass more than once (popup root + one inner card is the maximum).
- Never animate blur, tint strength, or gradients. They are expensive and read as flicker.
- `Blurred` windows need a transparent canvas. Do not set an opaque root background on them.
- Known gap: on Windows, `WS_POPUP` windows have square corners, so acrylic shows square edges behind our rounded root. Phase 18 sets `DWMWA_WINDOW_CORNER_PREFERENCE` on the popup HWND.

## 3. Shape and spacing

- Radius: `RADIUS_SM` 8 px (buttons, inputs), `RADIUS_MD` 12 px (cards), `RADIUS_LG` 16 px (windows, popup, toolbar). Inner radius = outer radius minus padding.
- Popup padding 12 px, card padding 12 px, gap between blocks 10 px.
- Follow `gpui-kit-design-guides` for density, alignment, and hierarchy.

## 4. Motion

Motion explains a change. It is never ambient. GPUI APIs: `AnimationExt::with_animation` with `Animation::new(d).with_easing(...)`, `with_spring` for physical moves, and easings `ease_out_quint()`, `ease_in_out`, `pulsating_between`.

| Token | Value | Use |
|---|---|---|
| `MOTION_FAST` | 120 ms | Chip appear, hover, press, dismiss |
| `MOTION_NORMAL` | 180 ms | Popup enter, panel reveal |
| `MOTION_SLOW` | 280 ms | Window grow to fit content (spring) |
| Enter easing | `ease_out_quint()` | Things arriving |
| Exit | 120 ms, no slide, opacity only | Things leaving |

Choreography per surface:
- **Ask AI chip**: opacity 0 to 1 and scale 0.92 to 1 in 120 ms, appears 8 px from the selection end. Leaves with opacity only.
- **Answer popup enter**: opacity 0 to 1 plus a 6 px move *away from the doubt* in 180 ms. The popup must be fully readable by 180 ms; the provider's first token arrives later anyway.
- **Answer window grow (adaptive size, plan E22)**: height and width ease to the new size with a spring (about 280 ms, no overshoot). Grow only away from the doubt. Never shrink while streaming. Stop adapting once the user moves or resizes the window.
- **Streaming text**: no per-token animation. New blocks fade in once (120 ms) when a block finishes.
- **Thinking state**: one small dot pulses with `pulsating_between(0.4, 1.0)`, 1.2 s loop. Nothing else moves.
- **Capture overlay**: appears instantly (no fade), because it must freeze the screen in under 100 ms. The selection rectangle follows the pointer with no easing. The toolbar slides up 8 px in 180 ms after the overlay is visible.
- **Main window**: page changes cross-fade in 120 ms. No sliding pages.

Rules:
- Animate only opacity, small offsets, and size. Never animate layout of large lists.
- Interruptions continue from the current value; do not restart from the beginning.
- **Reduced motion**: GPUI skips animations when `cx.reduce_motion()` is true. AIShot sets it from `config.toml` `ui.motion` (`reduced`/`full`/`system`); Phase 7 reads the OS setting for `system`. Nothing may require animation to be understood.
- Budget: an animation frame must stay under 16 ms. Never block the UI thread to start an animation.

## 5. Review checklist

- Only tokens from `theme.rs`, no raw hex in views.
- White text at 4.5:1 or more on every surface, including glass over a white wallpaper.
- Glass only on floating surfaces; at most one nested glass layer.
- Every animation has a reason from section 4, uses a motion token, and works with reduced motion.
- No blur, gradient, or tint animation.
