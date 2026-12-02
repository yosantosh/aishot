//! Ollama: detect, install, start, and manage models through its local HTTP API
//! (`/api/version`, `/api/tags`, `/api/pull`, `/api/delete`, `/api/show`).
//! Answers go through the OpenAI-compatible endpoint (`/v1`) like any other API provider.

use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::cli_registry::{InstallMethod, Os};
use crate::error::{AiError, AiResult, ErrorKind};
use crate::process;
use crate::providers::{Cancel, ModelInfo};

pub const DEFAULT_URL: &str = "http://127.0.0.1:11434";

/// Official installers (ollama.com/download, checked 2026-12-02).
pub const INSTALL_WINDOWS: &[InstallMethod] = &[
    InstallMethod {
        label: "winget",
        requires: "winget",
        argv: &[
            "winget",
            "install",
            "--id",
            "Ollama.Ollama",
            "-e",
            "--accept-source-agreements",
            "--accept-package-agreements",
        ],
    },
    InstallMethod {
        label: "official installer",
        requires: "powershell",
        argv: &[
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "irm https://ollama.com/install.ps1 | iex",
        ],
    },
];
pub const INSTALL_MACOS: &[InstallMethod] = &[
    InstallMethod {
        label: "Homebrew",
        requires: "brew",
        argv: &["brew", "install", "--cask", "ollama"],
    },
    InstallMethod {
        label: "official installer",
        requires: "curl",
        argv: &["sh", "-c", "curl -fsSL https://ollama.com/install.sh | sh"],
    },
];
pub const INSTALL_LINUX: &[InstallMethod] = &[InstallMethod {
    label: "official installer",
    requires: "curl",
    argv: &["sh", "-c", "curl -fsSL https://ollama.com/install.sh | sh"],
}];

pub fn install_methods(os: Os) -> &'static [InstallMethod] {
    match os {
        Os::Windows => INSTALL_WINDOWS,
        Os::MacOs => INSTALL_MACOS,
        Os::Linux => INSTALL_LINUX,
    }
}

/// One download progress update.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct PullProgress {
    pub status: String,
    pub completed: u64,
    pub total: u64,
    pub done: bool,
}

impl PullProgress {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.completed as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }
}

#[derive(Deserialize)]
struct PullLine {
    #[serde(default)]
    status: String,
    #[serde(default)]
    completed: u64,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledModel {
    pub name: String,
    #[serde(default)]
    pub size: u64,
}

pub struct Ollama {
    base: String,
    http: reqwest::Client,
}

impl Default for Ollama {
    fn default() -> Self {
        Self::new(DEFAULT_URL)
    }
}

impl Ollama {
    /// Only loopback addresses are accepted, so this manager can never be pointed at a remote
    /// server that would receive screenshots without the user knowing.
    pub fn new(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        let base = if is_loopback_url(base) {
            base
        } else {
            DEFAULT_URL
        };
        Self {
            base: base.to_string(),
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .build()
                .unwrap_or_default(),
        }
    }

    pub fn openai_base(&self) -> String {
        format!("{}/v1", self.base)
    }

    pub fn binary(&self) -> Option<std::path::PathBuf> {
        process::find_binary(
            &["ollama"],
            &["AppData/Local/Programs/Ollama", ".local/bin"],
        )
    }

    /// Server version, or `None` if Ollama is not running.
    pub async fn version(&self) -> Option<String> {
        let resp = self
            .http
            .get(format!("{}/api/version", self.base))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .ok()?;
        let v: serde_json::Value = resp.json().await.ok()?;
        v.get("version")?.as_str().map(str::to_string)
    }

    /// Start `ollama serve` in the background if it is installed but not running, then wait up
    /// to 10 s for the API.
    pub async fn ensure_running(&self) -> AiResult<()> {
        if self.version().await.is_some() {
            return Ok(());
        }
        let bin = self.binary().ok_or_else(|| {
            AiError::new(
                ErrorKind::NotInstalled,
                "Ollama is not installed.",
                "Click Install next to Local models.",
            )
        })?;
        let mut cmd = process::command(&bin);
        cmd.arg("serve")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(false);
        cmd.spawn().map_err(|e| {
            AiError::new(
                ErrorKind::Internal,
                "Couldn't start Ollama.",
                "Start the Ollama app, then retry.",
            )
            .with_detail(e.to_string())
        })?;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if self.version().await.is_some() {
                return Ok(());
            }
        }
        Err(AiError::new(
            ErrorKind::Timeout,
            "Ollama didn't start.",
            "Open the Ollama app once, then retry.",
        ))
    }

    pub async fn installed(&self) -> AiResult<Vec<InstalledModel>> {
        let resp = self
            .http
            .get(format!("{}/api/tags", self.base))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(not_running)?;
        #[derive(Deserialize)]
        struct Tags {
            #[serde(default)]
            models: Vec<InstalledModel>,
        }
        let tags: Tags = resp.json().await.map_err(|e| {
            AiError::new(
                ErrorKind::InvalidResponse,
                "Unexpected reply from Ollama.",
                "Update Ollama.",
            )
            .with_detail(e.to_string())
        })?;
        Ok(tags.models)
    }

