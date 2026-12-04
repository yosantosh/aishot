//! Context planner (Phase 14): decide what supporting context goes with an ask, and keep it
//! within a token budget so the first answer token comes fast.
//!
//! The resolvers gather the best source for the window (file, mail thread, page, window
//! text). The planner then:
//! - picks the recipe for the kind of source (mail, document, web page, code, chat, window
//!   text, screenshot), which says how much of each part matters;
//! - cuts the main text to the budget around the selection (the text nearest the selection
//!   is kept, the far ends go first), keeping headers such as "Subject:" or "Section:";
//! - cuts the open-windows block last-in, first-out: it goes before any main text does;
//! - adds the intent and tone guidance for that recipe to the prompt.
//!
//! Budgets (E20, speed wins ties): Fast about 3,500 text tokens, Accurate about 8,000.

use crate::config::ContextProfile;
use crate::doc_context::CHARS_PER_TOKEN;
use crate::prompt::SourceContext;

/// What kind of context an ask has, from where it came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recipe {
    /// An email and its thread.
    Mail,
    /// A file: PDF, Office, LibreOffice, EPUB, text.
    Document,
    /// Source code.
    Code,
    /// A web page (extension or page snapshot).
    Web,
    /// A chat app.
    Chat,
    /// Text read from the window (accessibility).
    Window,
    /// A screenshot ask with little or no text.
    Screenshot,
}

impl Recipe {
    /// The recipe for a context (`screenshot` for region and click asks).
    pub fn for_context(ctx: &SourceContext, screenshot: bool) -> Self {
        let code_ext = [
            ".rs", ".py", ".js", ".ts", ".tsx", ".jsx", ".go", ".java", ".kt", ".c", ".cpp", ".h",
            ".cs", ".rb", ".php", ".swift", ".sh", ".sql",
        ];
        let app = ctx.app.to_lowercase();
        if ctx.is_email() {
            Self::Mail
        } else if !ctx.file_name.is_empty() {
            let f = ctx.file_name.to_lowercase();
            if code_ext.iter().any(|e| f.ends_with(e)) {
                Self::Code
            } else {
                Self::Document
            }
        } else if !ctx.url.is_empty() || ctx.location.starts_with("web page") {
            Self::Web
        } else if [
            "slack", "discord", "teams", "telegram", "whatsapp", "signal",
        ]
        .iter()
        .any(|c| app.contains(c))
        {
            Self::Chat
        } else if screenshot && ctx.text.trim().is_empty() {
            Self::Screenshot
        } else {
            Self::Window
        }
    }

    /// Share of the budget for the main text; the rest is for the open-windows block.
    fn main_share(self) -> f32 {
        match self {
            // Mail and chat: the thread is the context; other windows rarely matter.
            Self::Mail | Self::Chat => 0.92,
            Self::Document | Self::Code | Self::Web => 0.88,
            Self::Window => 0.85,
            // Screenshots: the images carry the content; windows tell what the user is doing.
            Self::Screenshot => 0.7,
        }
    }

    /// Intent guidance for the model: what the user most likely wants from this kind of
    /// source (E2, infer intent).
    pub fn intent_hint(self) -> &'static str {
        match self {
            Self::Mail => "Likely intents: understand the message, see where the thread stands, or draft a reply.",
            Self::Document => "Likely intents: explain the selected part in the document's context, define a term, solve a problem on the page, or summarize the section.",
            Self::Code => "Likely intents: explain the code, find the bug and give the fix, or explain an error.",
            Self::Web => "Likely intents: explain or summarize what is on the page, define a term, or answer a question about it.",
            Self::Chat => "Likely intents: understand a message, or suggest a reply that fits the conversation's tone.",
            Self::Window => "Likely intents: explain, translate, define, or solve what was selected.",
            Self::Screenshot => "Likely intents: explain what is shown in the selected region, read a chart or diagram, or solve a problem in it.",
        }
    }
}

/// Text token budget for an ask.
pub fn text_budget(profile: ContextProfile) -> usize {
    profile.text_token_budget()
}

fn tokens(s: &str) -> usize {
    s.chars().count().div_ceil(CHARS_PER_TOKEN)
}

/// Lines at the start that describe the text ("Subject:", "From:", "Section:", "Page
/// description:", "[Page 3 …]"): always kept, they cost little and anchor everything else.
fn header_len(text: &str) -> usize {
    let mut end = 0;
    for line in text.split_inclusive('\n').take(8) {
        let t = line.trim();
        let is_header = [
            "Subject:",
            "From:",
            "To:",
            "Date:",
            "Section:",
            "Page description:",
            "Section heading:",
            "Workbook sheets:",
        ]
        .iter()
        .any(|p| t.starts_with(p));
        if is_header {
            end += line.len();
        } else {
            break;
        }
    }
    end
}

/// Cut `text` to `max_tokens`, keeping its header lines and the part nearest `selected`
/// (else the start). Cut ends are marked with "…".
pub fn cut_around(text: &str, selected: &str, max_tokens: usize) -> String {
    if tokens(text) <= max_tokens {
        return text.to_string();
    }
    let head_end = header_len(text);
    let (head, body) = text.split_at(head_end);
    let budget_chars = max_tokens
        .saturating_mul(CHARS_PER_TOKEN)
        .saturating_sub(head.chars().count());
    if budget_chars == 0 {
        return head.chars().take(max_tokens * CHARS_PER_TOKEN).collect();
    }
    let chars: Vec<char> = body.chars().collect();
    if chars.len() <= budget_chars {
        return text.to_string();
    }
    // Where the selection is in the body (case-insensitive, first 60 chars), as a char index.
    let anchor = {
        let probe: String = selected
            .trim()
            .chars()
            .take(60)
            .collect::<String>()
            .to_lowercase();
        if probe.chars().count() >= 3 {
            let low = body.to_lowercase();
            low.find(&probe)
                .map(|b| low[..b].chars().count().min(chars.len()))
        } else {
            None
        }
    };
    let (start, end) = match anchor {
        Some(a) => {
            // Two thirds after the selection: answers need what follows more than what came
            // long before; the selection itself is inside.
            let before = budget_chars / 3;
            let start = a.saturating_sub(before);
            let end = (start + budget_chars).min(chars.len());
            (end.saturating_sub(budget_chars), end)
        }
        None => (0, budget_chars),
    };
    let mid: String = chars[start..end].iter().collect();
    format!(
        "{head}{}{}{}",
        if start > 0 { "… " } else { "" },
        mid.trim(),
        if end < chars.len() { " …" } else { "" }
    )
}

