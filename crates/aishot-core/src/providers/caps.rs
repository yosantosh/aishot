//! What each provider can do, so the UI and planner don't have to special-case providers.

use serde::Serialize;

use crate::cli_registry::CliId;
use crate::config::Effort;

/// How screenshots reach the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageInput {
    /// Inline base64 in the request (APIs, Claude Code stream-json).
    Inline,
    /// A file path flag (`codex --image`, `opencode --file`).
    FileFlag,
    /// The prompt names the file and the agent opens it with its own file tool.
    AgentReadsFile,
    /// No image support.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub images: ImageInput,
    /// Effort levels the provider accepts, low to high. Empty = no control.
    pub efforts: &'static [Effort],
    /// Follow-up questions can resume the provider's own session.
    pub resume: bool,
    /// A coding agent with tools (needs the tools-off / read-only rules in `docs/security.md`).
    pub is_agent: bool,
}

const ALL_EFFORTS: &[Effort] = &[Effort::Low, Effort::Medium, Effort::High];

pub fn cli_capabilities(id: CliId) -> Capabilities {
    let (images, efforts) = match id {
        CliId::ClaudeCode => (ImageInput::Inline, ALL_EFFORTS),
        CliId::Codex => (ImageInput::FileFlag, ALL_EFFORTS),
        CliId::OpenCode => (ImageInput::FileFlag, &[][..]),
        CliId::Antigravity => (ImageInput::AgentReadsFile, ALL_EFFORTS),
        CliId::Grok => (ImageInput::AgentReadsFile, &[][..]),
        CliId::Copilot => (ImageInput::AgentReadsFile, &[][..]),
    };
    Capabilities {
        images,
        efforts,
        resume: true,
        is_agent: true,
    }
}

/// OpenAI-compatible APIs (cloud, Ollama, LM Studio): images inline, effort via
/// `reasoning_effort` on models that support it.
pub const API_CAPABILITIES: Capabilities = Capabilities {
    images: ImageInput::Inline,
    efforts: ALL_EFFORTS,
    resume: false,
    is_agent: false,
};

/// The effort to send, or `None` when the provider has no control (the UI hides the selector).
pub fn effort_for(caps: &Capabilities, wanted: Effort) -> Option<Effort> {
    caps.efforts.contains(&wanted).then_some(wanted)
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cli_can_take_images_and_is_marked_as_agent() {
        for id in CliId::ALL {
            let c = cli_capabilities(id);
            assert_ne!(c.images, ImageInput::None, "{id:?}");
            assert!(c.is_agent);
        }
        let api = API_CAPABILITIES;
        assert!(!api.is_agent && api.images == ImageInput::Inline);
    }

    #[test]
    fn effort_is_dropped_when_unsupported() {
        assert_eq!(
            effort_for(&cli_capabilities(CliId::Grok), Effort::High),
            None
        );
        assert_eq!(
            effort_for(&cli_capabilities(CliId::Codex), Effort::High),
            Some(Effort::High)
        );
    }
}
