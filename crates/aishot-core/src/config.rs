//! Versioned user configuration stored as `config.toml` in the data dir.
//!
//! Every field has a default, so an older or partial file still loads. Unknown keys are ignored,
//! and a file with a newer `version` than this build understands is rejected instead of being
//! overwritten.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;
pub const CONFIG_FILE: &str = "config.toml";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("couldn't read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("couldn't write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not valid TOML: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("{path} was written by a newer AIShot (config version {found}, this build reads {CONFIG_VERSION})")]
    TooNew { path: PathBuf, found: u32 },
    #[error("couldn't serialize the config: {0}")]
    Serialize(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStyle {
    Simple,
    #[default]
    Beautiful,
    EasyToUnderstand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextProfile {
    /// Smaller context, faster first token (founder decision: speed wins ties).
    #[default]
    Fast,
    Accurate,
}

impl ContextProfile {
    /// Text token budget for supporting context.
    pub fn text_token_budget(self) -> usize {
        match self {
            Self::Fast => 3_500,
            Self::Accurate => 8_000,
        }
    }

    /// Long edge, in pixels, of the downscaled full screenshot sent to the model.
    pub fn full_image_long_edge(self) -> u32 {
        match self {
            Self::Fast => 1_280,
            Self::Accurate => 1_920,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionPreference {
    /// Follow the OS "reduce motion" setting.
    #[default]
    System,
    Full,
    Reduced,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderSettings {
    pub default_provider: String,
    pub default_model: String,
    pub effort: Effort,
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            default_provider: "opencode".into(),
            default_model: String::new(),
            effort: Effort::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSettings {
    pub style: OutputStyle,
    /// Let the model size the answer window (plan E22).
    pub adaptive_window: bool,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            style: OutputStyle::default(),
            adaptive_window: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextSettings {
    pub profile: ContextProfile,
    /// Send the titles of other open windows and browser tabs with each ask (Phase 13).
    pub include_open_windows: bool,
    /// App category overrides: process name (lower case, no `.exe`) to category name
    /// ("browser", "editor", "terminal", "office", "pdf", "mail", "chat", "files", "media",
    /// "other").
    pub app_categories: std::collections::BTreeMap<String, String>,
}

impl Default for ContextSettings {
    fn default() -> Self {
        Self {
            profile: ContextProfile::default(),
            include_open_windows: true,
            app_categories: Default::default(),
        }
    }
}

/// Whether AIShot may take the Print Screen key from the Windows Snipping Tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrintScreenChoice {
    /// Not asked yet: AIShot asks once on first start.
    #[default]
    Ask,
    /// The user agreed; AIShot turned the Windows setting off.
    Claimed,
    /// The user said no; Win+Shift+A opens AIShot instead.
    Declined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub motion: MotionPreference,
    /// Start AIShot (in the tray) when the user signs in. On by default.
    pub start_with_os: bool,
    pub print_screen: PrintScreenChoice,
    /// Windows' `PrintScreenKeyForSnippingEnabled` value before AIShot changed it, so it can be
    /// restored (absent = the value didn't exist).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub print_screen_previous: Option<u32>,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            motion: MotionPreference::default(),
            start_with_os: true,
            print_screen: PrintScreenChoice::default(),
            print_screen_previous: None,
        }
    }
}

/// The tiny "Ask AI" chip that appears after a text selection (plan E1, Phase 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SelectionSettings {
    pub chip_enabled: bool,
    /// Wait after mouse-up before reading the selection, so the app has finished highlighting.
    pub delay_ms: u64,
    /// How long the chip stays on screen without a click.
    pub timeout_ms: u64,
    /// App names or window-title fragments where the chip never appears.
    pub disabled_apps: Vec<String>,
}

impl Default for SelectionSettings {
    fn default() -> Self {
        Self {
            chip_enabled: true,
            delay_ms: 40,
            timeout_ms: 4_000,
            disabled_apps: Vec::new(),
        }
    }
}

impl SelectionSettings {
    /// True when the user turned the chip off for this app. Entries match the executable name
    /// (with or without `.exe`) or any part of the window title, case-insensitively.
    pub fn app_disabled(&self, app: &str, title: &str) -> bool {
        let app = normalize_app(app);
        let title = title.to_lowercase();
        self.disabled_apps.iter().any(|entry| {
            let entry = entry.trim().to_lowercase();
            if entry.is_empty() {
                return false;
            }
            normalize_app(&entry) == app || title.contains(&entry)
        })
    }
}

fn normalize_app(name: &str) -> String {
    let base = name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_lowercase();
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".app"))
        .unwrap_or(&base)
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacySettings {
    pub save_history: bool,
    pub save_screenshots: bool,
    /// Cap for stored screenshots; oldest are removed first.
    pub screenshot_storage_mb: u64,
    /// Delete unpinned history older than this many days (0 = keep forever).
    pub retention_days: u32,
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            save_history: true,
            save_screenshots: true,
            screenshot_storage_mb: 2_048,
            retention_days: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub providers: ProviderSettings,
    pub output: OutputSettings,
    pub context: ContextSettings,
    pub ui: UiSettings,
    pub selection: SelectionSettings,
    pub privacy: PrivacySettings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            providers: ProviderSettings::default(),
            output: OutputSettings::default(),
            context: ContextSettings::default(),
            ui: UiSettings::default(),
            selection: SelectionSettings::default(),
            privacy: PrivacySettings::default(),
        }
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        crate::db::data_dir().join(CONFIG_FILE)
    }

    /// Load `path`, or return defaults when the file does not exist yet.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_path_buf(),
                    source,
                })
            }
        };
        Self::parse(&raw, path)
    }

    fn parse(raw: &str, path: &Path) -> Result<Self, ConfigError> {
        let cfg: Self = toml::from_str(raw).map_err(|e| ConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        if cfg.version > CONFIG_VERSION {
            return Err(ConfigError::TooNew {
                path: path.to_path_buf(),
                found: cfg.version,
            });
        }
        Ok(Self {
            version: CONFIG_VERSION,
            ..cfg
        })
    }

    /// Write atomically: a temp file next to `path`, then rename over it.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text =
            toml::to_string_pretty(self).map_err(|e| ConfigError::Serialize(e.to_string()))?;
        let write_err = |source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(write_err)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(write_err)?;
        std::fs::rename(&tmp, path).map_err(write_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config::load(&d.path().join("config.toml")).unwrap();
        assert_eq!(cfg, Config::default());
        assert!(cfg.output.adaptive_window);
        assert_eq!(cfg.context.profile, ContextProfile::Fast);
    }

    #[test]
    fn save_then_load_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("config.toml");
        let mut cfg = Config::default();
        cfg.output.style = OutputStyle::EasyToUnderstand;
        cfg.providers.effort = Effort::High;
        cfg.ui.motion = MotionPreference::Reduced;
        cfg.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), cfg);
        assert!(!p.with_extension("toml.tmp").exists());
    }

    #[test]
    fn partial_file_fills_defaults_and_ignores_unknown_keys() {
        let raw = "version = 1\nfuture_key = 3\n[output]\nstyle = \"simple\"\n";
        let cfg = Config::parse(raw, Path::new("config.toml")).unwrap();
        assert_eq!(cfg.output.style, OutputStyle::Simple);
        assert!(cfg.output.adaptive_window);
        assert_eq!(cfg.providers, ProviderSettings::default());
    }

    #[test]
    fn selection_chip_defaults_and_per_app_off() {
        let s = SelectionSettings::default();
        assert!(s.chip_enabled);
        assert_eq!(s.delay_ms, 40);
        assert!(!s.app_disabled("notepad.exe", "notes.txt - Notepad"));

        let s = SelectionSettings {
            disabled_apps: vec!["Code".into(), "My Bank".into()],
            ..Default::default()
        };
        assert!(s.app_disabled(r"C:\Apps\Code.exe", "main.rs - Visual Studio Code"));
        assert!(s.app_disabled("chrome", "My Bank - Google Chrome"));
        assert!(!s.app_disabled("chrome", "Rust docs - Google Chrome"));
        assert!(!s.app_disabled("notepad", "notes.txt - Notepad"));
    }

    #[test]
    fn newer_version_is_rejected() {
        let err = Config::parse("version = 99", Path::new("config.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::TooNew { found: 99, .. }));
    }

    #[test]
    fn invalid_toml_names_the_file() {
        let err = Config::parse("[output\n", Path::new("c.toml")).unwrap_err();
        assert!(err.to_string().contains("c.toml"));
    }
}
