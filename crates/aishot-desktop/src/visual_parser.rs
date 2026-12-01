//! Incremental streaming parser turning AIShot LLM responses into GPUI visual blocks
//! (Markdown, semantic cards/callouts/steps/answers, and inline SVG diagrams).

use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Blue,
    Green,
    Amber,
    Red,
}

impl Tone {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "green" | "success" | "tip" | "ok" => Self::Green,
            "amber" | "yellow" | "warn" | "warning" => Self::Amber,
            "red" | "danger" | "error" => Self::Red,
            _ => Self::Blue,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardBlock {
    pub title: String,
    pub tone: Tone,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualBlock {
    Markdown(String),
    Answer(String),
    Compare(Vec<CardBlock>),
    Card(CardBlock),
    Callout {
        tone: Tone,
        title: String,
        body: String,
    },
    Steps(Vec<String>),
    Svg(String),
    SvgPending,
}

static ATTR_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"([a-zA-Z0-9_-]+)\s*=\s*"([^"]*)""#).unwrap());
static BADGE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?is)<badge\b[^>]*>(.*?)</badge>"#).unwrap());
static CARD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?is)<card\b([^>]*)>(.*?)(?:</card>|$)"#).unwrap());

fn attr_val(attrs: &str, name: &str) -> String {
    for cap in ATTR_RE.captures_iter(attrs) {
        if cap[1].eq_ignore_ascii_case(name) {
            return cap[2].trim().to_string();
        }
    }
    String::new()
}

fn clean_inline_badges(s: &str) -> String {
    BADGE_RE.replace_all(s, "`$1`").into_owned()
}

fn strip_outer_markdown_fence(raw: &str) -> &str {
    let s = raw.trim();
    for prefix in [
        "```xml\n",
        "```html\n",
        "```svg\n",
        "```markdown\n",
        "```md\n",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.strip_suffix("```").unwrap_or(rest).trim();
        }
    }
    raw
}

fn parse_cards(inner: &str) -> Vec<CardBlock> {
    let mut cards = Vec::new();
    for cap in CARD_RE.captures_iter(inner) {
        let attrs = &cap[1];
        let title = attr_val(attrs, "title");
        let tone = Tone::parse(&attr_val(attrs, "tone"));
        let body = clean_inline_badges(cap[2].trim());
        if !title.is_empty() || !body.is_empty() {
            cards.push(CardBlock { title, tone, body });
        }
    }
    cards
}

fn parse_steps(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    for line in inner.trim().lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let starts_num = t
            .split_once('.')
            .is_some_and(|(num, _)| !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()));
        let starts_bullet = t.starts_with("- ") || t.starts_with("* ");
        if starts_num || starts_bullet {
            if !current.is_empty() {
                items.push(clean_inline_badges(&current));
                current.clear();
            }
            let stripped = if starts_num {
                t.split_once('.').map(|(_, rest)| rest.trim()).unwrap_or(t)
            } else {
                t[2..].trim()
            };
            current.push_str(stripped);
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(t);
        }
    }
    if !current.is_empty() {
        items.push(clean_inline_badges(&current));
    }
    items
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Answer,
    Compare,
    Card,
    Callout,
    Steps,
    Svg,
}

impl TagKind {
    fn open_prefix(self) -> &'static str {
        match self {
            Self::Answer => "<answer",
            Self::Compare => "<compare",
            Self::Card => "<card",
            Self::Callout => "<callout",
            Self::Steps => "<steps",
            Self::Svg => "<svg",
        }
    }

    fn close_tag(self) -> &'static str {
        match self {
            Self::Answer => "</answer>",
            Self::Compare => "</compare>",
            Self::Card => "</card>",
            Self::Callout => "</callout>",
            Self::Steps => "</steps>",
            Self::Svg => "</svg>",
        }
    }
}

const ALL_TAGS: [TagKind; 6] = [
    TagKind::Answer,
    TagKind::Compare,
    TagKind::Card,
    TagKind::Callout,
    TagKind::Steps,
    TagKind::Svg,
];

fn find_next_open_tag(rest: &str) -> Option<(usize, TagKind)> {
    let low = rest.to_ascii_lowercase();
    let mut best: Option<(usize, TagKind)> = None;
    for kind in ALL_TAGS {
        let prefix = kind.open_prefix();
        if let Some(idx) = low.find(prefix) {
            let after = low[idx + prefix.len()..].chars().next();
            if matches!(after, Some('>' | ' ' | '\t' | '\n' | '\r'))
                && (best.is_none() || best.is_some_and(|(b_idx, _)| idx < b_idx))
            {
                best = Some((idx, kind));
            }
        }
    }
    best
}

