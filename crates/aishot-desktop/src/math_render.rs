//! Math in answers: LaTeX (`$…$`, `$$…$$`, `\(…\)`, `\[…\]`) typeset with real math glyphs.
//!
//! `latex-rust` (pure Rust, TeX layout, embedded STIX Two Math) turns the formula into SVG,
//! `resvg` rasterizes it at the popup's scale, and the image goes inline in the Markdown text
//! through a [`MarkdownPlugin`]. When a formula can't be typeset (an unsupported command, or
//! one still streaming), it shows as readable Unicode math (`√(2gh)`, `x²`, `α → β`), never as
//! raw LaTeX source.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use gpui_kit::component::text::{
    markdown_ast, InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext,
    MarkdownPlugin,
};
use gpui_kit::{
    div, img, px, App, ImageSource, IntoElement, ParentElement as _, RenderImage, SharedString,
    Styled as _, Window,
};
use once_cell::sync::Lazy;

use crate::theme::{BG_DIAGRAM, BORDER_SUBTLE, MATH_INK};

/// Longest formula typeset (a model can emit a page of LaTeX; past this it stays text).
const MAX_FORMULA_CHARS: usize = 2_000;
/// Pixels per point at the popup's 2x oversampling, so formulas stay sharp on HiDPI screens.
const OVERSAMPLE: f32 = 2.0;

static FONT: Lazy<Option<latex_rust::MathFont>> =
    Lazy::new(|| latex_rust::MathFont::stix_two_math().ok());

/// Rendered formulas by (source, display, size). Small: a popup shows a few dozen at most.
type Cached = Option<(Arc<RenderImage>, f32, f32, f32)>;
static CACHE: Lazy<Mutex<HashMap<u64, Cached>>> = Lazy::new(|| Mutex::new(HashMap::new()));

fn key(tex: &str, display: bool, size: f32) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tex.hash(&mut h);
    display.hash(&mut h);
    size.to_bits().hash(&mut h);
    h.finish()
}

/// A typeset formula: the image, its size in logical pixels, and its baseline from the top.
#[derive(Clone)]
pub struct Typeset {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
}

/// Typeset `tex` at `font_px` (logical pixels per em). `None` when it can't be typeset.
pub fn typeset(tex: &str, display: bool, font_px: f32) -> Option<Typeset> {
    let tex = tex.trim();
    if tex.is_empty() || tex.chars().count() > MAX_FORMULA_CHARS {
        return None;
    }
    let k = key(tex, display, font_px);
    if let Some(hit) = CACHE.lock().ok()?.get(&k) {
        return hit.clone().map(|(image, width, height, baseline)| Typeset {
            image,
            width,
            height,
            baseline,
        });
    }
    let out = render(tex, display, font_px);
    if let Ok(mut c) = CACHE.lock() {
        if c.len() >= 256 {
            c.clear();
        }
        c.insert(
            k,
            out.as_ref()
                .map(|t| (t.image.clone(), t.width, t.height, t.baseline)),
        );
    }
    out
}

fn render(tex: &str, display: bool, font_px: f32) -> Option<Typeset> {
    use latex_rust::{latex_to_svg, Color, Dim, SvgOptions};
    let font = FONT.as_ref()?;
    let mut opts = SvgOptions::new();
    // The SVG is in points; 1 em = `font_px` logical pixels = `font_px` points here, so one
    // SVG unit is one logical pixel.
    opts.font_size_pt = Dim::from_i64(font_px.round().max(6.0) as i64);
    let (r, g, b) = (
        ((MATH_INK >> 16) & 0xff) as u8,
        ((MATH_INK >> 8) & 0xff) as u8,
        (MATH_INK & 0xff) as u8,
    );
    opts.color = Color::rgb(r, g, b);
    opts.display = display;
    let svg = latex_to_svg(tex, font, &opts).ok()?;
    let (w, h) = svg_size(&svg)?;
    let image = crate::svg_render::svg_to_render_image(&svg, (w * OVERSAMPLE).ceil() as u32)?;
    // The math axis sits near the middle; for inline text the baseline is about 78% down a
    // formula of normal height. Taller formulas (fractions) center on the line instead.
    let baseline = if h <= font_px * 1.45 {
        h * 0.78
    } else {
        h / 2.0 + font_px * 0.3
    };
    Some(Typeset {
        image,
        width: w,
        height: h,
        baseline,
    })
}

