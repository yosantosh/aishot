# Patched crates

## gpui-pre-windows 0.3.15

Applied via `[patch.crates-io]` in the root `Cargo.toml`.

Upstream: Zed's `gpui_windows` crate, published as `gpui-pre-windows` 0.3.15 (snapshot of `zed@a36d485`).

Why: upstream `build.rs` compiles HLSL shaders with `fxc.exe` from the Windows SDK for release builds and panics if it is missing. Our Windows binaries are cross-compiled on Linux (Codespace, `cargo xwin`), where `fxc.exe` does not exist.

Changes against the crates.io source (verified with `diff -rq`):
- `build.rs`: checks the *target* OS instead of the host OS. If `fxc.exe` is found it compiles shaders as upstream does; otherwise it copies `src/precompiled_shaders_bytes.rs` to `$OUT_DIR/shaders_bytes.rs`.
- `src/precompiled_shaders_bytes.rs` (new): shader bytecode produced by `fxc.exe` from the same `src/shaders.hlsl`.
- No other source file differs.

When upgrading `gpui-kit` / `gpui-pre`:
1. Bump the patch to the new `gpui-pre-windows` version (copy the new crate source here and reapply the `build.rs` change).
2. If `src/shaders.hlsl` changed, regenerate `precompiled_shaders_bytes.rs` on a Windows machine with the SDK (build once with `GPUI_FXC_PATH` set and copy `$OUT_DIR/shaders_bytes.rs`). A stale file means wrong rendering.
3. Run `.\scripts\cs-build.cmd -Action win-release -DownloadExe` and check the app renders.
