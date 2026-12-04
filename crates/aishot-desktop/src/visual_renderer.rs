//! Native GPUI renderer for the AIShot visual markup: Markdown with typeset math, semantic
//! learning blocks colored by meaning, and resvg SVG diagrams.
//!
//! Color is information here, not decoration (`docs/visual-markup.md`):
//! - blue: the answer, definitions, neutral notes
//! - purple: formulas
//! - teal: examples and analogies
//! - amber: key points and warnings
//! - red: common mistakes and dangers
//! - green: tips, success, the correct option

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, img, px, rgb, AnyElement, ElementId, Hsla, ImageSource, IntoElement as _,
    ParentElement as _, SharedString, Styled as _,
};

use crate::math_render::{math_panel, BlockMath, InlineMath};
use crate::svg_render::svg_to_render_image;
use crate::theme::{
    tone_accent, tone_tint, ACCENT_BLUE, BG_CARD, BG_DIAGRAM, BORDER_SUBTLE, TEXT_MUTED,
    TEXT_PRIMARY,
};
use crate::visual_parser::{parse_visual_blocks, CardBlock, Tone, VisualBlock};

/// Markdown with inline `$…$` and block `$$…$$` math typeset.
pub fn markdown(id: impl Into<SharedString>, md: impl Into<SharedString>) -> TextView {
    TextView::markdown(ElementId::Name(id.into()), md.into())
        .plugin(InlineMath)
        .plugin(BlockMath)
        .code_block_actions(|code, _, _| {
            let text = code.code().to_string();
            let lang = code.lang().map(|l| l.to_string()).unwrap_or_default();
            gpui_kit::component::h_flex()
                .justify_between()
                .items_center()
                .text_xs()
                .text_color(rgb(TEXT_MUTED))
                .child(SharedString::from(lang))
                .child(
                    gpui_kit::component::button::Button::new(SharedString::from(format!(
                        "copy-code-{}",
                        fxhash(&text)
                    )))
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::IconName::Copy)
                    .label("Copy")
                    .on_click(move |_, _, _| {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(text.clone());
                        }
                    }),
                )
        })
}

/// Stable short id for a code block's copy button.
fn fxhash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

pub fn render_visual_response(id_prefix: &str, raw_text: &str, max_width_px: u32) -> AnyElement {
    let blocks = parse_visual_blocks(raw_text);
    let mut col = v_flex().gap_2p5().w_full();

    for (idx, block) in blocks.into_iter().enumerate() {
        let id = format!("{id_prefix}-b{idx}");
        let el: AnyElement = match block {
            VisualBlock::Markdown(md) => markdown(id, md).into_any_element(),
            VisualBlock::Answer(ans) => render_answer_banner(&id, &ans),
            VisualBlock::Compare(cards) => render_compare_grid(&id, &cards),
            VisualBlock::Card(card) => render_card(&id, &card),
            VisualBlock::Callout { tone, title, body } => render_callout(&id, tone, &title, &body),
            VisualBlock::Steps(items) => render_steps(&id, &items),
            VisualBlock::Formula { title, tex, body } => render_formula(&id, &title, &tex, &body),
            VisualBlock::Definition { term, body } => render_definition(&id, &term, &body),
            VisualBlock::KeyPoints(items) => render_key_points(&id, &items),
            VisualBlock::Example { title, body } => render_labeled(
                &id,
                Tone::Teal,
                if title.is_empty() { "Example" } else { &title },
                &body,
            ),
            VisualBlock::Mistake(body) => render_labeled(&id, Tone::Red, "Common mistake", &body),
            VisualBlock::Quiz { question, answer } => render_quiz(&id, &question, &answer),
            VisualBlock::Svg(svg) => render_svg_block(&svg, max_width_px),
            VisualBlock::SvgPending => div()
                .px_3()
                .py_2()
                .rounded(px(8.0))
                .bg(rgb(BG_DIAGRAM))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .text_xs()
                .text_color(rgb(TEXT_MUTED))
                .child("Drawing diagram…")
                .into_any_element(),
        };
        col = col.child(el);
    }

    col.into_any_element()
}

/// Small uppercase label in a tone color, used as every block's heading.
fn label(text: &str, color: Hsla) -> gpui_kit::Div {
    div()
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(SharedString::from(text.to_uppercase()))
}

fn render_answer_banner(id: &str, ans: &str) -> AnyElement {
    v_flex()
        .gap_1()
        .p_3()
        .rounded(px(10.0))
        .bg(tone_tint(Tone::Blue))
        .border_1()
        .border_color(rgb(ACCENT_BLUE))
        .child(label("Answer", rgb(ACCENT_BLUE).into()))
        .child(markdown(format!("{id}-md"), ans.to_string()))
        .into_any_element()
}

fn render_compare_grid(id: &str, cards: &[CardBlock]) -> AnyElement {
    let mut row = h_flex().gap_2().items_stretch().w_full();
    for (i, card) in cards.iter().enumerate() {
        row = row.child(
            div()
                .flex_1()
                .min_w_0()
                .child(render_card(&format!("{id}-c{i}"), card)),
        );
    }
    row.into_any_element()
}

