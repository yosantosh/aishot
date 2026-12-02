//! Engine facade used by the desktop apps: provider registry + status, defaults, and running
//! a turn end-to-end (session/history in SQLite, streaming events, friendly errors).

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::mpsc;

use crate::cli_manager::{self, CliState, CliStatus};
use crate::cli_registry::CliId;
use crate::db::{Db, ProviderConfig};
use crate::error::{AiError, AiResult, ErrorKind};
use crate::providers::cli::CliProvider;
use crate::providers::openai_compat::{OpenAiCompat, PRESETS};
use crate::providers::{Cancel, DynProvider, ModelInfo, TurnEvent, TurnOutput, TurnRequest};

/// One row in Settings → Providers (CLI or API), with the single button action.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderRow {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub state: CliState,
    pub version: String,
    pub default_model: String,
    /// "install" | "sign_in" | "retry" | "add_key" | ""
    pub action: String,
    pub install_via: String,
    pub error: Option<AiError>,
}

pub struct Engine {
    pub db: Arc<Db>,
}

pub const KV_DEFAULT_PROVIDER: &str = "active_provider";
pub const KV_SUGGEST_PROVIDER: &str = "suggest_provider";
pub const KV_SUGGEST_MODEL: &str = "suggest_model";

impl Engine {
    pub fn new(db: Arc<Db>) -> Self {
        let e = Self { db };
        e.seed_defaults();
        e
    }

    /// Make sure every CLI and API preset has a provider_configs row (same ids as the Linux daemon).
    fn seed_defaults(&self) {
        let existing: Vec<String> = self.db.providers().into_iter().map(|p| p.id).collect();
        for (order, id) in CliId::ALL.into_iter().enumerate() {
            let key = id.key().to_string();
            if !existing.contains(&key) {
                let _ = self.db.upsert_provider(&ProviderConfig {
                    id: key.clone(),
                    kind: key,
                    display_name: crate::cli_registry::spec(id).display_name.into(),
                    base_url: String::new(),
                    default_model: String::new(),
                    extra: serde_json::json!({}),
                    enabled: true,
                    sort_order: 10 + order as i64 * 10,
                });
            }
        }
    }

    pub fn provider(&self, id: &str) -> AiResult<DynProvider> {
        if let Some(cli) = CliId::from_key(id) {
            return Ok(Arc::new(CliProvider::new(cli)));
        }
        let cfg = self.db.provider(id).ok_or_else(|| {
            AiError::new(
                ErrorKind::Config,
                format!("Unknown provider '{id}'."),
                "Pick a provider in Settings → Providers.",
            )
        })?;
        let key = crate::secrets::get(&cfg.id).unwrap_or_default();
        Ok(Arc::new(OpenAiCompat::new(
            cfg.id,
            cfg.display_name,
            cfg.base_url,
            key,
        )))
    }

    /// Status rows for Settings: all CLIs (checked in parallel) + configured API providers.
    pub async fn provider_rows(&self) -> Vec<ProviderRow> {
        let cfgs = self.db.providers();
        let default_of = |id: &str| {
            cfgs.iter()
                .find(|c| c.id == id)
                .map(|c| c.default_model.clone())
                .unwrap_or_default()
        };
        let mut rows: Vec<ProviderRow> = cli_manager::status_all()
            .await
            .into_iter()
            .map(|s: CliStatus| ProviderRow {
                id: s.key.to_string(),
                kind: "cli".into(),
                display_name: s.display_name.to_string(),
                state: s.state,
                version: s.version,
                default_model: default_of(s.key),
                action: s.action.to_string(),
                install_via: s.install_via,
                error: s.error,
            })
            .collect();
        for c in cfgs.iter().filter(|c| c.kind == "openai_compat") {
            let needs_key = c
                .extra
                .get("requires_api_key")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let has_key = crate::secrets::get(&c.id).is_some_and(|k| !k.is_empty());
            let ready = !needs_key || has_key;
            rows.push(ProviderRow {
                id: c.id.clone(),
                kind: "api".into(),
                display_name: c.display_name.clone(),
                state: if ready {
                    CliState::Ready
                } else {
                    CliState::NotSignedIn
                },
                version: String::new(),
                default_model: c.default_model.clone(),
                action: if ready {
                    String::new()
                } else {
                    "add_key".into()
                },
                install_via: String::new(),
                error: if ready {
                    None
                } else {
                    Some(AiError::new(
                        ErrorKind::NotSignedIn,
                        format!("{} needs an API key.", c.display_name),
                        "Paste your API key and click Save.",
                    ))
                },
            });
        }
        rows
    }

