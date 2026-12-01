//! Detect, install, update and sign in to the CLI providers, and report one simple status per CLI.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::cli_registry::{spec, AuthCheck, CliId, CliSpec, Os, SignInMode, REGISTRY};
use crate::error::{AiError, ErrorKind};
use crate::process;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliState {
    /// Installed, signed in (or no cheap check exists and nothing is known to be wrong)
    Ready,
    NotInstalled,
    NotSignedIn,
    /// Installed but something failed (shown with the error + fix)
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct CliStatus {
    pub id: CliId,
    pub key: &'static str,
    pub display_name: &'static str,
    pub state: CliState,
    pub binary: Option<PathBuf>,
    pub version: String,
    /// What the single action button should do in this state: "install", "sign_in", "retry", or ""
    pub action: &'static str,
    /// Install method that would be used ("npm", "winget", ...), or "" if none is available
    pub install_via: String,
    pub error: Option<AiError>,
}

const VERSION_TIMEOUT: Duration = Duration::from_secs(8);
const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

fn install_choice(s: &CliSpec, os: Os) -> Option<&'static crate::cli_registry::InstallMethod> {
    s.install_methods(os)
        .iter()
        .find(|m| m.requires.is_empty() || process::find_binary(&[m.requires], &[]).is_some())
}

fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(80)
        .collect()
}

/// Full status of one CLI (fast: a version call and a read-only auth check, run concurrently).
pub async fn status(id: CliId) -> CliStatus {
    let s = spec(id);
    let os = Os::current();
    let install_via = install_choice(s, os)
        .map(|m| m.label.to_string())
        .unwrap_or_default();
    let mut st = CliStatus {
        id,
        key: id.key(),
        display_name: s.display_name,
        state: CliState::NotInstalled,
        binary: None,
        version: String::new(),
        action: if install_via.is_empty() {
            ""
        } else {
            "install"
        },
        install_via: install_via.clone(),
        error: None,
    };
    let Some(bin) = process::find_binary(s.binaries, s.extra_dirs) else {
        if install_via.is_empty() {
            st.error = Some(AiError::new(
                ErrorKind::NotInstalled,
                format!("{} is not installed.", s.display_name),
                if s.install_methods(os).is_empty() {
                    format!("Install it from {}.", s.homepage)
                } else {
                    "Install Node.js (npm) first, then click Install.".to_string()
                },
            ));
        }
        return st;
    };
    st.binary = Some(bin.clone());

    let version_fut = process::run_argv(&bin, s.version_argv, VERSION_TIMEOUT);
    let auth_fut = check_auth(s, &bin);
    let (ver, auth) = tokio::join!(version_fut, auth_fut);
    match ver {
        Ok(out) if !out.timed_out => st.version = first_line(&out.combined()),
        Ok(_) => {}
        Err(e) => {
            st.state = CliState::Error;
            st.action = "retry";
            st.error = Some(
                AiError::new(
                    ErrorKind::Internal,
                    format!("{} could not be started.", s.display_name),
                    "Reinstall it with Install, then retry.",
                )
                .with_detail(e.to_string()),
            );
            return st;
        }
    }
    match auth {
        AuthResult::SignedIn | AuthResult::Unknown => {
            st.state = CliState::Ready;
            st.action = "";
        }
        AuthResult::SignedOut(detail) => {
            st.state = CliState::NotSignedIn;
            st.action = "sign_in";
            st.error = Some(
                AiError::new(
                    ErrorKind::NotSignedIn,
                    format!("{} is not signed in.", s.display_name),
                    format!("Click Sign in, or run `{}`.", s.login_hint),
                )
                .with_detail(detail),
            );
        }
        AuthResult::Failed(err) => {
            st.state = CliState::Error;
            st.action = "retry";
            st.error = Some(err);
        }
    }
    st
}

/// Status of every known CLI, checked in parallel.
pub async fn status_all() -> Vec<CliStatus> {
    let futs = CliId::ALL.into_iter().map(status);
    futures_util::future::join_all(futs).await
}

enum AuthResult {
    SignedIn,
    SignedOut(String),
    Unknown,
    Failed(AiError),
}

async fn check_auth(s: &CliSpec, bin: &Path) -> AuthResult {
    match s.auth_check {
        AuthCheck::Unknown => AuthResult::Unknown,
        AuthCheck::Files(rel) => {
            let Some(home) = dirs::home_dir() else {
                return AuthResult::Unknown;
            };
            let found = rel.iter().any(|r| {
                std::fs::metadata(home.join(r))
                    .map(|m| m.len() > 2)
                    .unwrap_or(false)
            });
            if found {
                AuthResult::SignedIn
            } else {
                AuthResult::SignedOut("no saved credentials".into())
            }
        }
        AuthCheck::Command { argv, ok_marker } => {
            match process::run_argv(bin, argv, AUTH_TIMEOUT).await {
                Ok(out) if out.timed_out => AuthResult::Unknown,
                Ok(out) => {
                    let text = out.combined();
                    let marker_ok = ok_marker.is_empty() || text.contains(ok_marker);
                    if out.ok() && marker_ok {
                        AuthResult::SignedIn
                    } else {
                        let err = AiError::classify(s.display_name, s.login_hint, &text);
                        if err.kind == ErrorKind::NotSignedIn || (out.ok() && !marker_ok) {
                            AuthResult::SignedOut(text)
                        } else if err.kind == ErrorKind::Network {
                            AuthResult::Failed(err)
                        } else {
                            // Unclear failure of a status command: assume sign-in is the fix
                            AuthResult::SignedOut(text)
                        }
                    }
                }
                Err(e) => AuthResult::Failed(
                    AiError::new(
                        ErrorKind::Internal,
                        format!("{} could not be started.", s.display_name),
                        "Reinstall it with Install.",
                    )
                    .with_detail(e.to_string()),
                ),
            }
        }
    }
}