/// `width="11.7pt" height="10.1pt"` of the SVG root, in points.
fn svg_size(svg: &str) -> Option<(f32, f32)> {
    // Skip the `<?xml …?>` declaration: the root's attributes are on `<svg …>`.
    let start = svg.find("<svg")?;
    let head = &svg[start..start + svg[start..].find('>')? + 1];
    let num = |name: &str| -> Option<f32> {
        let i = head.find(&format!("{name}=\""))? + name.len() + 2;
        let v = &head[i..];
        let end = v.find('"')?;
        v[..end].trim_end_matches("pt").parse().ok()
    };
    Some((num("width")?, num("height")?))
}

// ----------------------------------------------------------------------
// Delimiters: models write `\(…\)` and `\[…\]` as often as `$…$`. Markdown only knows the
// dollar forms, so the others are rewritten first (outside code).
// ----------------------------------------------------------------------

/// Rewrite `\(x\)` to `$x$` and `\[x\]` to `$$x$$` (own lines), outside code spans and fences.
/// A lone `$` in prose followed by a digit ("$5 and $10") is left for the Markdown parser,
/// which keeps unclaimed math literal.
pub fn normalize_delimiters(md: &str) -> String {
    let mut out = String::with_capacity(md.len() + 16);
    let mut in_fence = false;
    for (i, line) in md.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(line);
            continue;
        }
        out.push_str(&normalize_line(line));
    }
    // `$$` on the same line as text is block math only on its own line in CommonMark: put a
    // lone `$$ … $$` that fills a line on separate lines.
    out
}

