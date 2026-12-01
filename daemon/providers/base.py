"""Shared data models, CLI path resolution, and abstract base for AIShot provider adapters."""

from __future__ import annotations

import os
import shutil
import threading
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable


EXTRA_BIN_DIRS = [
    "~/.local/bin",
    "~/.opencode/bin",
    "~/.npm-global/bin",
    "~/.cargo/bin",
    "/usr/local/bin",
    "/snap/bin",
]


def subprocess_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    """Build subprocess environment ensuring user-local CLI directories are on PATH."""
    env = dict(os.environ)
    path_parts = [p for p in env.get("PATH", "").split(os.pathsep) if p]
    seen = set(path_parts)
    for d in EXTRA_BIN_DIRS:
        expanded = os.path.expanduser(d)
        if expanded not in seen and os.path.isdir(expanded):
            path_parts.insert(0, expanded)
            seen.add(expanded)
    env["PATH"] = os.pathsep.join(path_parts)
    env.setdefault("NO_COLOR", "1")
    env.setdefault("TERM", "dumb")
    if extra:
        env.update(extra)
    return env


def resolve_cli(binary_name: str) -> str | None:
    """Locate a CLI executable across PATH and common user install directories."""
    env = subprocess_env()
    found = shutil.which(binary_name, path=env["PATH"])
    if found:
        return found
    for d in EXTRA_BIN_DIRS:
        candidate = Path(os.path.expanduser(d)) / binary_name
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    return None


def image_mime(path: str) -> str:
    ext = Path(path).suffix.lower()
    if ext in (".jpg", ".jpeg"):
        return "image/jpeg"
    if ext == ".webp":
        return "image/webp"
    return "image/png"


@dataclass
class ModelInfo:
    model_id: str
    display_name: str
    group_name: str = ""
    supports_vision: bool = True
    is_recent: bool = False
    meta: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "model_id": self.model_id,
            "display_name": self.display_name,
            "group_name": self.group_name,
            "supports_vision": self.supports_vision,
            "is_recent": self.is_recent,
            "meta": self.meta,
        }


@dataclass
class ProviderStatus:
    provider_id: str
    kind: str
    display_name: str
    available: bool
    connected: bool
    reason: str = ""
    binary_path: str = ""
    base_url: str = ""
    default_model: str = ""
    model_count: int = 0
    requires_api_key: bool = False
    detected_source: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "provider_id": self.provider_id,
            "kind": self.kind,
            "display_name": self.display_name,
            "available": self.available,
            "connected": self.connected,
            "reason": self.reason,
            "binary_path": self.binary_path,
            "base_url": self.base_url,
            "default_model": self.default_model,
            "model_count": self.model_count,
            "requires_api_key": self.requires_api_key,
            "detected_source": self.detected_source,
        }


@dataclass
class StreamCallbacks:
    on_delta: Callable[[str], None]
    on_status: Callable[[str], None]
    on_done: Callable[[str, str, int], None]
    on_error: Callable[[str], None]


class ProviderAdapter(ABC):
    """Base interface implemented by all LLM provider backends."""

    kind: str = ""

    @abstractmethod
    def probe(self, config: dict[str, Any]) -> ProviderStatus:
        """Fast availability & auth check (safe to run concurrently)."""

    @abstractmethod
    def list_models(self, config: dict[str, Any], force_refresh: bool = False) -> list[ModelInfo]:
        """Discover models from local daemon/cache/API/CLI."""

    def one_click_connect(self, config: dict[str, Any]) -> tuple[bool, str]:
        """Attempt zero-config local discovery/service warm-up."""
        st = self.probe(config)
        return (st.connected, st.reason or ("Connected" if st.connected else "Unavailable"))

    def prewarm(self, config: dict[str, Any], model_id: str) -> None:
        """Optional: prepare connections/sessions ahead of the next turn. Must not block long."""

    @abstractmethod
    def run_turn(
        self,
        config: dict[str, Any],
        model_id: str,
        prompt: str,
        images: list[str],
        history_messages: list[dict[str, Any]],
        provider_session_id: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
    ) -> None:
        """Execute a multimodal or follow-up turn, streaming deltas via callbacks."""
