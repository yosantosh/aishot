//! Native GPUI visual renderer for Markdown, semantic cards/callouts/steps, and resvg SVG diagrams.

use gpui_kit::component::text::TextView;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, img, px, rgb, AnyElement, ElementId, ImageSource, IntoElement as _, ParentElement as _,
    SharedString, Styled as _,
};

use crate::svg_render::svg_to_render_image;
use crate::theme::{
    tone_accent, tone_tint, ACCENT_BLUE, BG_CARD, BG_DIAGRAM, BORDER_SUBTLE, TEXT_MUTED,
    TEXT_PRIMARY,
};
use crate::visual_parser::{parse_visual_blocks, CardBlock, Tone, VisualBlock};

pub fn render_visual_response(id_prefix: &str, raw_text: &str, max_width_px: u32) -> AnyElement {
    let blocks = parse_visual_blocks(raw_text);
    let mut col = v_flex().gap_2p5().w_full();

    for (idx, block) in blocks.into_iter().enumerate() {
        let block_id = format!("{id_prefix}-b{idx}");
        let el: AnyElement = match block {
            VisualBlock::Markdown(md) => {
                TextView::markdown(ElementId::Name(block_id.into()), md).into_any_element()
            }
            VisualBlock::Answer(ans) => render_answer_banner(&block_id, &ans),
            VisualBlock::Compare(cards) => render_compare_grid(&block_id, &cards),
            VisualBlock::Card(card) => render_card(&block_id, &card),
            VisualBlock::Callout { tone, title, body } => {
                render_callout(&block_id, tone, &title, &body)
            }
            VisualBlock::Steps(items) => render_steps(&block_id, &items),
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

fn render_answer_banner(id: &str, ans: &str) -> AnyElement {
    v_flex()
        .gap_1()
        .p_3()
        .rounded(px(10.0))
        .bg(tone_tint(Tone::Blue))
        .border_1()
        .border_color(rgb(ACCENT_BLUE))
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(rgb(ACCENT_BLUE))
                .child("Answer"),
        )
        .child(TextView::markdown(
            ElementId::Name(format!("{id}-md").into()),
            ans.to_string(),
        ))
        .into_any_element()
}

fn render_compare_grid(id: &str, cards: &[CardBlock]) -> AnyElement {
    let mut row = h_flex().gap_2().items_stretch().w_full();
    for (i, card) in cards.iter().enumerate() {
        row = row.child(
            div()
                .flex_1()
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
        .rounded(px(8.0))
        .bg(rgb(BG_CARD))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE));
    if !card.title.is_empty() {
        box_el = box_el.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(accent))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child(SharedString::from(card.title.clone())),
                ),
        );
    }
    if !card.body.is_empty() {
        box_el = box_el.child(TextView::markdown(
            ElementId::Name(format!("{id}-md").into()),
            card.body.clone(),
        ));
    }
    box_el.into_any_element()
}

fn render_callout(id: &str, tone: Tone, title: &str, body: &str) -> AnyElement {
    let accent = tone_accent(tone);
    v_flex()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(tone_tint(tone))
        .border_l_4()
        .border_color(accent)
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(SharedString::from(title.to_string())),
        )
        .child(TextView::markdown(
            ElementId::Name(format!("{id}-md").into()),
            body.to_string(),
        ))
        .into_any_element()
}

fn render_steps(id: &str, items: &[String]) -> AnyElement {
    let mut col = v_flex()
        .gap_2()
        .p_2p5()
        .rounded(px(8.0))
        .bg(rgb(BG_CARD))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE));
    for (i, step) in items.iter().enumerate() {
        col = col.child(
            h_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .w(px(20.0))
                        .h(px(20.0))
                        .rounded_full()
                        .bg(rgb(ACCENT_BLUE))
                        .text_color(rgb(BG_DIAGRAM))
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(SharedString::from((i + 1).to_string())),
                )
                .child(div().flex_1().child(TextView::markdown(
                    ElementId::Name(format!("{id}-s{i}").into()),
                    step.clone(),
                ))),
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
