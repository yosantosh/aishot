//! Declarative registry of the coding-agent CLIs AIShot can use as LLM providers.
//!
//! For each CLI we record, per OS, how to: find the binary, read its version, check sign-in
//! without side effects, install the latest version, sign in (browser/device flow), and update.
//! All commands are fixed argument vectors (never shell strings built from user input).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliId {
    OpenCode,
    ClaudeCode,
    Codex,
    Antigravity,
    Grok,
    Copilot,
}

impl CliId {
    pub const ALL: [CliId; 6] = [
        CliId::OpenCode,
        CliId::ClaudeCode,
        CliId::Codex,
        CliId::Antigravity,
        CliId::Grok,
        CliId::Copilot,
    ];

    pub fn key(self) -> &'static str {
        match self {
            CliId::OpenCode => "opencode",
            CliId::ClaudeCode => "claude",
            CliId::Codex => "codex",
            CliId::Antigravity => "antigravity",
            CliId::Grok => "grok",
            CliId::Copilot => "copilot",
        }
    }

    pub fn from_key(key: &str) -> Option<CliId> {
        CliId::ALL.into_iter().find(|c| c.key() == key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }
}

/// One way to install a CLI. Methods are tried in order; the first whose `requires` tool exists wins.
#[derive(Debug, Clone)]
pub struct InstallMethod {
    pub label: &'static str,
    /// Tool that must be on PATH for this method (e.g. "npm", "winget", "brew"); "" = none.
    pub requires: &'static str,
    pub argv: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInMode {
    /// Command opens the browser itself and waits for the callback (OAuth on localhost).
    BrowserCommand,
    /// Needs an interactive terminal (TUI login); AIShot opens a terminal window running it.
    Terminal,
}

/// How to check sign-in status without side effects.
#[derive(Debug, Clone, Copy)]
pub enum AuthCheck {
    /// Run argv; exit 0 (and, if `ok_marker` is set, stdout contains it) means signed in.
    Command {
        argv: &'static [&'static str],
        ok_marker: &'static str,
    },
    /// Signed in if any of these files (relative to the home dir) exists and is non-empty.
    Files(&'static [&'static str]),
    /// No cheap check exists; status is learned from the first real request.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct CliSpec {
    pub id: CliId,
    pub display_name: &'static str,
    pub vendor: &'static str,
    /// Executable names to look for (Windows also tries .cmd/.exe/.ps1 shims automatically).
    pub binaries: &'static [&'static str],
    /// Extra install dirs relative to home, checked when the binary is not on PATH.
    pub extra_dirs: &'static [&'static str],
    pub version_argv: &'static [&'static str],
    pub auth_check: AuthCheck,
    pub sign_in_argv: &'static [&'static str],
    pub sign_in_mode: SignInMode,
    /// Command shown in errors ("run `...`").
    pub login_hint: &'static str,
    pub update_argv: &'static [&'static str],
    pub install_windows: &'static [InstallMethod],
    pub install_macos: &'static [InstallMethod],
    pub install_linux: &'static [InstallMethod],
    pub homepage: &'static str,
}

impl CliSpec {
    pub fn install_methods(&self, os: Os) -> &'static [InstallMethod] {
        match os {
            Os::Windows => self.install_windows,
            Os::MacOs => self.install_macos,
            Os::Linux => self.install_linux,
        }
    }
}

const NPM: &str = "npm";

