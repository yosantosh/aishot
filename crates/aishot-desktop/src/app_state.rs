//! Shared desktop state: Tokio runtime, AIShot Engine, ContextResolver, preferences, and local web IPC.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use aishot_context::ipc;
use aishot_context::ContextResolver;
use aishot_core::config::Config;
use aishot_core::db::Db;
use aishot_core::engine::{Engine, ProviderRow};
use aishot_core::history::HistoryStore;
use aishot_core::prompt::AnswerStyle;
use aishot_core::providers::ModelInfo;
use aishot_platform::Platform;

#[derive(Debug, Clone)]
pub struct AppPreferences {
    pub active_provider: String,
    pub active_model: String,
    pub auto_send: bool,
    pub style: AnswerStyle,
}

pub struct AppState {
    pub runtime: tokio::runtime::Runtime,
    pub engine: Arc<Engine>,
    pub history: Arc<HistoryStore>,
    pub privacy: aishot_core::config::PrivacySettings,
    pub context: ContextResolver,
    pub platform: Platform,
    pub prefs: Arc<Mutex<AppPreferences>>,
    pub selection: Mutex<aishot_core::config::SelectionSettings>,
    /// Open-windows block on/off and app category overrides.
    pub context_settings: Mutex<aishot_core::config::ContextSettings>,
    /// The answer window sizes itself to the answer (plan E22); off means a fixed size.
    adaptive_window: bool,
    /// True while the capture overlay is open, so the selection watcher ignores its drags.
    pub capture_active: Arc<AtomicBool>,
    /// When the overlay last closed. The release that finished an overlay drag reaches the
    /// watcher after the overlay is gone, so releases shortly after are ignored too.
    pub capture_closed_at: Mutex<Option<std::time::Instant>>,
    pub cached_providers: Arc<Mutex<Vec<ProviderRow>>>,
    /// Models of the active provider, as that provider reported them.
    pub cached_models: Arc<Mutex<Vec<ModelInfo>>>,
    /// Which provider `cached_models` belongs to and whether loading finished.
    models_status: Mutex<(String, ModelsStatus)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelsStatus {
    Loading,
    Loaded,
    Failed(String),
}

impl AppState {
    pub fn init() -> Result<Arc<Self>, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to start Tokio runtime: {e}"))?;

        let db =
            Arc::new(Db::open_default().map_err(|e| format!("Failed to open SQLite DB: {e}"))?);
        let history = Arc::new(HistoryStore::new(
            Arc::clone(&db),
            &aishot_core::db::data_dir(),
        ));
        let config = Config::load(&Config::default_path()).unwrap_or_default();
        let engine = Arc::new(Engine::new(db));
        let (active_provider, active_model) = engine.default_provider();
        let auto_send = engine.db.get_kv("auto_send", "1") != "0";
        let style = match engine.db.get_kv("answer_style", "fast").as_str() {
            "rich" => AnswerStyle::Rich,
            _ => AnswerStyle::Fast,
        };

        let state = Arc::new(Self {
            runtime,
            engine,
            history,
            privacy: config.privacy.clone(),
            context: ContextResolver::new(),
            platform: Platform::native(),
            prefs: Arc::new(Mutex::new(AppPreferences {
                active_provider,
                active_model,
                auto_send,
                style,
            })),
            selection: Mutex::new(config.selection.clone()),
            context_settings: Mutex::new(config.context.clone()),
            adaptive_window: config.output.adaptive_window,
            capture_active: Arc::new(AtomicBool::new(false)),
            capture_closed_at: Mutex::new(None),
            cached_providers: Arc::new(Mutex::new(Vec::new())),
            cached_models: Arc::new(Mutex::new(Vec::new())),
            models_status: Mutex::new((String::new(), ModelsStatus::Loading)),
        });

        state.start_browser_ipc_listener();
        state.refresh_providers_async();
        state.housekeeping_in_background();
        Ok(state)
    }

    /// Retention, storage cap, and orphan cleanup off the UI thread at startup.
    fn housekeeping_in_background(self: &Arc<Self>) {
        let history = Arc::clone(&self.history);
        let privacy = self.privacy.clone();
        let _ = std::thread::Builder::new()
            .name("aishot-housekeeping".into())
            .spawn(move || {
                let expired = history.apply_retention(privacy.retention_days);
                let trimmed = history.enforce_cap(privacy.screenshot_storage_mb * 1024 * 1024);
                let orphans = history.sweep_orphans();
                if expired + trimmed + orphans > 0 {
                    tracing::info!(expired, trimmed, orphans, "history housekeeping done");
                }
            });
    }

    /// Store this ask's screenshots in history in the background (no-op for incognito asks,
    /// protected apps, or when the user turned screenshot history off).
    pub fn save_history_images(
        &self,
        session_id: &str,
        full: Option<std::path::PathBuf>,
        crop: Option<std::path::PathBuf>,
        skip: bool,
    ) {
        self.history.save_in_background(
            aishot_core::history::SaveRequest {
                session_id: session_id.to_string(),
                full,
                crop,
                skip,
            },
            self.privacy.clone(),
        );
    }