fn normalize_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    let mut in_code = false;
    while let Some((i, c)) = chars.next() {
        if c == '`' {
            in_code = !in_code;
            out.push(c);
            continue;
        }
        if !in_code && c == '\\' {
            match chars.peek().map(|(_, n)| *n) {
                Some('(') => {
                    if let Some(end) = line[i + 2..].find("\\)") {
                        out.push('$');
                        out.push_str(line[i + 2..i + 2 + end].trim());
                        out.push('$');
                        // Skip to after `\)`.
                        let stop = i + 2 + end + 2;
                        while chars.peek().is_some_and(|(j, _)| *j < stop) {
                            chars.next();
                        }
                        continue;
                    }
                }
                Some('[') => {
                    if let Some(end) = line[i + 2..].find("\\]") {
                        let inner = line[i + 2..i + 2 + end].trim();
                        out.push_str("\n$$\n");
                        out.push_str(inner);
                        out.push_str("\n$$\n");
                        let stop = i + 2 + end + 2;
                        while chars.peek().is_some_and(|(j, _)| *j < stop) {
                            chars.next();
                        }
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(c);
    }
    // A line that was only `\[…\]` is just the block.
    if line.trim().starts_with("\\[") && line.trim().ends_with("\\]") {
        return out.trim().to_string();
    }
    // `$$x$$` alone on a line (models often write it so) becomes a block.
    let t = out.trim();
    if t.len() > 4 && t.starts_with("$$") && t.ends_with("$$") && !t[2..t.len() - 2].contains("$$")
    {
        return format!("$$\n{}\n$$", t[2..t.len() - 2].trim());
    }
    out
}

// ----------------------------------------------------------------------
// Unicode fallback
// ----------------------------------------------------------------------

#[rustfmt::skip]
const SYMBOLS: &[(&str, &str)] = &[
    ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"), ("epsilon", "ϵ"),
    ("varepsilon", "ε"), ("zeta", "ζ"), ("eta", "η"), ("theta", "θ"), ("vartheta", "ϑ"),
    ("iota", "ι"), ("kappa", "κ"), ("lambda", "λ"), ("mu", "μ"), ("nu", "ν"), ("xi", "ξ"),
    ("pi", "π"), ("varpi", "ϖ"), ("rho", "ρ"), ("sigma", "σ"), ("tau", "τ"), ("upsilon", "υ"),
    ("phi", "ϕ"), ("varphi", "φ"), ("chi", "χ"), ("psi", "ψ"), ("omega", "ω"),
    ("Gamma", "Γ"), ("Delta", "Δ"), ("Theta", "Θ"), ("Lambda", "Λ"), ("Xi", "Ξ"), ("Pi", "Π"),
    ("Sigma", "Σ"), ("Upsilon", "Υ"), ("Phi", "Φ"), ("Psi", "Ψ"), ("Omega", "Ω"),
    ("times", "×"), ("cdot", "·"), ("div", "÷"), ("pm", "±"), ("mp", "∓"), ("ast", "∗"),
    ("le", "≤"), ("leq", "≤"), ("ge", "≥"), ("geq", "≥"), ("neq", "≠"), ("ne", "≠"),
    ("approx", "≈"), ("equiv", "≡"), ("sim", "∼"), ("simeq", "≃"), ("cong", "≅"),
    ("propto", "∝"), ("ll", "≪"), ("gg", "≫"),
    ("infty", "∞"), ("partial", "∂"), ("nabla", "∇"), ("hbar", "ℏ"), ("ell", "ℓ"),
    ("sum", "∑"), ("prod", "∏"), ("int", "∫"), ("iint", "∬"), ("oint", "∮"),
    ("in", "∈"), ("notin", "∉"), ("subset", "⊂"), ("subseteq", "⊆"), ("supset", "⊃"),
    ("cup", "∪"), ("cap", "∩"), ("emptyset", "∅"), ("varnothing", "∅"),
    ("forall", "∀"), ("exists", "∃"), ("neg", "¬"), ("land", "∧"), ("lor", "∨"),
    ("to", "→"), ("rightarrow", "→"), ("leftarrow", "←"), ("Rightarrow", "⇒"),
    ("Leftarrow", "⇐"), ("leftrightarrow", "↔"), ("Leftrightarrow", "⇔"), ("implies", "⟹"),
    ("iff", "⟺"), ("mapsto", "↦"), ("uparrow", "↑"), ("downarrow", "↓"),
    ("perp", "⊥"), ("parallel", "∥"), ("angle", "∠"), ("degree", "°"), ("circ", "∘"),
    ("cdots", "⋯"), ("ldots", "…"), ("dots", "…"), ("vdots", "⋮"),
    ("langle", "⟨"), ("rangle", "⟩"), ("lfloor", "⌊"), ("rfloor", "⌋"),
    ("lceil", "⌈"), ("rceil", "⌉"), ("prime", "′"), ("therefore", "∴"), ("because", "∵"),
    ("quad", "  "), ("qquad", "    "), (",", " "), (";", " "), (":", " "), ("!", ""),
    ("{", "{"), ("}", "}"), ("%", "%"), ("$", "$"), ("&", "&"), ("_", "_"), ("#", "#"),
    ("left", ""), ("right", ""), ("big", ""), ("Big", ""), ("bigg", ""), ("displaystyle", ""),
];

#[rustfmt::skip]
const SUPERS: &[(char, char)] = &[
    ('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'),
    ('7', '⁷'), ('8', '⁸'), ('9', '⁹'), ('+', '⁺'), ('-', '⁻'), ('=', '⁼'), ('(', '⁽'),
    (')', '⁾'), ('−', '⁻'), ('n', 'ⁿ'), ('i', 'ⁱ'), ('x', 'ˣ'), ('y', 'ʸ'), ('a', 'ᵃ'), ('b', 'ᵇ'),
    ('c', 'ᶜ'), ('d', 'ᵈ'), ('e', 'ᵉ'), ('k', 'ᵏ'), ('m', 'ᵐ'), ('t', 'ᵗ'), ('T', 'ᵀ'),
];
#[rustfmt::skip]
const SUBS: &[(char, char)] = &[
    ('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'),
    ('7', '₇'), ('8', '₈'), ('9', '₉'), ('+', '₊'), ('-', '₋'), ('=', '₌'), ('(', '₍'),
    (')', '₎'), ('−', '₋'), ('a', 'ₐ'), ('e', 'ₑ'), ('i', 'ᵢ'), ('j', 'ⱼ'), ('k', 'ₖ'), ('n', 'ₙ'),
    ('o', 'ₒ'), ('r', 'ᵣ'), ('t', 'ₜ'), ('x', 'ₓ'),
];

/// Readable Unicode form of a LaTeX formula: `\frac{a}{b}` → `(a)/(b)`, `\sqrt{x}` → `√(x)`,
/// `x^2` → `x²`, `\alpha` → `α`. Used when typesetting fails, and as the copied text.
pub fn to_unicode(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut i = 0;
    let out = convert(&chars, &mut i, None);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A `{…}` group (or one token) at `i`, converted.
fn group(chars: &[char], i: &mut usize) -> String {
    while *i < chars.len() && chars[*i] == ' ' {
        *i += 1;
    }
    if *i >= chars.len() {
        return String::new();
    }
    if chars[*i] == '{' {
        *i += 1;
        return convert(chars, i, Some('}'));
    }
    if chars[*i] == '\\' {
        let mut j = *i;
        let s = command(chars, &mut j);
        *i = j;
        return s;
    }
    let c = chars[*i];
    *i += 1;
    c.to_string()
}

fn command(chars: &[char], i: &mut usize) -> String {
    *i += 1; // the backslash
    let start = *i;
    if *i < chars.len() && !chars[*i].is_ascii_alphabetic() {
        *i += 1;
    } else {
        while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
            *i += 1;
        }
    }
    let name: String = chars[start..*i].iter().collect();
    match name.as_str() {
        "frac" | "dfrac" | "tfrac" => {
            let a = group(chars, i);
            let b = group(chars, i);
            let wrap = |s: &str| {
                if s.chars().count() <= 1 || s.chars().all(|c| c.is_alphanumeric()) {
                    s.to_string()
                } else {
                    format!("({s})")
                }
            };
            format!("{}⁄{}", wrap(&a), wrap(&b))
        }
        "sqrt" => {
            let mut root = String::new();
            if *i < chars.len() && chars[*i] == '[' {
                *i += 1;
                root = convert(chars, i, Some(']'));
            }
            let body = group(chars, i);
            let sign = match root.as_str() {
                "3" => "∛",
                "4" => "∜",
                _ => "√",
            };
            if body.chars().count() <= 1 {
                format!("{sign}{body}")
            } else {
                format!("{sign}({body})")
            }
        }
        "text" | "mathrm" | "textrm" | "mathit" | "mathbf" | "boldsymbol" | "operatorname"
        | "mathsf" | "mathtt" | "textbf" | "textit" => group(chars, i),
        "mathbb" => {
            let g = group(chars, i);
            g.chars()
                .map(|c| match c {
                    'R' => 'ℝ',
                    'N' => 'ℕ',
                    'Z' => 'ℤ',
                    'Q' => 'ℚ',
                    'C' => 'ℂ',
                    'P' => 'ℙ',
                    c => c,
                })
                .collect()
        }
        "vec" | "overrightarrow" => format!("{}⃗", group(chars, i)),
        "hat" => format!("{}̂", group(chars, i)),
        "bar" | "overline" => format!("{}̄", group(chars, i)),
        "dot" => format!("{}̇", group(chars, i)),
        "tilde" => format!("{}̃", group(chars, i)),
        "begin" | "end" => {
            // Environment name: dropped; `&` and `\\` inside become spacing and "; ".
            let _ = group(chars, i);
            String::new()
        }
        "\\" => "; ".into(),
        "sin" | "cos" | "tan" | "log" | "ln" | "exp" | "lim" | "max" | "min" | "det" | "sec"
        | "csc" | "cot" | "arcsin" | "arccos" | "arctan" | "sinh" | "cosh" | "tanh" | "gcd"
        | "sup" | "inf" | "arg" | "deg" => format!("{name} "),
        _ => SYMBOLS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| s.to_string())
            .unwrap_or(name),
    }
}

fn script(s: &str, table: &[(char, char)], mark: char) -> String {
    let mapped: Option<String> = s
        .chars()
        .map(|c| table.iter().find(|(a, _)| *a == c).map(|(_, b)| *b))
        .collect();
    match mapped {
        Some(m) if !s.is_empty() => m,
        _ if s.chars().count() == 1 => format!("{mark}{s}"),
        _ => format!("{mark}({s})"),
    }
}

fn convert(chars: &[char], i: &mut usize, until: Option<char>) -> String {
    let mut out = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if Some(c) == until {
            *i += 1;
            break;
        }
        match c {
            '\\' => out.push_str(&command(chars, i)),
            '^' => {
                *i += 1;
                let g = group(chars, i);
                out.push_str(&script(&g, SUPERS, '^'));
            }
            '_' => {
                *i += 1;
                let g = group(chars, i);
                out.push_str(&script(&g, SUBS, '_'));
            }
            '{' => {
                *i += 1;
                out.push_str(&convert(chars, i, Some('}')));
            }
            '}' => *i += 1,
            '&' => {
                out.push(' ');
                *i += 1;
            }
            '~' => {
                out.push(' ');
                *i += 1;
            }
            '-' => {
                out.push('−');
                *i += 1;
            }
            '*' => {
                out.push('·');
                *i += 1;
            }
            c => {
                out.push(c);
                *i += 1;
            }
        }
    }
    out
}

// ----------------------------------------------------------------------
// Markdown plugins
// ----------------------------------------------------------------------

/// Data of a math node: the LaTeX source.
#[derive(Clone)]
struct Formula(String);

/// Inline `$…$`: typeset into the line, aligned on the text baseline.
pub struct InlineMath;

impl MarkdownPlugin for InlineMath {
    fn name(&self) -> &str {
        "aishot-inline-math"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::InlineMath(m) = node else {
            return None;
        };
        // "$5 and $10": a price, not math (digits and spaces only, no operators).
        if looks_like_money(&m.value) {
            return None;
        }
        Some(
            MarkdownNode::new(self.name().to_string(), Formula(m.value.clone()))
                .text(to_unicode(&m.value))
                .markdown(format!("${}$", m.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, _w: &mut Window, _cx: &mut App) -> impl IntoElement {
        SharedString::from(node.as_text().to_string())
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<InlineElement> {
        let Formula(tex) = node.data::<Formula>()?;
        let font_px = f32::from(context.font_size());
        let t = typeset(tex, false, font_px)?;
        let el = img(ImageSource::Render(t.image))
            .w(px(t.width))
            .h(px(t.height));
        Some(InlineElement::new(el).with_baseline(px(t.baseline)))
    }
}

/// Block `$$…$$`: typeset in display style, centered in a math panel.
pub struct BlockMath;

impl MarkdownPlugin for BlockMath {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "aishot-block-math"
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Math(m) = node else {
            return None;
        };
        Some(
            MarkdownNode::new(self.name().to_string(), Formula(m.value.clone()))
                .text(to_unicode(&m.value))
                .markdown(format!("$$\n{}\n$$", m.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, _w: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tex = node
            .data::<Formula>()
            .map(|f| f.0.clone())
            .unwrap_or_default();
        math_panel(&tex, node.as_text())
    }
}

/// A display formula on its own: the typeset image, or its Unicode form in the math font.
pub fn math_panel(tex: &str, fallback: &str) -> gpui_kit::AnyElement {
    let panel = div()
        .w_full()
        .flex()
        .justify_center()
        .px_3()
        .py_2p5()
        .rounded(px(10.0))
        .bg(gpui_kit::rgb(BG_DIAGRAM))
        .border_1()
        .border_color(gpui_kit::rgb(BORDER_SUBTLE));
    match typeset(tex, true, 17.0) {
        Some(t) => panel
            .child(
                img(ImageSource::Render(t.image))
                    .w(px(t.width))
                    .h(px(t.height)),
            )
            .into_any_element(),
        None => panel
            .child(
                div()
                    .text_color(gpui_kit::rgb(MATH_INK))
                    .child(SharedString::from(if fallback.is_empty() {
                        to_unicode(tex)
                    } else {
                        fallback.to_string()
                    })),
            )
            .into_any_element(),
    }
}

fn looks_like_money(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && t.chars().next().is_some_and(|c| c.is_ascii_digit())
        && t.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | ',' | '.') || c.is_alphabetic())
        && t.split_whitespace().count() > 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_fallback_reads_like_math() {
        assert_eq!(to_unicode(r"v = \sqrt{2gh}"), "v = √(2gh)");
        assert_eq!(to_unicode(r"x^2 + y^{2} = r^2"), "x² + y² = r²");
        assert_eq!(to_unicode(r"\frac{1}{2}mv^2"), "1⁄2mv²");
        assert_eq!(to_unicode(r"\alpha \to \beta"), "α → β");
        assert_eq!(to_unicode(r"a_{n+1} = a_n \cdot r"), "aₙ₊₁ = aₙ · r");
        assert_eq!(to_unicode(r"\int_0^\infty e^{-x} dx"), "∫₀^∞ e⁻ˣ dx");
        assert_eq!(to_unicode(r"\mathbb{R}^n"), "ℝⁿ");
        assert_eq!(to_unicode(r"\frac{a+b}{c}"), "(a+b)⁄c");
        // Never panics on broken input.
        for bad in [r"\frac{1}{", r"x^", r"\sqrt[", "{{{", r"\", "^_^_"] {
            let _ = to_unicode(bad);
        }
    }

    #[test]
    fn delimiters_are_normalized_outside_code() {
        assert_eq!(normalize_delimiters(r"so \(x^2\) is"), "so $x^2$ is");
        assert_eq!(normalize_delimiters(r"\[E = mc^2\]"), "$$\nE = mc^2\n$$");
        assert_eq!(
            normalize_delimiters(r"so \[E = mc^2\] holds"),
            "so \n$$\nE = mc^2\n$$\n holds"
        );
        assert_eq!(normalize_delimiters("$$a+b$$"), "$$\na+b\n$$");
        let code = "```\n\\(not math\\)\n```";
        assert_eq!(normalize_delimiters(code), code);
        assert_eq!(normalize_delimiters(r"`\(x\)` stays"), r"`\(x\)` stays");
    }

    #[test]
    fn real_formulas_typeset() {
        for f in [
            r"v = \sqrt{2gh}",
            r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            r"\nabla \cdot \mathbf{E} = \frac{\rho}{\varepsilon_0}",
        ] {
            let t = typeset(f, true, 16.0).unwrap_or_else(|| panic!("{f}"));
            assert!(t.width > 10.0 && t.height > 8.0, "{f}");
        }
        assert!(typeset(r"\frac{1}{2", false, 14.0).is_none());
        assert!(typeset(&"x+".repeat(2000), false, 14.0).is_none());
    }

    #[test]
    fn money_is_not_math() {
        assert!(looks_like_money("5 and "));
        assert!(!looks_like_money("x^2"));
        assert!(!looks_like_money("2"));
    }
}
