//! OpenAI-compatible chat-completions provider (OpenAI, OpenRouter, Groq, Gemini, xAI API,
//! Ollama, LM Studio, custom). Streams SSE; one pooled HTTPS client per process.

use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::StreamExt;
use once_cell::sync::Lazy;
use serde_json::{json, Value};

use super::{Cancel, EventSink, ModelInfo, Provider, TurnEvent, TurnOutput, TurnRequest};
use crate::error::{AiError, AiResult, ErrorKind};

static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(8))
        .user_agent("AIShot/0.1")
        .build()
        .expect("http client")
});

#[derive(Debug, Clone, Copy)]
pub struct Preset {
    pub key: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub default_model: &'static str,
    pub needs_key: bool,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        key: "groq",
        name: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        default_model: "meta-llama/llama-4-scout-17b-16e-instruct",
        needs_key: true,
    },
    Preset {
        key: "gemini_openai",
        name: "Google Gemini API",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        default_model: "gemini-2.5-flash",
        needs_key: true,
    },
    Preset {
        key: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        default_model: "google/gemini-2.5-flash",
        needs_key: true,
    },
    Preset {
        key: "xai",
        name: "xAI Grok API",
        base_url: "https://api.x.ai/v1",
        default_model: "grok-4",
        needs_key: true,
    },
    Preset {
        key: "openai",
        name: "OpenAI API",
        base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        needs_key: true,
    },
    Preset {
        key: "ollama",
        name: "Ollama (Local)",
        base_url: "http://127.0.0.1:11434/v1",
        default_model: "",
        needs_key: false,
    },
    Preset {
        key: "lmstudio",
        name: "LM Studio (Local)",
        base_url: "http://127.0.0.1:1234/v1",
        default_model: "",
        needs_key: false,
    },
];

pub struct OpenAiCompat {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
}

impl OpenAiCompat {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
        }
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut r = CLIENT.request(method, format!("{}{}", self.base_url, path));
        if !self.api_key.is_empty() {
            r = r.bearer_auth(&self.api_key);
        }
        r
    }

    fn http_error(&self, status: u16, body: &str) -> AiError {
        AiError::classify(&self.name, "", &format!("HTTP {status}: {body}"))
    }
}

fn image_part(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    };
    Some(
        json!({"type":"image_url","image_url":{"url": format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))}}),
    )
}

#[async_trait::async_trait]
impl Provider for OpenAiCompat {
    fn id(&self) -> &str {
        &self.id
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    async fn list_models(&self) -> AiResult<Vec<ModelInfo>> {
        let resp = self
            .req(reqwest::Method::GET, "/models")
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|e| AiError::classify(&self.name, "", &e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if status >= 400 {
            return Err(self.http_error(status, &text));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| {
            AiError::new(
                ErrorKind::InvalidResponse,
                "Unexpected model list.",
                "Check the Base URL.",
            )
            .with_detail(e.to_string())
        })?;
        Ok(v.get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                m.get("id").and_then(Value::as_str).map(|id| {
                    ModelInfo::new(id, m.get("name").and_then(Value::as_str).unwrap_or(id))
                })
            })
            .collect())
    }

    async fn run_turn(
        &self,
        req: TurnRequest,
        events: EventSink,
        mut cancel: Cancel,
    ) -> AiResult<TurnOutput> {
        if req.model.is_empty() {
            return Err(AiError::new(
                ErrorKind::Config,
                format!("No model selected for {}.", self.name),
                "Choose a model in Settings → Providers.",
            ));
        }
        let _ = events.send(TurnEvent::Status(format!("{}: {}", self.name, req.model)));
        let mut messages = Vec::new();
        if !req.system.is_empty() {
            messages.push(json!({"role":"system","content": req.system}));
        }
        let mut content: Vec<Value> = req.images.iter().filter_map(|p| image_part(p)).collect();
        if content.is_empty() {
            messages.push(json!({"role":"user","content": req.prompt}));
        } else {
            content.push(json!({"type":"text","text": req.prompt}));
            messages.push(json!({"role":"user","content": content}));
        }
        let mut body = json!({"model": req.model, "messages": messages, "stream": true});
        if req.max_tokens > 0 {
            body["max_tokens"] = json!(req.max_tokens);
        }

        let t0 = Instant::now();
        let send = self
            .req(reqwest::Method::POST, "/chat/completions")
            .header("Accept", "text/event-stream")
            .json(&body)
            .send();
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(AiError::cancelled()),
            r = send => r.map_err(|e| AiError::classify(&self.name, "", &e.to_string()))?,
        };
        let status = resp.status().as_u16();
        if status >= 400 {
            let text = resp.text().await.unwrap_or_default();
            return Err(self.http_error(status, &text));
        }

        let mut out = TurnOutput::default();
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();
        'outer: loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(AiError::cancelled()),
                c = tokio::time::timeout(Duration::from_secs(90), stream.next()) => c,
            };
            let chunk = match chunk {
                Err(_) => {
                    return Err(AiError::new(
                        ErrorKind::Timeout,
                        format!("{} stopped responding.", self.name),
                        "Try again.",
                    ))
                }
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(AiError::classify(&self.name, "", &e.to_string())),
                Ok(Some(Ok(b))) => b,
            };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(nl) = buf.find('\n') {
                let line: String = buf.drain(..=nl).collect();
                let line = line.trim();
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    break 'outer;
                }
                let Ok(v) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                if let Some(err) = v.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| err.to_string());
                    return Err(AiError::classify(&self.name, "", &msg));
                }
                if let Some(d) = v
                    .pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                {
                    if !d.is_empty() {
                        if out.first_token_ms.is_none() {
                            out.first_token_ms = Some(t0.elapsed().as_millis() as u64);
                        }
                        out.text.push_str(d);
                        let _ = events.send(TurnEvent::Delta(d.to_string()));
                    }
                }
            }
        }
        out.total_ms = t0.elapsed().as_millis() as u64;
        out.text = out.text.trim().to_string();
        Ok(out)
    }
}