/// Parse complete or mid-stream LLM output into ordered visual blocks.
pub fn parse_visual_blocks(raw: &str) -> Vec<VisualBlock> {
    let input = strip_outer_markdown_fence(raw);
    let mut blocks = Vec::new();
    let mut pos = 0usize;

    while pos < input.len() {
        let rest = &input[pos..];
        let Some((rel_start, kind)) = find_next_open_tag(rest) else {
            let md = clean_inline_badges(rest.trim());
            if !md.is_empty() {
                blocks.push(VisualBlock::Markdown(md));
            }
            break;
        };

        if rel_start > 0 {
            let md = clean_inline_badges(rest[..rel_start].trim());
            if !md.is_empty() {
                blocks.push(VisualBlock::Markdown(md));
            }
        }

        let tag_slice = &rest[rel_start..];
        let Some(gt_rel) = tag_slice.find('>') else {
            // Incomplete opening tag still streaming
            if kind == TagKind::Svg {
                blocks.push(VisualBlock::SvgPending);
            }
            break;
        };

        let open_end = rel_start + gt_rel + 1;
        let attrs = &tag_slice[kind.open_prefix().len()..gt_rel];
        let after_open = &rest[open_end..];
        let close = kind.close_tag();
        let after_low = after_open.to_ascii_lowercase();

        let (inner, advance, is_closed) = if let Some(close_rel) = after_low.find(close) {
            (
                &after_open[..close_rel],
                open_end + close_rel + close.len(),
                true,
            )
        } else {
            (after_open, rest.len(), false)
        };

        match kind {
            TagKind::Answer => {
                let body = clean_inline_badges(inner.trim());
                if !body.is_empty() {
                    blocks.push(VisualBlock::Answer(body));
                }
            }
            TagKind::Compare => {
                let cards = parse_cards(inner);
                if !cards.is_empty() {
                    blocks.push(VisualBlock::Compare(cards));
                }
            }
            TagKind::Card => {
                let title = attr_val(attrs, "title");
                let tone = Tone::parse(&attr_val(attrs, "tone"));
                let body = clean_inline_badges(inner.trim());
                if !title.is_empty() || !body.is_empty() {
                    blocks.push(VisualBlock::Card(CardBlock { title, tone, body }));
                }
            }
            TagKind::Callout => {
                let kind_attr = attr_val(attrs, "type");
                let tone = Tone::parse(&kind_attr);
                let title = match kind_attr.to_ascii_lowercase().as_str() {
                    "warn" | "warning" => "Warning".into(),
                    "tip" => "Tip".into(),
                    _ => "Note".into(),
                };
                let body = clean_inline_badges(inner.trim());
                if !body.is_empty() {
                    blocks.push(VisualBlock::Callout { tone, title, body });
                }
            }
            TagKind::Steps => {
                let steps = parse_steps(inner);
                if !steps.is_empty() {
                    blocks.push(VisualBlock::Steps(steps));
                }
            }
            TagKind::Svg => {
                if is_closed {
                    let full_svg = format!(
                        "{}{}",
                        &tag_slice[..gt_rel + 1],
                        &after_open[..advance - open_end]
                    );
                    blocks.push(VisualBlock::Svg(full_svg));
                } else {
                    blocks.push(VisualBlock::SvgPending);
                }
            }
        }

        pos += advance;
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mixed_visual_blocks_and_complete_svg() {
        let src = r#"
<answer>Use **conservation of energy**: $v = \sqrt{2gh}$.</answer>

<compare>
<card title="Stack A" tone="green">Fast startup</card>
<card title="Stack B" tone="amber">More RAM</card>
</compare>

<svg viewBox="0 0 200 100"><rect x="0" y="0" width="200" height="100"/></svg>

<callout type="tip">Double-check boundary conditions <badge>O(1)</badge>.</callout>
"#;
        let blocks = parse_visual_blocks(src);
        assert!(matches!(&blocks[0], VisualBlock::Answer(s) if s.contains("conservation")));
        assert!(
            matches!(&blocks[1], VisualBlock::Compare(cards) if cards.len() == 2 && cards[0].tone == Tone::Green)
        );
        assert!(
            matches!(&blocks[2], VisualBlock::Svg(svg) if svg.contains("<rect") && svg.ends_with("</svg>"))
        );
        assert!(
            matches!(&blocks[3], VisualBlock::Callout { tone: Tone::Green, body, .. } if body.contains("`O(1)`"))
        );
    }

    #[test]
    fn handles_unclosed_streaming_svg_and_steps() {
        let src = "<steps>\n1. Grab frame\n2. Crop selection\n</steps>\n<svg viewBox=\"0 0 640 320\"><circle";
        let blocks = parse_visual_blocks(src);
        assert!(
            matches!(&blocks[0], VisualBlock::Steps(s) if s.len() == 2 && s[0] == "Grab frame")
        );
        assert_eq!(blocks[1], VisualBlock::SvgPending);
    }
}
