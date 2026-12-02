//! One state model for every provider row in Settings, so each row shows one status and one
//! button: Synced, Install, Sign in, Add key, Download a model, Start, or Retry.
//!
//! Covers the CLI agents, Ollama, llama.cpp, cloud API presets, and custom OpenAI-compatible
//! providers. Installers always show their exact command and source before running (see
//! `install_plan`), and run only after the user clicks.

use serde::Serialize;

use crate::cli_manager::{CliState, CliStatus};
use crate::cli_registry::{InstallMethod, Os};
use crate::error::AiError;
use crate::local::{llamacpp, ollama, Hardware};
use crate::process;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Installed, signed in, and ready to answer.
    Synced,
    NotInstalled,
    NotSignedIn,
    /// API provider without a key.
    NeedsKey,
    /// Local engine installed but no vision model downloaded.
    NeedsModel,
    /// Local engine installed and has a model, but its server isn't running.
    Stopped,
    /// This machine can't run local models usefully.
    Unsupported,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupAction {
    None,
    Install,
    SignIn,
    AddKey,
    DownloadModel,
    Start,
    Retry,
}

impl SetupState {
    /// The single button shown for this state.
    pub fn action(self) -> SetupAction {
        match self {
            Self::Synced | Self::Unsupported => SetupAction::None,
            Self::NotInstalled => SetupAction::Install,
            Self::NotSignedIn => SetupAction::SignIn,
            Self::NeedsKey => SetupAction::AddKey,
            Self::NeedsModel => SetupAction::DownloadModel,
            Self::Stopped => SetupAction::Start,
            Self::Error => SetupAction::Retry,
        }
    }

    /// Short label for the status chip.
    pub fn label(self) -> &'static str {
        match self {
            Self::Synced => "Synced",
            Self::NotInstalled => "Not installed",
            Self::NotSignedIn => "Not signed in",
            Self::NeedsKey => "Needs API key",
            Self::NeedsModel => "No model yet",
            Self::Stopped => "Stopped",
            Self::Unsupported => "Not supported on this PC",
            Self::Error => "Error",
        }
    }
}

impl From<CliState> for SetupState {
    fn from(s: CliState) -> Self {
        match s {
            CliState::Ready => Self::Synced,
            CliState::NotInstalled => Self::NotInstalled,
            CliState::NotSignedIn => Self::NotSignedIn,
            CliState::Error => Self::Error,
        }
    }
}

/// What will run when the user clicks Install, shown in a confirm dialog before it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallPlan {
    pub label: String,
    /// The exact command, as one line for display.
    pub command: String,
    /// The domain the installer downloads from, for the confirm dialog.
    pub source: String,
}

pub fn install_plan(methods: &[InstallMethod]) -> Option<InstallPlan> {
    let m = methods
        .iter()
        .find(|m| m.requires.is_empty() || process::find_binary(&[m.requires], &[]).is_some())?;
    Some(InstallPlan {
        label: m.label.to_string(),
        command: m.argv.join(" "),
        source: source_of(m.argv),
    })
}

fn source_of(argv: &[&str]) -> String {
    for a in argv {
        if let Some(i) = a.find("https://") {
            let host = a[i + 8..].split(['/', ' ', '|', '"']).next().unwrap_or("");
            return host.to_string();
        }
    }
    match argv.first().copied().unwrap_or("") {
        "npm" => "npmjs.com".into(),
        "winget" => "Windows Package Manager (winget)".into(),
        "brew" => "Homebrew".into(),
        "scoop" => "Scoop".into(),
        other => other.into(),
    }
}

/// Status of the Ollama row.
pub async fn ollama_state(o: &ollama::Ollama, hw: &Hardware) -> (SetupState, Option<AiError>) {
    if crate::local::recommend(hw).fits.is_empty() {
        return (SetupState::Unsupported, None);
    }
    if o.binary().is_none() && o.version().await.is_none() {
        return (SetupState::NotInstalled, None);
    }
    if o.version().await.is_none() {
        return (SetupState::Stopped, None);
    }
    match o.vision_models().await {
        Ok(models) if models.iter().any(|m| m.supports_vision) => (SetupState::Synced, None),
        Ok(_) => (SetupState::NeedsModel, None),
        Err(e) => (SetupState::Error, Some(e)),
    }
}

/// Status of the llama.cpp row. `running` = a server AIShot started is up.
pub fn llamacpp_state(data_dir: &std::path::Path, hw: &Hardware, running: bool) -> SetupState {
    if llamacpp::fitting(hw.model_budget_mb()).is_empty() {
        return SetupState::Unsupported;
    }
    if llamacpp::server_binary().is_none() {
        return SetupState::NotInstalled;
    }
    if !llamacpp::CATALOG
        .iter()
        .any(|m| llamacpp::is_downloaded(data_dir, m))
    {
        return SetupState::NeedsModel;
    }
    if running {
        SetupState::Synced
    } else {
        SetupState::Stopped
    }
}

pub fn cli_state(st: &CliStatus) -> SetupState {
    st.state.into()
}

pub fn local_install_plan(engine: LocalEngine) -> Option<InstallPlan> {
    let os = Os::current();
    install_plan(match engine {
        LocalEngine::Ollama => ollama::install_methods(os),
        LocalEngine::LlamaCpp => llamacpp::install_methods(os),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalEngine {
    Ollama,
    LlamaCpp,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_has_one_action_and_a_label() {
        for s in [
            SetupState::Synced,
            SetupState::NotInstalled,
            SetupState::NotSignedIn,
            SetupState::NeedsKey,
            SetupState::NeedsModel,
            SetupState::Stopped,
            SetupState::Unsupported,
            SetupState::Error,
        ] {
            assert!(!s.label().is_empty());
            let _ = s.action();
        }
        assert_eq!(SetupState::Synced.action(), SetupAction::None);
        assert_eq!(SetupState::NotInstalled.action(), SetupAction::Install);
        assert_eq!(SetupState::NeedsModel.action(), SetupAction::DownloadModel);
    }

    #[test]
    fn install_plan_shows_command_and_source() {
        const M: &[InstallMethod] = &[InstallMethod {
            label: "official installer",
            requires: "",
            argv: &["sh", "-c", "curl -fsSL https://x.ai/cli/install.sh | bash"],
        }];
        let p = install_plan(M).unwrap();
        assert_eq!(p.source, "x.ai");
        assert!(p.command.contains("install.sh"));
        assert_eq!(source_of(&["npm", "install", "-g", "x"]), "npmjs.com");
    }

    #[test]
    fn weak_pc_marks_local_engines_unsupported() {
        let hw = Hardware {
            ram_mb: 2_000,
            gpus: vec![],
            unified_memory: false,
        };
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            llamacpp_state(d.path(), &hw, false),
            SetupState::Unsupported
        );
    }

    #[test]
    fn cli_states_map_to_setup_states() {
        assert_eq!(SetupState::from(CliState::Ready), SetupState::Synced);
        assert_eq!(
            SetupState::from(CliState::NotSignedIn),
            SetupState::NotSignedIn
        );
    }
}
