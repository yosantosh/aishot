//! Remove secrets from text before it is sent to any LLM provider.
//!
//! Each rule replaces a match with `[REDACTED <kind>]` so the model still sees that something
//! was there. Rules are ordered from most to least specific so a private key block is removed
//! whole before the generic token rule sees its lines.

use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RedactionKind {
    PrivateKey,
    ApiKey,
    Jwt,
    Password,
    CardNumber,
    OneTimeCode,
    ConnectionString,
}

impl RedactionKind {
    fn label(self) -> &'static str {
        match self {
            Self::PrivateKey => "private key",
            Self::ApiKey => "API key",
            Self::Jwt => "token",
            Self::Password => "password",
            Self::CardNumber => "card number",
            Self::OneTimeCode => "one-time code",
            Self::ConnectionString => "connection string",
        }
    }
}

/// Result of a redaction pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redaction {
    pub text: String,
    /// What was removed, in order of the rules (not of position); used for the
    /// "what was sent" view. Never contains the secret itself.
    pub removed: Vec<RedactionKind>,
}

struct Rule {
    kind: RedactionKind,
    re: Regex,
    /// Capture group to replace; 0 = the whole match.
    group: usize,
}

fn rule(kind: RedactionKind, pattern: &str, group: usize) -> Rule {
    Rule {
        kind,
        re: Regex::new(pattern).expect("static redaction pattern"),
        group,
    }
}

static RULES: Lazy<Vec<Rule>> = Lazy::new(|| {
    use RedactionKind::*;
    vec![
        // A selection may cut off the END line, so an unterminated block runs to the end.
        rule(
            PrivateKey,
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
            0,
        ),
        // Provider keys with known prefixes: OpenAI/Anthropic (sk-), xAI, Google, GitHub, Slack,
        // AWS access key ids, Stripe.
        // Starts at a non-alphanumeric boundary (not `\b`), so `MY_sk-…` and `X=sk-…` match too.
        rule(
            ApiKey,
            r"(?:^|[^A-Za-z0-9])((?:sk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}|xai-[A-Za-z0-9]{20,}|AIza[0-9A-Za-z_\-]{30,}|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}|xox[abprs]-[A-Za-z0-9\-]{10,}|AKIA[0-9A-Z]{16}|[rs]k_(?:live|test)_[A-Za-z0-9]{20,}|npm_[A-Za-z0-9]{30,}|glpat-[A-Za-z0-9_\-]{20,}|hf_[A-Za-z0-9]{30,}))",
            1,
        ),
        // `Authorization: Bearer <opaque token>`.
        rule(Jwt, r"(?i)\bbearer\s+([A-Za-z0-9._~+/\-]{20,}=*)", 1),
        // AWS secret access key next to its label.
        rule(
            ApiKey,
            r#"(?i)aws_?secret_?access_?key\W{0,4}["']?([A-Za-z0-9/+]{40})"#,
            1,
        ),
        rule(
            Jwt,
            r"\beyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\b",
            0,
        ),
        rule(
            ConnectionString,
            r"\b[a-z][a-z0-9+.\-]*://[^\s:/@]+:([^\s@/]{3,})@",
            1,
        ),
        // `password: x`, `pwd=x`, `api_key = "x"`, `secret: x`, `token=x`.
        rule(
            Password,
            r#"(?i)\b(?:pass(?:words?|wd)?|pwd|secrets?|api[_\-]?keys?|access[_\-]?tokens?|auth[_\-]?tokens?|client[_\-]?secrets?)\b\s*[:=]\s*["']?([^\s"',;]{4,})"#,
            1,
        ),
        rule(
            OneTimeCode,
            r"(?i)\b(?:otp|one[\s\-]?time\s+(?:pass(?:word|code)?|code)|verification\s+code|security\s+code|2fa\s+code|passcode)\b[^0-9\n]{0,20}([0-9]{4,8})\b",
            1,
        ),
        rule(CardNumber, r"\b(?:\d[ \-]?){12,18}\d\b", 0),
    ]
});

