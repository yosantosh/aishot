# Skill sources

Third-party skills are copied unchanged from GitHub at a pinned commit. To update one, re-download it at a newer commit and update this table. Do not edit vendored skills; put AIShot-specific rules in `aishot-*` skills instead.

| Skill | Source | Commit | License | Why |
|---|---|---|---|---|
| `liquid-glass` | [xenitV1/liquid-glass-skill](https://github.com/xenitV1/liquid-glass-skill) | `8cf508b` | MIT | Apple HIG Liquid Glass rules: chrome vs content, rim light, Reduce Transparency/Motion fallbacks, Windows and Linux routes |
| `motion-design` | [LottieFiles/motion-design-skill](https://github.com/LottieFiles/motion-design-skill) | `d77a9fc` | MIT | Timing, easing, choreography, entrance/exit and state-feedback patterns for UI motion |
| `frontend-design` | [anthropics/skills](https://github.com/anthropics/skills/tree/main/skills/frontend-design) | `6e83444` | Apache-2.0 | Intentional visual direction and self-critique against templated defaults |
| `gpui-kit`, `gpui-kit-design-guides` | longbridge/gpui-kit | (Phase 1 install) | Apache-2.0 | GPUI and gpui-kit APIs and design guides |
| `rust-best-practices`, `rust-review`, `rust-port`, `rust-concurrency` | (Phase 1 install) | | | Rust style, review, porting, concurrency |

Project skills written for AIShot (not vendored): `aishot-gpui-ui`, `aishot-design-system`, `codespace-rust-build`.

Only the `SKILL.md`, references, and token files were copied. Demo pages, screenshots, videos, and the web refraction script were left out because AIShot renders with GPUI, not a browser.
