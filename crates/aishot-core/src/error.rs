//! User-facing errors: every failure maps to a short message plus a one-line fix.

use serde::Serialize;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    NotInstalled,
    NotSignedIn,
    RateLimited,
    QuotaExceeded,
    ModelUnavailable,
    Network,
    Timeout,
    InvalidResponse,
    Cancelled,
    Config,
    Internal,
}

#[derive(Debug, Clone, Serialize)]
pub struct AiError {
    pub kind: ErrorKind,
    /// One short sentence for the UI, e.g. "Claude Code is not signed in."
    pub message: String,
    /// One short fix, e.g. "Click Sign in, or run `claude auth login`."
    pub fix: String,
    /// Raw detail for logs / an expandable "details" line.
    pub detail: String,
}

impl AiError {
    pub fn new(kind: ErrorKind, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            fix: fix.into(),
            detail: String::new(),
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        let d = detail.into();
        self.detail = d.chars().take(800).collect();
        self
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "Cancelled.", "")
    }

    /// Classify raw CLI/HTTP error text from any provider into a friendly error.
    pub fn classify(provider_name: &str, login_hint: &str, raw: &str) -> Self {
        let low = raw.to_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
        let (kind, msg, fix) = if has(&[
            "not signed in",
            "not logged in",
            "please log in",
            "please login",
            "unauthorized",
            "401",
            "authentication_failed",
            "authentication failed",
            "invalid api key",
            "invalid_api_key",
            "no credentials",
            "403",
            "forbidden",
            "expired token",
            "token expired",
            "re-authenticate",
        ]) {
            (
                ErrorKind::NotSignedIn,
                format!("{provider_name} is not signed in."),
                format!(
                    "Click Sign in{}.",
                    if login_hint.is_empty() {
                        String::new()
                    } else {
                        format!(", or run `{login_hint}`")
                    }
                ),
            )
        } else if has(&[
            "free usage limit",
            "quota",
            "insufficient_quota",
            "billing",
            "credit balance",
            "payment required",
            "402",
        ]) {
            (
                ErrorKind::QuotaExceeded,
                format!("{provider_name} usage limit reached."),
                "Pick another model or provider, or add credit to your account.".to_string(),
            )
        } else if has(&[
            "rate limit",
            "rate_limit",
            "429",
            "too many requests",
            "overloaded",
            "529",
        ]) {
            (
                ErrorKind::RateLimited,
                format!("{provider_name} is busy (rate limited)."),
                "Wait a few seconds and try again, or switch to another model.".to_string(),
            )
        } else if has(&[
            "model not found",
            "unknown model",
            "model_not_found",
            "does not exist",
            "unsupported value",
            "not supported",
            "invalid model",
        ]) {
            (
                ErrorKind::ModelUnavailable,
                format!("This model isn't available on {provider_name}."),
                "Choose a different model in Settings → Providers.".to_string(),
            )
        } else if has(&["timed out", "timeout", "deadline exceeded"]) {
            (
                ErrorKind::Timeout,
                format!("{provider_name} took too long to respond."),
                "Try again, or pick a faster model.".to_string(),
            )
        } else if has(&[
            "connection refused",
            "dns",
            "network",
            "could not resolve",
            "unreachable",
            "tls",
            "connection reset",
            "econnrefused",
            "enotfound",
        ]) {
            (
                ErrorKind::Network,
                format!("Couldn't reach {provider_name}."),
                "Check your internet connection or VPN, then try again.".to_string(),
            )
        } else if has(&[
            "command not found",
            "no such file",
            "is not recognized",
            "cannot find the path",
        ]) {
            (
                ErrorKind::NotInstalled,
                format!("{provider_name} is not installed."),
                "Click Install in Settings → Providers.".to_string(),
            )
        } else {
            (
                ErrorKind::Internal,
                format!("{provider_name} returned an error."),
                "Try again; if it repeats, switch provider or check its Details.".to_string(),
            )
        };
        Self::new(kind, msg, fix).with_detail(raw.trim())
    }
}

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.fix.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{} {}", self.message, self.fix)
        }
    }
}

impl std::error::Error for AiError {}

pub type AiResult<T> = Result<T, AiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_failures() {
        let e = AiError::classify("Grok", "grok login", "Error: Not signed in. To authenticate without a browser, run: grok login --device-code");
        assert_eq!(e.kind, ErrorKind::NotSignedIn);
        assert!(e.fix.contains("grok login"));
        let e = AiError::classify(
            "OpenCode",
            "",
            "Free usage limit reached. Connect a provider or subscribe",
        );
        assert_eq!(e.kind, ErrorKind::QuotaExceeded);
        let e = AiError::classify(
            "Codex",
            "",
            "Unsupported value: 'minimal' is not supported with this model",
        );
        assert_eq!(e.kind, ErrorKind::ModelUnavailable);
        let e = AiError::classify(
            "Claude Code",
            "claude auth login",
            r#"{"error_status":403,"error":"authentication_failed"}"#,
        );
        assert_eq!(e.kind, ErrorKind::NotSignedIn);
        let e = AiError::classify("Groq", "", "HTTP 429: Too Many Requests");
        assert_eq!(e.kind, ErrorKind::RateLimited);
    }
}
