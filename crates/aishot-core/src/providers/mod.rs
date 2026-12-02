//! LLM providers: CLI agents (OpenCode, Claude Code, Codex, Antigravity, Grok, Copilot) and
//! OpenAI-compatible HTTP APIs (OpenAI, OpenRouter, Groq, Gemini, Ollama, LM Studio, custom).

pub mod caps;
pub mod cli;
pub mod openai_compat;
pub mod stream;

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

use crate::error::AiResult;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub supports_vision: bool,
}

impl ModelInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            supports_vision: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TurnRequest {
    pub model: String,
    pub prompt: String,
    /// Short system/instruction text (used where the provider supports one)
    pub system: String,
    pub images: Vec<PathBuf>,
    /// Provider-side conversation id to resume (CLI agents); empty = new conversation
    pub resume_id: String,
    /// Cap on generated tokens where supported (0 = provider default)
    pub max_tokens: u32,
    /// Prefer low latency: lower reasoning effort, no agent tools, skip heavy user config
    pub fast: bool,
    /// Reasoning effort picked by the user; `None` = provider default.
    pub effort: Option<crate::config::Effort>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TurnEvent {
    Status(String),
    Delta(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnOutput {
    pub text: String,
    /// Provider conversation id for follow-ups
    pub resume_id: String,
    pub first_token_ms: Option<u64>,
    pub total_ms: u64,
}

/// Cancellation signal shared between the caller and a running turn.
#[derive(Clone)]
pub struct Cancel(pub watch::Receiver<bool>);

impl Cancel {
    pub fn pair() -> (watch::Sender<bool>, Cancel) {
        let (tx, rx) = watch::channel(false);
        (tx, Cancel(rx))
    }
    pub fn never() -> Cancel {
        let (tx, rx) = watch::channel(false);
        std::mem::forget(tx);
        Cancel(rx)
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
    pub async fn cancelled(&mut self) {
        while !*self.0.borrow() {
            if self.0.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

pub type EventSink = mpsc::UnboundedSender<TurnEvent>;

#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    async fn list_models(&self) -> AiResult<Vec<ModelInfo>>;
    /// Stream one turn. Deltas go to `events`; the final text is returned.
    async fn run_turn(
        &self,
        req: TurnRequest,
        events: EventSink,
        cancel: Cancel,
    ) -> AiResult<TurnOutput>;
}

pub type DynProvider = Arc<dyn Provider>;