/// What the planner did, for logs and the "what was sent" view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub recipe: Recipe,
    pub budget: usize,
    pub main_tokens: usize,
    pub session_tokens: usize,
    pub main_cut: bool,
    pub session_dropped: bool,
}

/// Fit `ctx` to the profile's budget for this ask. `selected` anchors the cut.
pub fn plan(
    ctx: &mut SourceContext,
    selected: &str,
    profile: ContextProfile,
    screenshot: bool,
) -> Plan {
    let recipe = Recipe::for_context(ctx, screenshot);
    let budget = text_budget(profile);
    let main_cap = (budget as f32 * recipe.main_share()) as usize;
    let before_main = tokens(&ctx.text);
    ctx.text = cut_around(&ctx.text, selected, main_cap);
    let main_tokens = tokens(&ctx.text);
    // The open-windows block gets what is left, at most 600 tokens; it is the first to go.
    let room = budget.saturating_sub(main_tokens).min(600);
    let mut session_dropped = false;
    if tokens(&ctx.session) > room {
        if room < 60 {
            ctx.session.clear();
            session_dropped = true;
        } else {
            // Keep whole lines from the top (the active-window detail, then nearest windows).
            let mut kept = String::new();
            for line in ctx.session.lines() {
                if tokens(&kept) + tokens(line) + 1 > room {
                    break;
                }
                if !kept.is_empty() {
                    kept.push('\n');
                }
                kept.push_str(line);
            }
            ctx.session = kept;
        }
    }
    Plan {
        recipe,
        budget,
        main_tokens,
        session_tokens: tokens(&ctx.session),
        main_cut: main_tokens < before_main,
        session_dropped,
    }
}

/// Tone guidance (E23): match the selection's register instead of always answering formally.
pub const TONE_HINT: &str = "Match the tone of the selected content: if it is a joke, meme, or casual chat, answer with light, friendly humor; if it is formal (legal, academic, work email), stay precise and formal. Never be sarcastic about the user.";

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(text: &str) -> SourceContext {
        SourceContext {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn recipes_follow_the_source() {
        let mut c = ctx("x");
        c.location = "email \"Plan\" (Thunderbird)".into();
        assert_eq!(Recipe::for_context(&c, false), Recipe::Mail);
        let mut c = ctx("x");
        c.file_name = "main.rs".into();
        assert_eq!(Recipe::for_context(&c, false), Recipe::Code);
        c.file_name = "notes.pdf".into();
        assert_eq!(Recipe::for_context(&c, false), Recipe::Document);
        let mut c = ctx("x");
        c.url = "https://example.com".into();
        assert_eq!(Recipe::for_context(&c, false), Recipe::Web);
        let mut c = ctx("x");
        c.app = "Slack".into();
        assert_eq!(Recipe::for_context(&c, false), Recipe::Chat);
        assert_eq!(Recipe::for_context(&ctx(""), true), Recipe::Screenshot);
        assert_eq!(Recipe::for_context(&ctx("x"), false), Recipe::Window);
    }

    #[test]
    fn cut_keeps_headers_and_the_text_around_the_selection() {
        let mut body = String::from("Subject: Budget\nFrom: alex@example.com\n\n");
        for i in 0..400 {
            body.push_str(&format!("Paragraph {i} with some filler words here. "));
        }
        let out = cut_around(&body, "Paragraph 300 with", 400);
        assert!(out.starts_with("Subject: Budget\nFrom: alex@example.com\n"));
        assert!(out.contains("Paragraph 300 with"));
        assert!(!out.contains("Paragraph 10 with"));
        assert!(tokens(&out) <= 400 + 2);
        // No selection: the start is kept.
        let out = cut_around(&body, "", 200);
        assert!(out.contains("Paragraph 0 "));
        // Short text is untouched.
        assert_eq!(cut_around("short", "x", 100), "short");
    }

    #[test]
    fn plan_fits_the_budget_and_drops_windows_first() {
        let mut c = ctx(&"word ".repeat(10_000));
        c.session = "Other open windows:\n- browser: News".repeat(50);
        let p = plan(&mut c, "", ContextProfile::Fast, false);
        assert!(p.main_cut);
        assert!(p.main_tokens + p.session_tokens <= ContextProfile::Fast.text_token_budget());
        // A small context keeps the whole session block.
        let mut c = ctx("A short page.");
        c.session = "Other open windows (front to back):\n- media: Song (spotify)".into();
        let p = plan(&mut c, "", ContextProfile::Fast, false);
        assert!(!p.main_cut && !p.session_dropped);
        assert!(c.session.contains("Song"));
        // Accurate allows more.
        let mut a = ctx(&"word ".repeat(10_000));
        let pa = plan(&mut a, "", ContextProfile::Accurate, false);
        assert!(pa.main_tokens > p.budget);
    }
}
