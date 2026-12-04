//! The AIShot visual markup (spec: `docs/visual-markup.md`): Markdown plus a small set of
//! semantic tags, parsed from streamed model output into blocks the renderer draws.
//!
//! - Works on partial text: an unclosed tag at the end is still streaming and renders what it
//!   has so far; a finished block never changes as more text arrives.
//! - Anything that isn't a known tag stays Markdown text, so malformed markup degrades to
//!   readable prose. The parser never panics (fuzzed in the tests).
//! - Colors follow meaning, not decoration: definitions blue, examples teal, mistakes red,
//!   key points amber, formulas purple, success green.

use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Blue,
    Green,
    Amber,
    Red,
    Purple,
    Teal,
}

impl Tone {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "green" | "success" | "tip" | "ok" | "correct" => Self::Green,
            "amber" | "yellow" | "warn" | "warning" | "key" | "important" => Self::Amber,
            "red" | "danger" | "error" | "mistake" | "wrong" => Self::Red,
            "purple" | "violet" | "formula" | "math" => Self::Purple,
            "teal" | "cyan" | "example" => Self::Teal,
            _ => Self::Blue,
        }
    }
}

/// How large the answer window should be, from the model's first token
/// `<layout size="s|m|l|xl" shape="compact|wide|tall"/>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayoutHint {
    pub size: LayoutSize,
    pub shape: LayoutShape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutSize {
    S,
    #[default]
    M,
    L,
    Xl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutShape {
    Compact,
    #[default]
    Wide,
    Tall,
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
    /// The direct answer, in a highlighted banner.
    Answer(String),
    Compare(Vec<CardBlock>),
    Card(CardBlock),
    Callout {
        tone: Tone,
        title: String,
        body: String,
    },
    Steps(Vec<String>),
    /// A named formula: display math plus what each symbol means.
    Formula {
        title: String,
        tex: String,
        body: String,
    },
    /// A term and its meaning.
    Definition {
        term: String,
        body: String,
    },
    /// One-line takeaways (amber).
    KeyPoints(Vec<String>),
    /// A worked example or analogy (teal).
    Example {
        title: String,
        body: String,
    },
    /// A common mistake and its fix (red).
    Mistake(String),
    /// A quick self-check question and its answer (shown on click).
    Quiz {
        question: String,
        answer: String,
    },
    Svg(String),
    SvgPending,
}

static ATTR_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"([a-zA-Z0-9_-]+)\s*=\s*["']([^"']*)["']"#).unwrap());
static BADGE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?is)<badge\b[^>]*>(.*?)</badge>"#).unwrap());
static HL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?is)<hl\b[^>]*>(.*?)</hl>"#).unwrap());
static CARD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?is)<card\b([^>]*)>(.*?)(?:</card>|$)"#).unwrap());
static Q_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?is)<q>(.*?)(?:</q>|$)"#).unwrap());
static A_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?is)<a>(.*?)(?:</a>|$)"#).unwrap());
static TEX_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?is)<tex>(.*?)(?:</tex>|$)"#).unwrap());
static LAYOUT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)^\s*<layout\b([^>]*?)/?>"#).unwrap());
static STRAY_TAG_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)</?(answer|compare|card|callout|steps|formula|definition|keypoints|keypoint|example|mistake|quiz|tex|q|a|layout)\b[^>]*>"#)
        .unwrap()
});

fn attr_val(attrs: &str, name: &str) -> String {
    for cap in ATTR_RE.captures_iter(attrs) {
        if cap[1].eq_ignore_ascii_case(name) {
            return cap[2].trim().to_string();
        }
    }
    String::new()
}

/// Inline tags inside prose: `<badge>x</badge>` becomes inline code (a pill), `<hl>x</hl>`
/// bold. Stray block tags left behind by malformed markup are dropped so they never show.
fn clean_inline(s: &str) -> String {
    // Code (``` fences and `spans`) is shown as written: only the prose between is cleaned.
    let mut out = String::with_capacity(s.len());
    let mut in_fence = false;
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(line);
            continue;
        }
        for (j, part) in line.split('`').enumerate() {
            if j > 0 {
                out.push('`');
            }
            if j % 2 == 1 {
                out.push_str(part);
            } else {
                let p = BADGE_RE.replace_all(part, "`$1`");
                let p = HL_RE.replace_all(&p, "**$1**");
                out.push_str(&STRAY_TAG_RE.replace_all(&p, ""));
            }
        }
    }
    out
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

