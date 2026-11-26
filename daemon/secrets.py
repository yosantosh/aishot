"""Secure API key storage using GNOME Keyring (Secret-1) with 0600 file fallback."""

from __future__ import annotations

import json
import os
from pathlib import Path

try:
    import gi

    gi.require_version("Secret", "1")
    from gi.repository import Secret

    _HAS_SECRET = True
    _SCHEMA = Secret.Schema.new(
        "io.github.aishot.ApiKey",
        Secret.SchemaFlags.NONE,
        {"profile_id": Secret.SchemaAttributeType.STRING},
    )
except Exception:  # pragma: no cover - headless fallback
    _HAS_SECRET = False
    Secret = None
    _SCHEMA = None


def _fallback_path() -> Path:
    cfg = Path(os.environ.get("XDG_CONFIG_HOME", os.path.expanduser("~/.config"))) / "aishot"
    cfg.mkdir(parents=True, exist_ok=True)
    return cfg / "secrets.json"


def _read_fallback() -> dict[str, str]:
    p = _fallback_path()
    if not p.exists():
        return {}
    try:
        return json.loads(p.read_text(encoding="utf-8"))
    except Exception:
        return {}


def _write_fallback(data: dict[str, str]) -> None:
    p = _fallback_path()
    fd = os.open(str(p), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(data, f, indent=2)


def store_api_key(profile_id: str, api_key: str) -> None:
    if not api_key:
        delete_api_key(profile_id)
        return
    if _HAS_SECRET and _SCHEMA is not None:
        try:
            ok = Secret.password_store_sync(
                _SCHEMA,
                {"profile_id": profile_id},
                Secret.COLLECTION_DEFAULT,
                f"AIShot API Key ({profile_id})",
                api_key,
                None,
            )
            if ok:
                # Also remove any old fallback copy if keyring succeeded.
                fb = _read_fallback()
                if profile_id in fb:
                    del fb[profile_id]
                    _write_fallback(fb)
                return
        except Exception:
            pass
    fb = _read_fallback()
    fb[profile_id] = api_key
    _write_fallback(fb)


def get_api_key(profile_id: str) -> str:
    if _HAS_SECRET and _SCHEMA is not None:
        try:
            val = Secret.password_lookup_sync(_SCHEMA, {"profile_id": profile_id}, None)
            if val:
                return val
        except Exception:
            pass
    return _read_fallback().get(profile_id, "")


def delete_api_key(profile_id: str) -> None:
    if _HAS_SECRET and _SCHEMA is not None:
        try:
            Secret.password_clear_sync(_SCHEMA, {"profile_id": profile_id}, None)
        except Exception:
            pass
    fb = _read_fallback()
    if profile_id in fb:
        del fb[profile_id]
        _write_fallback(fb)
