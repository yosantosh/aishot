//! Shared desktop state: Tokio runtime, AIShot Engine, ContextResolver, preferences, and local web IPC.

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
    pub prefs: Mutex<AppPreferences>,
    pub cached_providers: Arc<Mutex<Vec<ProviderRow>>>,
    pub cached_models: Arc<Mutex<Vec<ModelInfo>>>,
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
            prefs: Mutex::new(AppPreferences {
                active_provider,
                active_model,
                auto_send,
                style,
            }),
            cached_providers: Arc::new(Mutex::new(Vec::new())),
            cached_models: Arc::new(Mutex::new(Vec::new())),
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

    pub fn set_provider_model(&self, provider_id: String, model_id: String) {
        {
            let mut p = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
            p.active_provider = provider_id.clone();
            if !model_id.is_empty() {
                p.active_model = model_id.clone();
            }
        }
        let _ = self.engine.set_default_provider(&provider_id, &model_id);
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

    pub fn refresh_providers_async(&self) {
        let engine = Arc::clone(&self.engine);
        let cached_providers = Arc::clone(&self.cached_providers);
        let cached_models = Arc::clone(&self.cached_models);
        let pid = self.prefs_snapshot().active_provider;
        self.runtime.spawn(async move {
            let rows = engine.provider_rows().await;
            *cached_providers.lock().unwrap_or_else(|p| p.into_inner()) = rows;
            if let Ok(models) = engine.models(&pid).await {
                *cached_models.lock().unwrap_or_else(|p| p.into_inner()) = models;
            }
        });
    }

    pub fn refresh_models_for(&self, provider_id: String) {
        let engine = Arc::clone(&self.engine);
        let cached_models = Arc::clone(&self.cached_models);
        self.runtime.spawn(async move {
            if let Ok(models) = engine.models(&provider_id).await {
                let mut guard = cached_models.lock().unwrap_or_else(|p| p.into_inner());
                *guard = models;
            }
        });
    }

    /// Token-protected localhost link for the browser native host (see `aishot_context::ipc`).
    fn start_browser_ipc_listener(self: &Arc<Self>) {
        let web_store = Arc::clone(&self.context.web_store);
        if let Err(e) = ipc::start_server(&aishot_core::db::data_dir(), web_store) {
            tracing::warn!("browser page context is unavailable: {e}");
        }
    }
}