    /// Installed models that can read images (`capabilities` contains `vision`).
    pub async fn vision_models(&self) -> AiResult<Vec<ModelInfo>> {
        let mut out = Vec::new();
        for m in self.installed().await? {
            let vision = self.has_vision(&m.name).await.unwrap_or(false);
            let mut info = ModelInfo::new(&m.name, &m.name);
            info.supports_vision = vision;
            out.push(info);
        }
        Ok(out)
    }

    async fn has_vision(&self, model: &str) -> Option<bool> {
        let v: serde_json::Value = self
            .http
            .post(format!("{}/api/show", self.base))
            .json(&serde_json::json!({ "model": model }))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        Some(
            v.get("capabilities")?
                .as_array()?
                .iter()
                .any(|c| c.as_str() == Some("vision")),
        )
    }

    /// Download `model`, sending progress to `progress`. Ollama resumes a cancelled pull.
    pub async fn pull(
        &self,
        model: &str,
        progress: mpsc::UnboundedSender<PullProgress>,
        mut cancel: Cancel,
    ) -> AiResult<()> {
        validate_model_name(model)?;
        let resp = self
            .http
            .post(format!("{}/api/pull", self.base))
            .json(&serde_json::json!({ "model": model, "stream": true }))
            .send()
            .await
            .map_err(not_running)?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(AiError::new(
                ErrorKind::ModelUnavailable,
                format!("Couldn't download {model}."),
                "Check the model name and your connection.",
            )
            .with_detail(format!("HTTP {status}: {body}")));
        }
        let mut stream = resp.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(AiError::cancelled()),
                c = tokio::time::timeout(Duration::from_secs(120), stream.next()) => c,
            };
            let bytes = match chunk {
                Err(_) => {
                    return Err(AiError::new(
                        ErrorKind::Timeout,
                        "The download stalled.",
                        "Check your connection; the download resumes when you retry.",
                    ))
                }
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(not_running(e)),
                Ok(Some(Ok(b))) => b,
            };
            buf.extend_from_slice(&bytes);
            if buf.len() > 1024 * 1024 {
                buf.clear(); // a single progress line is tiny; drop garbage instead of growing
            }
            while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = buf.drain(..=nl).collect();
                let Ok(p) = serde_json::from_slice::<PullLine>(&line) else {
                    continue;
                };
                if let Some(err) = p.error {
                    return Err(AiError::new(
                        ErrorKind::ModelUnavailable,
                        format!("Couldn't download {model}."),
                        "Check the model name and free disk space.",
                    )
                    .with_detail(err));
                }
                let done = p.status == "success";
                let _ = progress.send(PullProgress {
                    status: p.status,
                    completed: p.completed,
                    total: p.total,
                    done,
                });
                if done {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    pub async fn delete(&self, model: &str) -> AiResult<()> {
        validate_model_name(model)?;
        let resp = self
            .http
            .delete(format!("{}/api/delete", self.base))
            .json(&serde_json::json!({ "model": model }))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(not_running)?;
        if resp.status().is_success() || resp.status().as_u16() == 404 {
            Ok(())
        } else {
            Err(AiError::new(
                ErrorKind::Internal,
                format!("Couldn't delete {model}."),
                "Try again.",
            ))
        }
    }
}

fn not_running(e: reqwest::Error) -> AiError {
    AiError::new(
        ErrorKind::Network,
        "Ollama is not running.",
        "Start the Ollama app, or click Start in Settings.",
    )
    .with_detail(e.to_string())
}

/// `name` or `namespace/name` with an optional `:tag`; letters, digits, `.`, `-`, `_` only.
pub fn validate_model_name(model: &str) -> AiResult<()> {
    let ok = !model.is_empty()
        && model.len() <= 128
        && model.split(['/', ':']).all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        })
        && model.matches(':').count() <= 1
        && model.matches('/').count() <= 1;
    if ok {
        Ok(())
    } else {
        Err(AiError::new(
            ErrorKind::Config,
            "That model name isn't valid.",
            "Use a name like lfm3-vl:2b.",
        ))
    }
}

pub fn is_loopback_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or("");
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(h) = host.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_are_validated() {
        for ok in ["lfm3-vl:2b", "qwen3.8:27b", "library/bonsai-2:9b", "llava"] {
            assert!(validate_model_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "../x", "a b", "x:y:z", "a/b/c", "x;rm -rf", "x\n"] {
            assert!(validate_model_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_loopback_servers_are_accepted() {
        assert!(is_loopback_url("http://127.0.0.1:11434"));
        assert!(is_loopback_url("http://localhost:11434/"));
        assert!(is_loopback_url("http://[::1]:11434"));
        assert!(!is_loopback_url("http://192.168.1.5:11434"));
        assert!(!is_loopback_url("http://127.0.0.1.evil.com:11434"));
        assert_eq!(
            Ollama::new("http://evil.example:11434").openai_base(),
            "http://127.0.0.1:11434/v1"
        );
    }

    #[test]
    fn progress_fraction_is_clamped() {
        let p = PullProgress {
            completed: 50,
            total: 200,
            ..Default::default()
        };
        assert!((p.fraction() - 0.25).abs() < 1e-6);
        assert_eq!(PullProgress::default().fraction(), 0.0);
    }

    #[test]
    fn every_os_has_an_installer() {
        for os in [Os::Windows, Os::MacOs, Os::Linux] {
            assert!(!install_methods(os).is_empty());
        }
    }
}