/// The layout hint at the very start, and the text after it.
pub fn parse_layout(raw: &str) -> (LayoutHint, &str) {
    let Some(m) = LAYOUT_RE.captures(raw) else {
        return (LayoutHint::default(), raw);
    };
    let attrs = &m[1];
    let size = match attr_val(attrs, "size").to_ascii_lowercase().as_str() {
        "s" | "small" => LayoutSize::S,
        "l" | "large" => LayoutSize::L,
        "xl" => LayoutSize::Xl,
        _ => LayoutSize::M,
    };
    let shape = match attr_val(attrs, "shape").to_ascii_lowercase().as_str() {
        "compact" => LayoutShape::Compact,
        "tall" => LayoutShape::Tall,
        _ => LayoutShape::Wide,
    };
    let end = m.get(0).map_or(0, |g| g.end());
    (LayoutHint { size, shape }, &raw[end..])
}

fn parse_cards(inner: &str) -> Vec<CardBlock> {
    let mut cards = Vec::new();
    for cap in CARD_RE.captures_iter(inner) {
        let attrs = &cap[1];
        let title = attr_val(attrs, "title");
        let tone = Tone::parse(&attr_val(attrs, "tone"));
        let body = clean_inline(cap[2].trim());
        if !title.is_empty() || !body.is_empty() {
            cards.push(CardBlock { title, tone, body });
        }
    }
    cards
}

/// List items of `- a`, `* a`, `1. a`, or `1) a`, with continuation lines joined.
fn parse_items(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    for line in inner.trim().lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let num = t
            .find(['.', ')'])
            .filter(|&i| i > 0 && i <= 3 && t[..i].chars().all(|c| c.is_ascii_digit()));
        let bullet = t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ");
        if num.is_some() || bullet {
            if !current.is_empty() {
                items.push(clean_inline(&current));
                current.clear();
            }
            let stripped = match num {
                Some(i) => t[i + 1..].trim(),
                None => t[t.char_indices().nth(1).map_or(t.len(), |(i, _)| i)..].trim(),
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
        items.push(clean_inline(&current));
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
    Formula,
    Definition,
    KeyPoints,
    Example,
    Mistake,
    Quiz,
    Svg,
}

impl TagKind {
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Answer => &["answer"],
            Self::Compare => &["compare"],
            Self::Card => &["card"],
            Self::Callout => &["callout"],
            Self::Steps => &["steps"],
            Self::Formula => &["formula"],
            Self::Definition => &["definition"],
            Self::KeyPoints => &["keypoints", "keypoint"],
            Self::Example => &["example"],
            Self::Mistake => &["mistake"],
            Self::Quiz => &["quiz"],
            Self::Svg => &["svg"],
        }
    }
}

const ALL_TAGS: [TagKind; 12] = [
    TagKind::Answer,
    TagKind::Compare,
    TagKind::Card,
    TagKind::Callout,
    TagKind::Steps,
    TagKind::Formula,
    TagKind::Definition,
    TagKind::KeyPoints,
    TagKind::Example,
    TagKind::Mistake,
    TagKind::Quiz,
    TagKind::Svg,
];

