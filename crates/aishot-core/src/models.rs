//! Model discovery for each CLI provider (cheap, cached by the caller).

use std::path::Path;
use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::cli_registry::CliId;
use crate::error::{AiError, AiResult};
use crate::process;
use crate::providers::ModelInfo;

const LIST_TIMEOUT: Duration = Duration::from_secs(20);

pub async fn list_cli_models(id: CliId, bin: &Path) -> AiResult<Vec<ModelInfo>> {
    let models = match id {
        CliId::OpenCode => opencode(bin).await,
        CliId::ClaudeCode => vec![
            ModelInfo::new("haiku", "Claude Haiku (fastest)"),
            ModelInfo::new("sonnet", "Claude Sonnet"),
            ModelInfo::new("opus", "Claude Opus"),
        ],
        CliId::Codex => codex(),
        CliId::Antigravity => antigravity(bin).await,
        CliId::Grok => grok(bin).await,
        CliId::Copilot => vec![ModelInfo::new("", "Copilot default")],
    };
    if models.is_empty() {
        return Err(AiError::new(
            crate::error::ErrorKind::ModelUnavailable,
            "No models found.",
            "Sign in first, then refresh models.",
        ));
    }
    Ok(models)
}

async fn lines_of(bin: &Path, args: &[&str]) -> Vec<String> {
    match process::run_argv(bin, args, LIST_TIMEOUT).await {
        Ok(out) if !out.timed_out => {
            let ansi = Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap();
            ansi.replace_all(&out.combined(), "")
                .split(['\r', '\n'])
                .map(|l| {
                    l.trim()
                        .trim_start_matches(|c: char| "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏*- ".contains(c))
                        .trim()
                        .to_string()
                })
                .filter(|l| !l.is_empty())
                .collect()
        }
        _ => Vec::new(),
    }
}

async fn opencode(bin: &Path) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    for line in lines_of(bin, &["models"]).await {
        if let Some((provider, model)) = line.split_once('/') {
            if !provider.contains(' ') && !model.is_empty() && !model.contains(' ') {
                out.push(ModelInfo::new(
                    line.clone(),
                    format!("{model} ({provider})"),
                ));
            }
        }
    }
    out
}

fn codex() -> Vec<ModelInfo> {
    let home = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")));
    let mut out = Vec::new();
    if let Some(cache) = home.map(|h| h.join("models_cache.json")) {
        if let Ok(raw) = std::fs::read_to_string(cache) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                for m in v
                    .get("models")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(slug) = m
                        .get("slug")
                        .or_else(|| m.get("id"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let name = m
                        .get("display_name")
                        .and_then(Value::as_str)
                        .unwrap_or(slug);
                    let vision = m
                        .get("input_modalities")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().any(|x| x == "image"))
                        .unwrap_or(true);
                    out.push(ModelInfo {
                        id: slug.into(),
                        name: name.into(),
                        supports_vision: vision,
                    });
                }
            }
        }
    }
    if out.is_empty() {
        out.push(ModelInfo::new("", "Codex default (from your config)"));
    }
    out
}

async fn antigravity(bin: &Path) -> Vec<ModelInfo> {
    parse_antigravity(&lines_of(bin, &["models"]).await)
}

/// `agy models` prints `id<TAB>Display name` per line (older builds padded with spaces), after a
/// "Fetching available models..." line on stderr.
fn parse_antigravity(lines: &[String]) -> Vec<ModelInfo> {
    let re = Regex::new(r"^([A-Za-z0-9._:-]+)(?:\t+|\s{2,})(.+)$").unwrap();
    let mut out: Vec<ModelInfo> = Vec::new();
    for l in lines {
        if l.to_lowercase().starts_with("fetching") {
            continue;
        }
        if let Some(c) = re.captures(l) {
            if !out.iter().any(|m| m.id == c[1]) {
                out.push(ModelInfo::new(&c[1], c[2].trim()));
            }
        }
    }
    out
}

async fn grok(bin: &Path) -> Vec<ModelInfo> {
    let re = Regex::new(r"^(grok[A-Za-z0-9._:-]*)").unwrap();
    let mut out: Vec<ModelInfo> = Vec::new();
    for l in lines_of(bin, &["models"]).await {
        if let Some(c) = re.captures(&l) {
            let id = c[1].to_string();
            if !out.iter().any(|m| m.id == id) {
                let name = if l.contains("(default)") {
                    format!("{id} (default)")
                } else {
                    id.clone()
                };
                out.push(ModelInfo::new(id, name));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(raw: &str) -> Vec<String> {
        raw.lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    #[test]
    fn antigravity_models_are_parsed_from_tab_separated_output() {
        // Real `agy models` output on Windows (Dec 2026).
        let out = "Fetching available models...\n\
                   gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
                   gemini-4-hydrogen-xhigh\tGemini 4 Hydrogen (XHigh)\n\
                   gemini-4-hydrogen-medium\tGemini 4 Hydrogen (Medium)\n\
                   gemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n";
        let models = parse_antigravity(&lines(out));
        let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "gemini-4-hydrogen-high",
                "gemini-4-hydrogen-xhigh",
                "gemini-4-hydrogen-medium",
                "gemini-4-hydrogen-low"
            ]
        );
        assert_eq!(models[0].name, "Gemini 4 Hydrogen (High)");
    }

    #[test]
    fn antigravity_space_padded_output_still_parses() {
        let models = parse_antigravity(&lines("gemini-3-pro    Gemini 3 Pro\n"));
        assert_eq!(models[0].id, "gemini-3-pro");
        assert_eq!(models[0].name, "Gemini 3 Pro");
    }
}