/// Install the latest version with the best method available on this OS.
pub async fn install(id: CliId) -> Result<CliStatus, AiError> {
    let s = spec(id);
    let os = Os::current();
    let method = install_choice(s, os).ok_or_else(|| {
        AiError::new(
            ErrorKind::NotInstalled,
            format!("No installer available for {} here.", s.display_name),
            if s.install_methods(os).is_empty() {
                format!("Install it from {}.", s.homepage)
            } else {
                "Install Node.js (npm) first, then click Install.".into()
            },
        )
    })?;
    tracing::info!("installing {} via {}", s.display_name, method.label);
    let out = process::run_tool(method.argv, INSTALL_TIMEOUT)
        .await
        .map_err(|e| {
            AiError::new(
                ErrorKind::Internal,
                format!("Couldn't start the {} installer.", method.label),
                "Check that it is installed and on PATH.",
            )
            .with_detail(e.to_string())
        })?;
    if out.timed_out {
        return Err(AiError::new(
            ErrorKind::Timeout,
            format!("Installing {} took too long.", s.display_name),
            "Check your connection and click Install again.",
        ));
    }
    if !out.ok() {
        let text = out.combined();
        let low = text.to_lowercase();
        let fix = if low.contains("eacces")
            || low.contains("permission denied")
            || low.contains("access is denied")
        {
            "Permission denied: run AIShot's installer as your user, or fix npm's global folder permissions."
        } else if low.contains("network") || low.contains("etimedout") || low.contains("enotfound")
        {
            "Network error: check your connection and try again."
        } else {
            "Try again; if it keeps failing, install it manually from the provider's website."
        };
        return Err(AiError::new(
            ErrorKind::Internal,
            format!("Installing {} failed.", s.display_name),
            fix,
        )
        .with_detail(text));
    }
    Ok(status(id).await)
}

/// Update an installed CLI to its latest version.
pub async fn update(id: CliId) -> Result<CliStatus, AiError> {
    let s = spec(id);
    let bin = process::find_binary(s.binaries, s.extra_dirs).ok_or_else(|| {
        AiError::new(
            ErrorKind::NotInstalled,
            format!("{} is not installed.", s.display_name),
            "Click Install.",
        )
    })?;
    if s.update_argv.is_empty() {
        // No self-update command: reinstall @latest with the package manager
        return install(id).await;
    }
    let out = process::run_argv(&bin, s.update_argv, INSTALL_TIMEOUT)
        .await
        .map_err(|e| {
            AiError::new(ErrorKind::Internal, "Update failed.", "Try again.")
                .with_detail(e.to_string())
        })?;
    if !out.ok() {
        return Err(AiError::classify(
            s.display_name,
            s.login_hint,
            &out.combined(),
        ));
    }
    Ok(status(id).await)
}

/// What the UI must do to sign the user in.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignInPlan {
    /// Run this argv in the background; the CLI opens the browser and finishes by itself.
    Background { program: PathBuf, args: Vec<String> },
    /// Open a terminal window running this argv (interactive login).
    Terminal { program: PathBuf, args: Vec<String> },
    /// No login command: tell the user what to do.
    Manual { message: String },
}

pub fn sign_in_plan(id: CliId) -> Result<SignInPlan, AiError> {
    let s = spec(id);
    let bin = process::find_binary(s.binaries, s.extra_dirs).ok_or_else(|| {
        AiError::new(
            ErrorKind::NotInstalled,
            format!("{} is not installed.", s.display_name),
            "Click Install first.",
        )
    })?;
    let args: Vec<String> = s.sign_in_argv.iter().map(|a| a.to_string()).collect();
    if args.is_empty() && s.sign_in_mode == SignInMode::Terminal && id != CliId::Antigravity {
        return Ok(SignInPlan::Manual {
            message: format!("Open a terminal and run `{}` to sign in.", s.login_hint),
        });
    }
    Ok(match s.sign_in_mode {
        SignInMode::BrowserCommand => SignInPlan::Background { program: bin, args },
        SignInMode::Terminal => SignInPlan::Terminal { program: bin, args },
    })
}

/// Start a background browser sign-in and wait for it (the CLI exits after the OAuth callback).
pub async fn sign_in_background(id: CliId, timeout: Duration) -> Result<CliStatus, AiError> {
    let s = spec(id);
    match sign_in_plan(id)? {
        SignInPlan::Background { program, args } => {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = process::run_argv(&program, &refs, timeout)
                .await
                .map_err(|e| {
                    AiError::new(ErrorKind::Internal, "Couldn't start sign-in.", "Try again.")
                        .with_detail(e.to_string())
                })?;
            if out.timed_out {
                return Err(AiError::new(
                    ErrorKind::Timeout,
                    "Sign-in wasn't finished in time.",
                    "Finish signing in in the browser, then click Sign in again.",
                ));
            }
            let st = status(id).await;
            if st.state == CliState::Ready {
                Ok(st)
            } else {
                Err(AiError::classify(
                    s.display_name,
                    s.login_hint,
                    &out.combined(),
                ))
            }
        }
        _ => Err(AiError::new(
            ErrorKind::Config,
            "This provider signs in from a terminal.",
            format!("Run `{}`.", s.login_hint),
        )),
    }
}

/// All specs, for UIs that list providers before any status is known.
pub fn known() -> &'static [CliSpec] {
    REGISTRY
}