    /// Add a custom OpenAI-compatible provider: any base URL (validated: HTTPS, or HTTP only on
    /// localhost), a display name, an optional default model, and an optional API key (keychain).
    pub fn add_custom_provider(
        &self,
        name: &str,
        base_url: &str,
        default_model: &str,
        api_key: &str,
    ) -> AiResult<String> {
        let base_url = crate::providers::openai_compat::validate_base_url(base_url)?;
        let name: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(60)
            .collect();
        if name.is_empty() {
            return Err(AiError::new(
                ErrorKind::Config,
                "Give the provider a name.",
                "",
            ));
        }
        let id = format!("custom-{}", uuid::Uuid::new_v4().simple());
        self.db
            .upsert_provider(&ProviderConfig {
                id: id.clone(),
                kind: "openai_compat".into(),
                display_name: name,
                base_url,
                default_model: default_model.trim().into(),
                extra: serde_json::json!({"preset": "custom", "requires_api_key": !api_key.trim().is_empty()}),
                enabled: true,
                sort_order: 80,
            })
            .map_err(db_err)?;
        if !api_key.trim().is_empty() {
            crate::secrets::set(&id, api_key.trim()).map_err(|e| {
                AiError::new(
                    ErrorKind::Config,
                    "Couldn't save the API key.",
                    "Check the system keychain is available.",
                )
                .with_detail(e.to_string())
            })?;
        }
        Ok(id)
    }

    /// Add an OpenAI-compatible API provider from a preset (Groq, Gemini, OpenRouter, xAI, ...).
    pub fn add_api_provider(&self, preset_key: &str, api_key: &str) -> AiResult<String> {
        let p = PRESETS
            .iter()
            .find(|p| p.key == preset_key)
            .ok_or_else(|| AiError::new(ErrorKind::Config, "Unknown preset.", ""))?;
        let id = format!("api-{}", p.key);
        self.db
            .upsert_provider(&ProviderConfig {
                id: id.clone(),
                kind: "openai_compat".into(),
                display_name: p.name.into(),
                base_url: p.base_url.into(),
                default_model: p.default_model.into(),
                extra: serde_json::json!({"preset": p.key, "requires_api_key": p.needs_key}),
                enabled: true,
                sort_order: 70,
            })
            .map_err(db_err)?;
        if !api_key.trim().is_empty() {
            crate::secrets::set(&id, api_key.trim()).map_err(|e| {
                AiError::new(
                    ErrorKind::Config,
                    "Couldn't save the API key.",
                    "Check the system keychain is available.",
                )
                .with_detail(e.to_string())
            })?;
        }
        Ok(id)
    }

    pub async fn models(&self, provider_id: &str) -> AiResult<Vec<ModelInfo>> {
        self.provider(provider_id)?.list_models().await
    }

    // ---- defaults -----------------------------------------------------------

    pub fn default_provider(&self) -> (String, String) {
        let pid = self.db.get_kv(KV_DEFAULT_PROVIDER, "opencode");
        let mid = self
            .db
            .provider(&pid)
            .map(|c| c.default_model)
            .unwrap_or_default();
        (pid, mid)
    }

