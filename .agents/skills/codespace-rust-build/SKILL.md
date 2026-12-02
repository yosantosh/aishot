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

# 6. Dependency audit (advisories, licenses, sources) with cargo-deny (prebuilt binary, deny.toml)
.\scripts\cs-build.cmd -Action audit

# 7. macOS: trigger the GitHub Actions macOS workflow on a pushed branch, wait, download to dist\macos\
.\scripts\cs-build.cmd -Action ci-mac -Ref <branch>
```

## Speed and disk rules

- Run long actions (`test`, `win-release`, `ci-mac`) as **background** commands and report each one when it finishes. Do not chain several actions in one blocking call.
- The first build after the cache is cleared recompiles about 930 crates (10 to 20 min on the 4-core Codespace). Normal incremental runs take 1 to 3 min.
- The Codespace disk is 32 GB. The script deletes `target/debug` automatically when less than 3 GB is free. Dependencies build without debug info (`[profile.dev.package."*"] debug = false` in `Cargo.toml`) to keep `target/debug` small.
- The toolchain is pinned in `rust-toolchain.toml`; rustup installs it automatically on first use.
- `gh` calls retry automatically on transient network errors (`unexpected EOF`).

## CI (GitHub Actions)

- `.github/workflows/ci.yml`: Linux fmt + clippy + test, Windows test and macOS test (run the `#[cfg(windows)]` / `#[cfg(target_os = "macos")]` tests the Codespace cannot run), cargo-deny. Runs on pushes to `main` and `phase-*` branches and on PRs. Free and unlimited because the repo is public.
- `.github/workflows/macos.yml`: macOS release build + unsigned `AIShot.dmg` artifact. Manual only (`-Action ci-mac`) until signed releases in Phase 20; `ci.yml` already tests macOS on every push.
- Pushing needs the `yosantosh` account (`gh auth switch -u yosantosh`); `cs-build` switches back to the Codespace account automatically.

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
- Windows GPUI Shader Patch: `Cargo.toml` patches `gpui-pre-windows v0.3.15` via `patches/gpui-pre-windows` (`src/precompiled_shaders_bytes.rs`) so release builds cross-compiled from Linux in Codespaces do not require `fxc.exe`. Details and the upgrade procedure are in `patches/README.md`.
