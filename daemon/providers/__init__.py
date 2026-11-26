"""LLM provider adapters for AIShot."""

from .antigravity_provider import AntigravityAdapter
from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks, resolve_cli, subprocess_env
from .claude_provider import ClaudeAdapter
from .codex_provider import CodexAdapter
from .openai_compat_provider import OPENAI_PRESETS, OpenAICompatAdapter
from .opencode_provider import OpenCodeAdapter

__all__ = [
    "AntigravityAdapter",
    "ClaudeAdapter",
    "CodexAdapter",
    "ModelInfo",
    "OPENAI_PRESETS",
    "OpenAICompatAdapter",
    "OpenCodeAdapter",
    "ProviderAdapter",
    "ProviderStatus",
    "StreamCallbacks",
    "resolve_cli",
    "subprocess_env",
]