    pub fn set_default_provider(&self, provider_id: &str, model_id: &str) -> AiResult<()> {
        self.db
            .set_kv(KV_DEFAULT_PROVIDER, provider_id)
            .map_err(db_err)?;
        if !model_id.is_empty() {
            self.db
                .set_default_model(provider_id, model_id)
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// Provider/model that writes quick-ask suggestion chips (None = instant rule-based chips only).
    pub fn suggestion_provider(&self) -> Option<(String, String)> {
        let pid = self.db.get_kv(KV_SUGGEST_PROVIDER, "");
        if pid.is_empty() || pid == "off" {
            return None;
        }
        let mid = self.db.get_kv(KV_SUGGEST_MODEL, "");
        let mid = if mid.is_empty() {
            self.db
                .provider(&pid)
                .map(|c| c.default_model)
                .unwrap_or_default()
        } else {
            mid
        };
        Some((pid, mid))
    }

    pub fn set_suggestion_provider(&self, provider_id: &str, model_id: &str) -> AiResult<()> {
        self.db
            .set_kv(
                KV_SUGGEST_PROVIDER,
                if provider_id.is_empty() {
                    "off"
                } else {
                    provider_id
                },
            )
            .map_err(db_err)?;
        self.db.set_kv(KV_SUGGEST_MODEL, model_id).map_err(db_err)
    }

    // ---- running turns ---------------------------------------------------------

    /// Run one turn on `provider_id`, saving the user + assistant messages in `session_id`
    /// (created if missing). Deltas stream to `events`. Errors are saved on the message too.
    pub async fn ask(
        &self,
        session_id: &str,
        provider_id: &str,
        mut req: TurnRequest,
        user_text: &str,
        events: mpsc::UnboundedSender<TurnEvent>,
        cancel: Cancel,
    ) -> AiResult<TurnOutput> {
        if self.db.session(session_id).is_none() {
            self.db
                .create_session(
                    session_id,
                    provider_id,
                    &req.model,
                    &serde_json::json!({}),
                    "Quick question",
                )
                .map_err(db_err)?;
        }
        if req.resume_id.is_empty() {
            // A resume id belongs to the provider that created it; after switching provider the
            // follow-up starts a new provider session.
            req.resume_id = self
                .db
                .session(session_id)
                .filter(|s| s.provider_id == provider_id)
                .map(|s| s.provider_session_id)
                .unwrap_or_default();
        }
        self.db
            .add_message(session_id, "user", user_text, "done")
            .map_err(db_err)?;
        let msg_id = self
            .db
            .add_message(session_id, "assistant", "", "streaming")
            .map_err(db_err)?;
        let provider = match self.provider(provider_id) {
            Ok(p) => p,
            Err(e) => {
                let _ = self
                    .db
                    .finish_message(msg_id, "", "error", 0, &e.to_string());
                return Err(e);
            }
        };
        match provider.run_turn(req, events, cancel).await {
            Ok(out) => {
                let _ = self
                    .db
                    .finish_message(msg_id, &out.text, "done", out.total_ms as i64, "");
                let title: String = out
                    .text
                    .split_whitespace()
                    .take(12)
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = self
                    .db
                    .update_session(session_id, Some(&out.resume_id), Some(&title));
                Ok(out)
            }
            Err(e) => {
                let _ = self.db.finish_message(
                    msg_id,
                    "",
                    if e.kind == ErrorKind::Cancelled {
                        "cancelled"
                    } else {
                        "error"
                    },
                    0,
                    &e.to_string(),
                );
                Err(e)
            }
        }
    }

    /// Mark the CLI states as ready to use (used by the UI after install/sign-in).
    pub async fn refresh_cli(&self, id: CliId) -> CliStatus {
        cli_manager::status(id).await
    }
}

fn db_err(e: rusqlite::Error) -> AiError {
    AiError::new(
        ErrorKind::Internal,
        "Couldn't save to the local database.",
        "Check free disk space, then try again.",
    )
    .with_detail(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{Cancel, TurnRequest};

    fn engine() -> (tempfile::TempDir, Engine) {
        let d = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(&d.path().join("h.db")).unwrap());
        (d, Engine::new(db))
    }

    #[tokio::test]
    async fn unknown_provider_does_not_leave_a_streaming_message() {
        let (_d, e) = engine();
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = e
            .ask(
                "s1",
                "no-such-provider",
                TurnRequest::default(),
                "hi",
                tx,
                Cancel::never(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Config);
        let s = e.db.session("s1").unwrap();
        assert!(s.messages.iter().all(|m| m.status != "streaming"));
    }

    #[test]
    fn custom_provider_needs_https_unless_local() {
        let (_d, e) = engine();
        assert!(e
            .add_custom_provider("Mine", "http://example.com/v1", "", "")
            .is_err());
        assert!(e
            .add_custom_provider("", "https://example.com/v1", "", "")
            .is_err());
        let id = e
            .add_custom_provider("Mine", "https://api.example.com/v1/", "m1", "")
            .unwrap();
        let cfg = e.db.provider(&id).unwrap();
        assert_eq!(cfg.base_url, "https://api.example.com/v1");
        assert!(e
            .add_custom_provider("Local", "http://127.0.0.1:8080/v1", "", "")
            .is_ok());
    }
}