fn render_card(id: &str, card: &CardBlock) -> AnyElement {
    let accent = tone_accent(card.tone);
    let mut box_el = v_flex()
        .gap_1p5()
        .p_2p5()
        .h_full()
        .rounded(px(8.0))
        .bg(rgb(BG_CARD))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .border_t_2()
        .border_color(accent);
    if !card.title.is_empty() {
        box_el = box_el.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(accent))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child(SharedString::from(card.title.clone())),
                ),
        );
    }
    if !card.body.is_empty() {
        box_el = box_el.child(markdown(format!("{id}-md"), card.body.clone()));
    }
    box_el.into_any_element()
}

fn render_callout(id: &str, tone: Tone, title: &str, body: &str) -> AnyElement {
    render_labeled(id, tone, title, body)
}

/// A tinted block with a colored left rule and a label: callouts, examples, mistakes.
fn render_labeled(id: &str, tone: Tone, title: &str, body: &str) -> AnyElement {
    let accent = tone_accent(tone);
    v_flex()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(tone_tint(tone))
        .border_l_4()
        .border_color(accent)
        .child(label(title, accent))
        .child(markdown(format!("{id}-md"), body.to_string()))
        .into_any_element()
}

fn render_definition(id: &str, term: &str, body: &str) -> AnyElement {
    let accent = tone_accent(Tone::Blue);
    let mut col = v_flex()
        .gap_1()
        .px_3()
        .py_2p5()
        .rounded(px(8.0))
        .bg(rgb(BG_CARD))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(label("Definition", accent));
    if !term.is_empty() {
        col = col.child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(accent)
                .child(SharedString::from(term.to_string())),
        );
    }
    col.child(markdown(format!("{id}-md"), body.to_string()))
        .into_any_element()
}

fn render_formula(id: &str, title: &str, tex: &str, body: &str) -> AnyElement {
    let accent = tone_accent(Tone::Purple);
    let mut col = v_flex()
        .gap_2()
        .p_2p5()
        .rounded(px(10.0))
        .bg(tone_tint(Tone::Purple))
        .border_1()
        .border_color(accent)
        .child(label(
            if title.is_empty() { "Formula" } else { title },
            accent,
        ));
    if !tex.is_empty() {
        col = col.child(math_panel(tex, ""));
    }
    if !body.is_empty() {
        col = col.child(markdown(format!("{id}-md"), body.to_string()));
    }
    col.into_any_element()
}

fn render_key_points(id: &str, items: &[String]) -> AnyElement {
    let accent = tone_accent(Tone::Amber);
    let mut col = v_flex()
        .gap_1p5()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(tone_tint(Tone::Amber))
        .child(label("Key points", accent));
    for (i, item) in items.iter().enumerate() {
        col = col.child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .mt(px(7.0))
                        .w(px(6.0))
                        .h(px(6.0))
                        .flex_none()
                        .rounded_full()
                        .bg(accent),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(markdown(format!("{id}-k{i}"), item.clone())),
                ),
        );
    }
    col.into_any_element()
}

fn render_steps(id: &str, items: &[String]) -> AnyElement {
    let mut col = v_flex()
        .gap_2()
        .p_2p5()
        .rounded(px(8.0))
        .bg(rgb(BG_CARD))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE));
    let last = items.len().saturating_sub(1);
    for (i, step) in items.iter().enumerate() {
        // The last step is the result: green.
        let tone = if i == last && items.len() > 1 {
            Tone::Green
        } else {
            Tone::Blue
        };
        col = col.child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .w(px(22.0))
                        .h(px(22.0))
                        .flex_none()
                        .rounded_full()
                        .bg(tone_accent(tone))
                        .text_color(rgb(BG_DIAGRAM))
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(SharedString::from((i + 1).to_string())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(markdown(format!("{id}-s{i}"), step.clone())),
                ),
        );
    }
    col.into_any_element()
}

/// A self-check question; the answer is shown when the user clicks "Show answer".
fn render_quiz(id: &str, question: &str, answer: &str) -> AnyElement {
    let accent = tone_accent(Tone::Green);
    let mut col = v_flex()
        .gap_1p5()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(rgb(BG_CARD))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(label("Check yourself", accent))
        .child(markdown(format!("{id}-q"), question.to_string()));
    if !answer.is_empty() {
        col = col.child(
            h_flex()
                .gap_2()
                .items_start()
                .pt_1()
                .border_t_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(label("Answer", rgb(TEXT_MUTED).into()).mt(px(2.0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(markdown(format!("{id}-a"), answer.to_string())),
                ),
        );
    }
    col.into_any_element()
}

fn render_svg_block(svg: &str, max_width_px: u32) -> AnyElement {
    if let Some(rendered) = svg_to_render_image(svg, max_width_px) {
        div()
            .p_2()
            .rounded(px(10.0))
            .bg(rgb(BG_DIAGRAM))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(img(ImageSource::Render(rendered)).w_full())
            .into_any_element()
    } else {
        div()
            .px_3()
            .py_2()
            .rounded(px(8.0))
            .bg(rgb(BG_DIAGRAM))
            .text_xs()
            .text_color(rgb(TEXT_MUTED))
            .child("Diagram could not be rendered.")
            .into_any_element()
    }
}