/// Byte offset of `needle` (ASCII) in `hay`, case-insensitive, on a char boundary.
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len())
        .find(|&i| hay.is_char_boundary(i) && h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// The earliest known opening tag in `rest` that is outside a code fence or span:
/// (offset, kind, tag name). One forward pass: code state is tracked as it goes, so a long
/// answer costs linear time, not a rescan per tag.
fn find_next_open_tag(rest: &str) -> Option<(usize, TagKind, &'static str)> {
    let b = rest.as_bytes();
    let mut i = 0;
    let mut in_fence = false;
    let mut in_span = false;
    let mut line_start = true;
    while i < b.len() {
        let c = b[i];
        if line_start && rest[i..].trim_start_matches([' ', '\t']).starts_with("```") {
            in_fence = !in_fence;
            in_span = false;
            // Skip to the end of the fence line.
            i += rest[i..].find('\n')? + 1;
            line_start = true;
            continue;
        }
        line_start = c == b'\n';
        if c == b'\n' {
            in_span = false;
        } else if c == b'`' && !in_fence {
            in_span = !in_span;
        } else if c == b'<' && !in_fence && !in_span {
            if let Some((kind, name)) = tag_at(&rest[i + 1..]) {
                return Some((i, kind, name));
            }
        }
        i += 1;
    }
    None
}

/// The known tag whose name starts `s` (just after `<`), followed by `>`, `/`, whitespace, or
/// the end of the text (still streaming).
fn tag_at(s: &str) -> Option<(TagKind, &'static str)> {
    for kind in ALL_TAGS {
        for &name in kind.names() {
            let Some(head) = s.get(..name.len()) else {
                continue;
            };
            if !head.eq_ignore_ascii_case(name) {
                continue;
            }
            let after = s[name.len()..].chars().next();
            if matches!(after, Some('>' | ' ' | '\t' | '\n' | '\r' | '/') | None) {
                return Some((kind, name));
            }
        }
    }
    None
}

/// Parse complete or mid-stream model output into ordered visual blocks.
pub fn parse_visual_blocks(raw: &str) -> Vec<VisualBlock> {
    parse_with_layout(raw).1
}

/// [`parse_visual_blocks`] plus the layout hint.
pub fn parse_with_layout(raw: &str) -> (LayoutHint, Vec<VisualBlock>) {
    let (layout, body) = parse_layout(strip_outer_markdown_fence(raw));
    let input = crate::math_render::normalize_delimiters(body);
    let input = input.as_str();
    let mut blocks = Vec::new();
    let mut pos = 0usize;

    while pos < input.len() {
        let rest = &input[pos..];
        let Some((rel_start, kind, name)) = find_next_open_tag(rest) else {
            push_md(&mut blocks, rest);
            break;
        };
        if rel_start > 0 {
            push_md(&mut blocks, &rest[..rel_start]);
        }

        let tag_slice = &rest[rel_start..];
        let Some(gt_rel) = tag_slice.find('>') else {
            // The opening tag itself is still streaming.
            if kind == TagKind::Svg {
                blocks.push(VisualBlock::SvgPending);
            }
            break;
        };
        let self_closing = tag_slice[..gt_rel].ends_with('/');
        let open_end = rel_start + gt_rel + 1;
        let attrs = tag_slice[1 + name.len()..gt_rel].trim_end_matches('/');
        let after_open = &rest[open_end..];
        let close = format!("</{name}>");
        let (inner, advance, is_closed) = if self_closing {
            ("", open_end, true)
        } else if let Some(close_rel) = find_ci(after_open, &close) {
            (
                &after_open[..close_rel],
                open_end + close_rel + close.len(),
                true,
            )
        } else {
            (after_open, rest.len(), false)
        };
        push_tag(
            &mut blocks,
            kind,
            attrs,
            inner,
            tag_slice,
            gt_rel,
            is_closed,
        );
        pos += advance.max(1);
        // Never split a UTF-8 character.
        while pos < input.len() && !input.is_char_boundary(pos) {
            pos += 1;
        }
    }
    (layout, blocks)
}

fn push_md(blocks: &mut Vec<VisualBlock>, s: &str) {
    let md = clean_inline(s.trim());
    if !md.is_empty() {
        blocks.push(VisualBlock::Markdown(md));
    }
}

fn push_tag(
    blocks: &mut Vec<VisualBlock>,
    kind: TagKind,
    attrs: &str,
    inner: &str,
    tag_slice: &str,
    gt_rel: usize,
    is_closed: bool,
) {
    let body = || clean_inline(inner.trim());
    match kind {
        TagKind::Answer => {
            let b = body();
            if !b.is_empty() {
                blocks.push(VisualBlock::Answer(b));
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
            let b = body();
            if !title.is_empty() || !b.is_empty() {
                blocks.push(VisualBlock::Card(CardBlock {
                    title,
                    tone,
                    body: b,
                }));
            }
        }
        TagKind::Callout => {
            let kind_attr = attr_val(attrs, "type");
            let tone = Tone::parse(&kind_attr);
            let title = match attr_val(attrs, "title") {
                t if !t.is_empty() => t,
                _ => match kind_attr.to_ascii_lowercase().as_str() {
                    "warn" | "warning" => "Warning".into(),
                    "tip" => "Tip".into(),
                    "success" => "Done".into(),
                    "danger" | "error" => "Careful".into(),
                    _ => "Note".into(),
                },
            };
            let b = body();
            if !b.is_empty() {
                blocks.push(VisualBlock::Callout {
                    tone,
                    title,
                    body: b,
                });
            }
        }
        TagKind::Steps => {
            let steps = parse_items(inner);
            if !steps.is_empty() {
                blocks.push(VisualBlock::Steps(steps));
            }
        }
        TagKind::Formula => {
            // `<formula title="…"><tex>…</tex> where …</formula>`, or the formula as `$$…$$`
            // or bare LaTeX.
            let title = attr_val(attrs, "title");
            let (tex, rest) = if let Some(c) = TEX_RE.captures(inner) {
                let whole = c.get(0).map_or(0..0, |m| m.range());
                let rest = format!("{}{}", &inner[..whole.start], &inner[whole.end..]);
                (c[1].trim().to_string(), rest)
            } else if let Some(start) = inner.find("$$") {
                let after = &inner[start + 2..];
                match after.find("$$") {
                    Some(end) => (
                        after[..end].trim().to_string(),
                        format!("{}{}", &inner[..start], &after[end + 2..]),
                    ),
                    None => (after.trim().to_string(), String::new()),
                }
            } else {
                let first = inner.trim().lines().next().unwrap_or("").to_string();
                let rest = inner.trim().lines().skip(1).collect::<Vec<_>>().join("\n");
                (first.trim_matches('$').trim().to_string(), rest)
            };
            if !tex.is_empty() || !title.is_empty() {
                blocks.push(VisualBlock::Formula {
                    title,
                    tex,
                    body: clean_inline(rest.trim()),
                });
            }
        }
        TagKind::Definition => {
            let term = attr_val(attrs, "term");
            let b = body();
            if !term.is_empty() || !b.is_empty() {
                blocks.push(VisualBlock::Definition { term, body: b });
            }
        }
        TagKind::KeyPoints => {
            let mut items = parse_items(inner);
            if items.is_empty() {
                let b = body();
                if !b.is_empty() {
                    items.push(b);
                }
            }
            if !items.is_empty() {
                blocks.push(VisualBlock::KeyPoints(items));
            }
        }
        TagKind::Example => {
            let b = body();
            if !b.is_empty() {
                blocks.push(VisualBlock::Example {
                    title: attr_val(attrs, "title"),
                    body: b,
                });
            }
        }
        TagKind::Mistake => {
            let b = body();
            if !b.is_empty() {
                blocks.push(VisualBlock::Mistake(b));
            }
        }
        TagKind::Quiz => {
            let question = Q_RE
                .captures(inner)
                .map(|c| clean_inline(c[1].trim()))
                .unwrap_or_else(|| clean_inline(inner.trim()));
            let answer = A_RE
                .captures(inner)
                .map(|c| clean_inline(c[1].trim()))
                .unwrap_or_default();
            if !question.is_empty() {
                blocks.push(VisualBlock::Quiz { question, answer });
            }
        }
        TagKind::Svg => {
            if is_closed {
                blocks.push(VisualBlock::Svg(format!(
                    "{}{}</svg>",
                    &tag_slice[..gt_rel + 1],
                    inner
                )));
            } else {
                blocks.push(VisualBlock::SvgPending);
            }
        }
    }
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

    #[test]
    fn layout_hint_comes_first_and_defaults_to_medium() {
        let (l, rest) = parse_layout("<layout size=\"s\" shape=\"compact\"/>A short answer.");
        assert_eq!(
            l,
            LayoutHint {
                size: LayoutSize::S,
                shape: LayoutShape::Compact
            }
        );
        assert_eq!(rest, "A short answer.");
        let (l, rest) = parse_layout("No hint here");
        assert_eq!(l, LayoutHint::default());
        assert_eq!(rest, "No hint here");
        let (l, blocks) = parse_with_layout("<layout size='xl' shape='tall'>\n<answer>x</answer>");
        assert_eq!(l.size, LayoutSize::Xl);
        assert_eq!(blocks, vec![VisualBlock::Answer("x".into())]);
    }

    #[test]
    fn learning_blocks_with_meaningful_tones() {
        let src = r#"<definition term="Momentum">Mass times velocity, $p = mv$.</definition>
<formula title="Kinetic energy"><tex>E_k = \frac{1}{2}mv^2</tex>
where $m$ is mass and $v$ is speed.</formula>
<keypoints>
- Energy is conserved
- Momentum is a vector
</keypoints>
<example title="Everyday">A rolling ball slows on grass.</example>
<mistake>Adding speeds as scalars when directions differ.</mistake>
<quiz><q>Doubling v multiplies $E_k$ by?</q><a>4</a></quiz>"#;
        let b = parse_visual_blocks(src);
        assert!(
            matches!(&b[0], VisualBlock::Definition { term, body } if term == "Momentum" && body.contains("$p = mv$"))
        );
        assert!(
            matches!(&b[1], VisualBlock::Formula { title, tex, body } if title == "Kinetic energy" && tex == r"E_k = \frac{1}{2}mv^2" && body.contains("mass"))
        );
        assert!(matches!(&b[2], VisualBlock::KeyPoints(k) if k.len() == 2));
        assert!(matches!(&b[3], VisualBlock::Example { title, .. } if title == "Everyday"));
        assert!(matches!(&b[4], VisualBlock::Mistake(_)));
        assert!(matches!(&b[5], VisualBlock::Quiz { answer, .. } if answer == "4"));
        assert_eq!(Tone::parse("formula"), Tone::Purple);
        assert_eq!(Tone::parse("example"), Tone::Teal);
    }

    #[test]
    fn formula_accepts_dollar_and_bare_forms() {
        let b = parse_visual_blocks("<formula>$$a^2+b^2=c^2$$ for right triangles</formula>");
        assert!(
            matches!(&b[0], VisualBlock::Formula { tex, body, .. } if tex == "a^2+b^2=c^2" && body.contains("right"))
        );
        let b = parse_visual_blocks("<formula title=\"Area\">\\pi r^2\nr is the radius</formula>");
        assert!(
            matches!(&b[0], VisualBlock::Formula { tex, body, .. } if tex == r"\pi r^2" && body.contains("radius"))
        );
    }

    #[test]
    fn tags_in_code_stay_code_and_stray_tags_vanish() {
        let src =
            "Use `<answer>` like this:\n```\n<card title=\"x\">y</card>\n```\nDone</answer> ok";
        let b = parse_visual_blocks(src);
        assert_eq!(b.len(), 1);
        let VisualBlock::Markdown(md) = &b[0] else {
            panic!("{b:?}")
        };
        assert!(md.contains("`<answer>`") && md.contains("<card title"));
        assert!(md.ends_with("Done ok"), "{md}");
    }

    #[test]
    fn streaming_is_stable_for_finished_blocks() {
        let full = "<answer>Yes.</answer>\n\nBecause **gravity** pulls.\n\n<steps>\n1. Drop\n2. Fall\n</steps>";
        let done = parse_visual_blocks(full);
        // Once "</answer>" has arrived, the answer block is final.
        let closed_at = full.find("</answer>").unwrap() + "</answer>".len();
        for cut in (closed_at..=full.len()).filter(|&i| full.is_char_boundary(i)) {
            let part = parse_visual_blocks(&full[..cut]);
            assert_eq!(part[0], done[0], "cut at {cut}");
        }
        // Before that, the streaming answer shows what it has so far.
        let part = parse_visual_blocks(&full[..10]);
        assert_eq!(part, vec![VisualBlock::Answer("Ye".into())]);
    }

    /// Plan Phase 16 budget: a 5,000-token answer parses well under the 16 ms frame budget.
    #[test]
    fn parsing_a_long_answer_is_fast() {
        let unit = "<steps>\n1. Write $E = mc^2$ and **bold** text.\n2. Next\n</steps>\nSome prose with $x^2$ and a [link](https://example.com).\n\n<callout type=\"tip\">Tip text</callout>\n";
        let big = unit.repeat(20_000 / unit.len() * 4); // about 20,000 chars = 5,000 tokens
        let t = std::time::Instant::now();
        for _ in 0..10 {
            std::hint::black_box(parse_visual_blocks(&big));
        }
        let per = t.elapsed() / 10;
        // About 25 ms in a debug build and under 3 ms in release (measured); the release
        // figure is what users see.
        let limit = if cfg!(debug_assertions) { 80 } else { 16 };
        assert!(per < std::time::Duration::from_millis(limit), "{per:?}");
    }

    #[test]
    fn never_panics_on_arbitrary_input() {
        // A small deterministic fuzz: random slices of markup, unicode, and broken tags.
        let atoms = [
            "<answer>",
            "</answer>",
            "<card title=\"",
            "\">",
            "<compare>",
            "<steps>",
            "1. ",
            "<formula>",
            "<tex>",
            "</tex>",
            "$$",
            "$",
            "\\(",
            "\\)",
            "\\[",
            "<svg",
            "</svg>",
            "<quiz><q>",
            "</a>",
            "```",
            "`",
            "é",
            "😀",
            "数学",
            "<",
            ">",
            "/",
            "\n",
            "<layout ",
            "size=\"s\"/>",
            "<hl>",
            "</hl>",
            "<badge>",
            "<keypoints>",
            "- ",
        ];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        for _ in 0..4000 {
            let mut s = String::new();
            for _ in 0..(seed % 24) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                s.push_str(atoms[(seed % atoms.len() as u64) as usize]);
            }
            let _ = parse_with_layout(&s);
        }
    }
}