/// Luhn checksum, so random 16-digit numbers (order ids, phone lists) are not redacted.
fn luhn_valid(candidate: &str) -> bool {
    let digits: Vec<u32> = candidate.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| {
            if i % 2 == 1 {
                let x = d * 2;
                if x > 9 {
                    x - 9
                } else {
                    x
                }
            } else {
                d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// Redact secrets from `input`.
pub fn redact(input: &str) -> Redaction {
    let mut text = input.to_string();
    let mut removed = Vec::new();
    for r in RULES.iter() {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        let mut hit = false;
        for caps in r.re.captures_iter(&text) {
            let Some(m) = caps.get(r.group) else { continue };
            if r.kind == RedactionKind::CardNumber && !luhn_valid(m.as_str()) {
                continue;
            }
            out.push_str(&text[last..m.start()]);
            out.push_str("[REDACTED ");
            out.push_str(r.kind.label());
            out.push(']');
            last = m.end();
            hit = true;
        }
        if hit {
            out.push_str(&text[last..]);
            text = out;
            removed.push(r.kind);
        }
    }
    Redaction { text, removed }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<RedactionKind> {
        redact(s).removed
    }

    #[test]
    fn removes_provider_api_keys() {
        let cases = [
            "key sk-proj-abcdefghijklmnopqrstuvwxyz012345",
            "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "xai-ABCDEFGHIJKLMNOPQRSTUVWX1234",
            "AIzaSyA1234567890abcdefghijklmnopqrstu",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "AKIAABCDEFGHIJKLMNOP",
            "sk_live_51Habcdefghijklmnopqrst",
        ];
        for c in cases {
            let r = redact(c);
            assert_eq!(r.removed, vec![RedactionKind::ApiKey], "{c}");
            assert!(r.text.contains("[REDACTED API key]"), "{c}");
        }
    }

    #[test]
    fn removes_private_key_block_whole() {
        let s = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmU\nmore\n-----END OPENSSH PRIVATE KEY-----\nafter";
        let r = redact(s);
        assert_eq!(r.text, "before\n[REDACTED private key]\nafter");
    }

    #[test]
    fn removes_password_value_but_keeps_label() {
        let r = redact("login: bob\npassword: hunter2!!\napi_key = \"abcd1234\"");
        assert!(r.text.contains("password: [REDACTED password]"));
        assert!(r.text.contains("api_key = \"[REDACTED password]\""));
        assert!(r.text.contains("login: bob"));
    }

    #[test]
    fn removes_connection_string_password_only() {
        let r = redact("postgres://admin:s3cretpw@db.example.com:5432/app");
        assert_eq!(
            r.text,
            "postgres://admin:[REDACTED connection string]@db.example.com:5432/app"
        );
    }

    #[test]
    fn removes_jwt() {
        let r = redact("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U");
        assert!(r.removed.contains(&RedactionKind::Jwt));
    }

    #[test]
    fn removes_valid_card_numbers_only() {
        assert_eq!(
            kinds("card 4111 1111 1111 1111 exp"),
            vec![RedactionKind::CardNumber]
        );
        assert!(kinds("order 1234 5678 9012 3456").is_empty());
    }

    #[test]
    fn removes_one_time_codes() {
        let r = redact("Your verification code is 482913. It expires in 10 minutes.");
        assert_eq!(
            r.text,
            "Your verification code is [REDACTED one-time code]. It expires in 10 minutes."
        );
    }

    #[test]
    fn review_gaps_are_covered() {
        let truncated = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA1234";
        assert_eq!(redact(truncated).text, "[REDACTED private key]");
        assert!(redact("passwords: hunter22")
            .text
            .contains("[REDACTED password]"));
        assert!(redact("MY_sk-proj-abcdefghijklmnopqrstuvwx1234")
            .text
            .contains("[REDACTED API key]"));
        assert!(redact("npm_abcdefghijklmnopqrstuvwxyz0123456789")
            .text
            .contains("[REDACTED API key]"));
        let bearer = redact("Authorization: Bearer abcDEF123456789xyzABC0987654321");
        assert!(bearer.text.contains("Bearer [REDACTED token]"));
        let aws = redact("aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");
        assert!(aws.text.contains("[REDACTED API key]"));
    }

    #[test]
    fn leaves_normal_text_alone() {
        let s = "The mitochondria is the powerhouse of the cell. Call me at 3pm, room 1204.";
        let r = redact(s);
        assert_eq!(r.text, s);
        assert!(r.removed.is_empty());
    }

    #[test]
    fn leaves_ordinary_words_like_password_reset_alone() {
        let s = "Click the password reset link to choose a new password.";
        assert_eq!(redact(s).text, s);
    }
}
