---
name: codespace-rust-build
description: >-
  Remote Rust build, test, lint, and Windows .exe cross-compilation workflow using GitHub
  Codespaces over SSH. ALWAYS use this skill whenever you need to run cargo test, cargo check,
  cargo build, cargo clippy, cargo fmt, or produce Windows .exe binaries for AIShot—NEVER
  attempt to compile Rust locally on this low-spec Windows machine.
---

# Remote Rust Builds via GitHub Codespaces

This Windows machine does **not** run Rust builds locally. All `cargo` checks, tests, and release builds execute inside the pre-provisioned GitHub Codespace **`stunning-space-winner-7v5r5xwr9q75fr5v7`** (under GitHub account `Tufankadevta-v2` collaborating on `yosantosh/aishot`).

## One-Command Wrapper (`scripts/cs-build.cmd`)

Always invoke [scripts/cs-build.cmd](../../../scripts/cs-build.cmd) (which wraps [scripts/cs-build.ps1](../../../scripts/cs-build.ps1) with `-ExecutionPolicy Bypass`):

```powershell
# 1. Run workspace unit/integration tests remotely
.\scripts\cs-build.cmd -Action test

# 2. Fast compile check across all targets
.\scripts\cs-build.cmd -Action check

# 3. Format & strict clippy check
.\scripts\cs-build.cmd -Action fmt-clippy

# 4. Cross-compile Windows release .exe(s) via cargo-xwin and download to dist\
.\scripts\cs-build.cmd -Action win-release -DownloadExe

# 5. Build Linux release binary inside Codespace
.\scripts\cs-build.cmd -Action linux-release
```

Pass `-Package <crate-name>` (for example `-Package aishot-desktop`) to target a single crate when iterating fast.

## What `cs-build.ps1` Handles Automatically

1. **Account Switching:** Checks `gh codespace list` and switches `gh` to `Tufankadevta-v2` if the local CLI is currently on `yosantosh`.
2. **Wake-on-Demand (Stopped Codespace Recovery):** Queries `/user/codespaces/<name>`; if the Codespace is `Shutdown` or `Stopped`, it sends `POST /user/codespaces/<name>/start`, polls until `Available`, and waits for `sshd` to accept connections.
3. **Sync Without `git push`:** Archives tracked + untracked non-ignored files (respecting `.gitignore`, excluding `.env`, `target/`, `dist/`), copies to `/workspaces/aishot` via `gh codespace cp`, and extracts before running Cargo.
4. **Remote Environment:** Sources `$HOME/.cargo/env` (`rustc`, `cargo`, `cargo-xwin`, `lld`, `clang`, and Linux X11/Wayland/Vulkan libs are pre-installed).
5. **Artifact Download:** With `-Action win-release -DownloadExe`, finds all `.exe` binaries in `target/x86_64-pc-windows-msvc/release/` and downloads them into `dist/`.

## Notes & Troubleshooting

- If running a custom one-off remote command directly via `gh codespace ssh`:
  ```powershell
  gh codespace ssh -c stunning-space-winner-7v5r5xwr9q75fr5v7 -- 'source "$HOME/.cargo/env" && cd /workspaces/aishot && cargo test -p aishot-core'
  ```
- Remember to switch `gh` back (`gh auth switch -u yosantosh`) if doing repo operations that require `yosantosh`, though `cs-build.cmd` will automatically switch back to `Tufankadevta-v2` next time you build.
- Windows GPUI Shader Patch: `Cargo.toml` patches `gpui-pre-windows v0.3.15` via `patches/gpui-pre-windows` (`src/precompiled_shaders_bytes.rs`) so release builds cross-compiled from Linux in Codespaces do not require `fxc.exe`.
