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
    let re = Regex::new(r"^([A-Za-z0-9._:-]+)\s{2,}(.+)$").unwrap();
    lines_of(bin, &["models"])
        .await
        .into_iter()
        .filter(|l| !l.to_lowercase().starts_with("fetching"))
        .filter_map(|l| re.captures(&l).map(|c| ModelInfo::new(&c[1], c[2].trim())))
        .collect()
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