pub static REGISTRY: &[CliSpec] = &[
    CliSpec {
        id: CliId::OpenCode,
        display_name: "OpenCode",
        vendor: "opencode.ai",
        binaries: &["opencode"],
        extra_dirs: &[".opencode/bin"],
        version_argv: &["--version"],
        auth_check: AuthCheck::Command {
            argv: &["auth", "list"],
            ok_marker: "stored",
        },
        sign_in_argv: &["auth", "login"],
        sign_in_mode: SignInMode::Terminal,
        login_hint: "opencode auth login",
        update_argv: &["upgrade"],
        install_windows: &[
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "opencode-ai@latest"],
            },
            InstallMethod {
                label: "Scoop",
                requires: "scoop",
                argv: &["scoop", "install", "opencode"],
            },
        ],
        install_macos: &[
            InstallMethod {
                label: "Homebrew",
                requires: "brew",
                argv: &["brew", "install", "sst/tap/opencode"],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "opencode-ai@latest"],
            },
        ],
        install_linux: &[
            InstallMethod {
                label: "official script",
                requires: "curl",
                argv: &["sh", "-c", "curl -fsSL https://opencode.ai/install | bash"],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "opencode-ai@latest"],
            },
        ],
        homepage: "https://opencode.ai",
    },
    CliSpec {
        id: CliId::ClaudeCode,
        display_name: "Claude Code",
        vendor: "Anthropic",
        binaries: &["claude"],
        extra_dirs: &[".local/bin", ".claude/local"],
        version_argv: &["--version"],
        auth_check: AuthCheck::Command {
            argv: &["auth", "status"],
            ok_marker: "\"loggedIn\": true",
        },
        sign_in_argv: &["auth", "login"],
        sign_in_mode: SignInMode::BrowserCommand,
        login_hint: "claude auth login",
        update_argv: &["update"],
        install_windows: &[
            InstallMethod {
                label: "official installer",
                requires: "powershell",
                argv: &[
                    "powershell",
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    "irm https://claude.ai/install.ps1 | iex",
                ],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@anthropic-ai/claude-code@latest"],
            },
        ],
        install_macos: &[
            InstallMethod {
                label: "official installer",
                requires: "curl",
                argv: &["sh", "-c", "curl -fsSL https://claude.ai/install.sh | bash"],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@anthropic-ai/claude-code@latest"],
            },
        ],
        install_linux: &[
            InstallMethod {
                label: "official installer",
                requires: "curl",
                argv: &["sh", "-c", "curl -fsSL https://claude.ai/install.sh | bash"],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@anthropic-ai/claude-code@latest"],
            },
        ],
        homepage: "https://claude.com/claude-code",
    },
    CliSpec {
        id: CliId::Codex,
        display_name: "Codex",
        vendor: "OpenAI",
        binaries: &["codex"],
        extra_dirs: &[],
        version_argv: &["--version"],
        auth_check: AuthCheck::Command {
            argv: &["login", "status"],
            ok_marker: "Logged in",
        },
        sign_in_argv: &["login"],
        sign_in_mode: SignInMode::BrowserCommand,
        login_hint: "codex login",
        update_argv: &[],
        install_windows: &[
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@openai/codex@latest"],
            },
            InstallMethod {
                label: "winget",
                requires: "winget",
                argv: &[
                    "winget",
                    "install",
                    "--id",
                    "OpenAI.Codex",
                    "-e",
                    "--accept-source-agreements",
                    "--accept-package-agreements",
                ],
            },
        ],
        install_macos: &[
            InstallMethod {
                label: "Homebrew",
                requires: "brew",
                argv: &["brew", "install", "--cask", "codex"],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@openai/codex@latest"],
            },
        ],
        install_linux: &[InstallMethod {
            label: "npm",
            requires: NPM,
            argv: &["npm", "install", "-g", "@openai/codex@latest"],
        }],
        homepage: "https://developers.openai.com/codex/cli",
    },
    CliSpec {
        id: CliId::Antigravity,
        display_name: "Antigravity",
        vendor: "Google",
        binaries: &["agy"],
        extra_dirs: &[".local/bin", "AppData/Local/agy/bin"],
        version_argv: &["--version"],
        // `agy models` needs a signed-in session and has no side effects
        auth_check: AuthCheck::Command {
            argv: &["models"],
            ok_marker: "",
        },
        sign_in_argv: &[],
        sign_in_mode: SignInMode::Terminal,
        login_hint: "agy",
        update_argv: &["update"],
        // Official installers from antigravity.google/docs/getting-started (checked 2026-12-02).
        install_windows: &[InstallMethod {
            label: "official installer",
            requires: "powershell",
            argv: &[
                "powershell",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "irm https://antigravity.google/cli/install.ps1 | iex",
            ],
        }],
        install_macos: &[InstallMethod {
            label: "official installer",
            requires: "curl",
            argv: &[
                "sh",
                "-c",
                "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            ],
        }],
        install_linux: &[InstallMethod {
            label: "official installer",
            requires: "curl",
            argv: &[
                "sh",
                "-c",
                "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            ],
        }],
        homepage: "https://antigravity.google",
    },
    CliSpec {
        id: CliId::Grok,
        display_name: "Grok Build",
        vendor: "xAI",
        binaries: &["grok"],
        extra_dirs: &[".grok/bin", ".local/bin"],
        version_argv: &["--version"],
        auth_check: AuthCheck::Files(&[
            ".grok/auth.json",
            ".grok/credentials.json",
            ".grok/oauth.json",
        ]),
        // `grok login` opens the browser and saves ~/.grok/auth.json (docs.x.ai/build/overview).
        sign_in_argv: &["login"],
        sign_in_mode: SignInMode::BrowserCommand,
        login_hint: "grok login",
        update_argv: &["update"],
        // Official installers from docs.x.ai/build/overview (checked 2026-12-02).
        install_windows: &[InstallMethod {
            label: "official installer",
            requires: "powershell",
            argv: &[
                "powershell",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "irm https://x.ai/cli/install.ps1 | iex",
            ],
        }],
        install_macos: &[InstallMethod {
            label: "official installer",
            requires: "curl",
            argv: &["sh", "-c", "curl -fsSL https://x.ai/cli/install.sh | bash"],
        }],
        install_linux: &[InstallMethod {
            label: "official installer",
            requires: "curl",
            argv: &["sh", "-c", "curl -fsSL https://x.ai/cli/install.sh | bash"],
        }],
        homepage: "https://docs.x.ai/build/overview",
    },
    CliSpec {
        id: CliId::Copilot,
        display_name: "GitHub Copilot",
        vendor: "GitHub",
        binaries: &["copilot"],
        extra_dirs: &[".local/bin"],
        version_argv: &["--version"],
        auth_check: AuthCheck::Unknown,
        sign_in_argv: &["login"],
        sign_in_mode: SignInMode::BrowserCommand,
        login_hint: "copilot login",
        update_argv: &["update"],
        install_windows: &[
            InstallMethod {
                label: "winget",
                requires: "winget",
                argv: &[
                    "winget",
                    "install",
                    "--id",
                    "GitHub.Copilot",
                    "-e",
                    "--accept-source-agreements",
                    "--accept-package-agreements",
                ],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@github/copilot@latest"],
            },
        ],
        install_macos: &[
            InstallMethod {
                label: "Homebrew",
                requires: "brew",
                argv: &["brew", "install", "copilot-cli"],
            },
            InstallMethod {
                label: "npm",
                requires: NPM,
                argv: &["npm", "install", "-g", "@github/copilot@latest"],
            },
        ],
        install_linux: &[InstallMethod {
            label: "npm",
            requires: NPM,
            argv: &["npm", "install", "-g", "@github/copilot@latest"],
        }],
        homepage: "https://github.com/features/copilot/cli",
    },
];

pub fn spec(id: CliId) -> &'static CliSpec {
    REGISTRY
        .iter()
        .find(|s| s.id == id)
        .expect("every CliId has a spec")
}