    pub fn prefs_snapshot(&self) -> AppPreferences {
        self.prefs.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn begin_capture(&self) {
        self.capture_active
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn end_capture(&self) {
        self.capture_active
            .store(false, std::sync::atomic::Ordering::SeqCst);
        *self
            .capture_closed_at
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
    }

    /// The overlay is open, or closed less than `quiet` ago.
    pub fn capture_recent(&self, quiet: std::time::Duration) -> bool {
        self.capture_active
            .load(std::sync::atomic::Ordering::SeqCst)
            || self
                .capture_closed_at
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some_and(|t| t.elapsed() < quiet)
    }

    pub fn selection_snapshot(&self) -> aishot_core::config::SelectionSettings {
        self.selection
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Keep the live setting in sync and write it to `config.toml` so it survives a restart.
    pub fn save_selection_settings(&self, settings: aishot_core::config::SelectionSettings) {
        *self.selection.lock().unwrap_or_else(|p| p.into_inner()) = settings.clone();
        let path = Config::default_path();
        let mut config = Config::load(&path).unwrap_or_default();
        config.selection = settings;
        if let Err(e) = config.save(&path) {
            tracing::warn!("couldn't save selection settings: {e}");
        }
    }

    pub fn adaptive_window(&self) -> bool {
        self.adaptive_window
    }

    pub fn context_settings_snapshot(&self) -> aishot_core::config::ContextSettings {
        self.context_settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn save_context_settings(&self, settings: aishot_core::config::ContextSettings) {
        *self
            .context_settings
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = settings.clone();
        let path = Config::default_path();
        let mut config = Config::load(&path).unwrap_or_default();
        config.context = settings;
        if let Err(e) = config.save(&path) {
            tracing::warn!("couldn't save context settings: {e}");
        }
    }

    /// Resolve the context with `resolve` while the open-windows block (other windows, browser
    /// tabs) is read on another thread when the setting is on, so it adds no time to the ask.
    /// Call off the UI thread.
    ///
    /// Then the planner (Phase 14) fits everything to the Fast or Accurate budget around
    /// `selected` and adds the intent guidance for this kind of source.
    pub fn resolve_with_session(
        &self,
        win: Option<&aishot_platform::windows::WindowInfo>,
        selected: &str,
        screenshot: bool,
        resolve: impl FnOnce() -> aishot_core::prompt::SourceContext,
    ) -> aishot_core::prompt::SourceContext {
        let s = self.context_settings_snapshot();
        let mut ctx = if !s.include_open_windows {
            resolve()
        } else {
            let blank = aishot_core::prompt::SourceContext::default();
            std::thread::scope(|scope| {
                let session = scope.spawn(|| {
                    self.context
                        .with_session(blank, win, &s.app_categories)
                        .session
                });
                let mut ctx = resolve();
                if ctx.window_title != aishot_core::security::denylist::PROTECTED_TITLE {
                    ctx.session = session.join().unwrap_or_default();
                }
                ctx
            })
        };
        let plan = aishot_core::planner::plan(&mut ctx, selected, s.profile, screenshot);
        ctx.intent_hint = plan.recipe.intent_hint().to_string();
        tracing::debug!(
            recipe = ?plan.recipe,
            main = plan.main_tokens,
            session = plan.session_tokens,
            cut = plan.main_cut,
            "context plan"
        );
        ctx
    }

    /// Make `provider_id` active with `model_id`. The model always belongs to this provider: an
    /// empty `model_id` means "this provider's default", never the previous provider's model.
    /// Once the provider's model list loads, a model it doesn't offer is replaced by its default.
    pub fn set_provider_model(self: &Arc<Self>, provider_id: String, model_id: String) {
        {
            let mut p = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
            p.active_provider = provider_id.clone();
            p.active_model = model_id.clone();
        }
        let _ = self.engine.set_default_provider(&provider_id, &model_id);
        // The old provider's models must not be offered for the new one while the list loads.
        self.cached_models
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.refresh_models_for(provider_id);
    }

    pub fn toggle_auto_send(&self) -> bool {
        let next = {
            let mut p = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
            p.auto_send = !p.auto_send;
            p.auto_send
        };
        let _ = self
            .engine
            .db
            .set_kv("auto_send", if next { "1" } else { "0" });
        next
    }

    pub fn set_style(&self, style: AnswerStyle) {
        {
            let mut p = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
            p.style = style;
        }
        let v = if style == AnswerStyle::Rich {
            "rich"
        } else {
            "fast"
        };
        let _ = self.engine.db.set_kv("answer_style", v);
    }

    pub fn refresh_providers_async(self: &Arc<Self>) {
        let engine = Arc::clone(&self.engine);
        let cached_providers = Arc::clone(&self.cached_providers);
        self.runtime.spawn(async move {
            let rows = engine.provider_rows().await;
            *cached_providers.lock().unwrap_or_else(|p| p.into_inner()) = rows;
        });
        self.refresh_models_for(self.prefs_snapshot().active_provider);
    }

    /// Ask `provider_id` for its models in the background. Settings and the capture toolbar
    /// read the result from `models_status` / `cached_models`.
    pub fn refresh_models_for(self: &Arc<Self>, provider_id: String) {
        let state = Arc::clone(self);
        self.set_models_status(&provider_id, ModelsStatus::Loading);
        self.runtime.spawn(async move {
            let result = state.engine.models(&provider_id).await;
            state.apply_models(&provider_id, result);
        });
    }

    /// Store a provider's model list and make the active model one of them. Ignored if the user
    /// switched provider while it loaded.
    pub fn apply_models(
        &self,
        provider_id: &str,
        result: aishot_core::error::AiResult<Vec<ModelInfo>>,
    ) {
        let fixed = {
            let mut p = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
            if p.active_provider != provider_id {
                return;
            }
            let models = match result {
                Ok(models) => models,
                Err(e) => {
                    tracing::warn!(provider = %provider_id, "couldn't list models: {}", e.message);
                    self.set_models_status(provider_id, ModelsStatus::Failed(e.message));
                    return;
                }
            };
            tracing::info!(provider = %provider_id, count = models.len(), "models loaded");
            *self.cached_models.lock().unwrap_or_else(|e| e.into_inner()) = models.clone();
            self.set_models_status(provider_id, ModelsStatus::Loaded);
            let fixed = valid_model_for(&p.active_model, &models);
            if fixed == p.active_model {
                return;
            }
            tracing::info!(
                provider = %provider_id,
                from = %p.active_model,
                to = %fixed,
                "active model isn't offered by this provider; using its default"
            );
            p.active_model = fixed.clone();
            fixed
        };
        let _ = self.engine.db.set_default_model(provider_id, &fixed);
    }

    fn set_models_status(&self, provider_id: &str, status: ModelsStatus) {
        *self.models_status.lock().unwrap_or_else(|e| e.into_inner()) =
            (provider_id.to_string(), status);
    }

    /// Model-list state for the active provider.
    pub fn models_status(&self) -> ModelsStatus {
        let (provider, status) = self
            .models_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if provider == self.prefs_snapshot().active_provider {
            status
        } else {
            ModelsStatus::Loading
        }
    }

    /// Pick a model of the active provider.
    pub fn set_model(&self, model_id: String) {
        let provider = {
            let mut p = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
            p.active_model = model_id.clone();
            p.active_provider.clone()
        };
        let _ = self.engine.db.set_default_model(&provider, &model_id);
    }

    /// Token-protected localhost link for the browser native host (see `aishot_context::ipc`).
    fn start_browser_ipc_listener(self: &Arc<Self>) {
        let web_store = Arc::clone(&self.context.web_store);
        if let Err(e) = ipc::start_server(&aishot_core::db::data_dir(), web_store) {
            tracing::warn!("browser page context is unavailable: {e}");
        }
    }
}

/// The model to use for a provider given its model list: the current one if the provider offers
/// it, else the provider's marked default, else its first model. An empty list (not loaded, or
/// the CLI can't list models) keeps the current choice; an empty id means "the CLI's default".
pub fn valid_model_for(current: &str, models: &[ModelInfo]) -> String {
    if models.is_empty() || models.iter().any(|m| m.id == current) {
        return current.to_string();
    }
    models
        .iter()
        .find(|m| m.name.to_lowercase().contains("(default)"))
        .or_else(|| models.first())
        .map(|m| m.id.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, name: &str) -> ModelInfo {
        ModelInfo::new(id, name)
    }

    #[test]
    fn a_model_from_another_provider_is_replaced() {
        let agy = [
            m("gemini-3-pro", "Gemini 3 Pro"),
            m("gemini-3-flash", "Gemini 3 Flash"),
        ];
        // Codex's model left over after switching to Antigravity.
        assert_eq!(valid_model_for("gpt-5.6-terra", &agy), "gemini-3-pro");
        assert_eq!(valid_model_for("gemini-3-flash", &agy), "gemini-3-flash");
    }

    #[test]
    fn the_providers_marked_default_wins_over_first() {
        let grok = [
            m("grok-4.7", "grok-4.7"),
            m("grok-4.7-fast", "grok-4.7-fast (default)"),
        ];
        assert_eq!(valid_model_for("", &grok), "grok-4.7-fast");
    }

    #[test]
    fn cli_default_and_unknown_lists_keep_the_choice() {
        let codex = [m("", "Codex default (from your config)")];
        assert_eq!(valid_model_for("", &codex), "");
        assert_eq!(valid_model_for("gpt-5.6-terra", &[]), "gpt-5.6-terra");
    }
}
