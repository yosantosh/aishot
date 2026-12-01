#!/usr/bin/env bash
# Installs the prebuilt cargo-deny binary (seconds instead of minutes of compiling).
set -euo pipefail

if command -v cargo-deny >/dev/null 2>&1; then
    exit 0
fi

tag=$(curl -fsSL https://api.github.com/repos/EmbarkStudios/cargo-deny/releases/latest \
    | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n1)
if [ -z "$tag" ]; then
    echo "Could not find the latest cargo-deny release" >&2
    exit 1
fi

name="cargo-deny-${tag}-x86_64-unknown-linux-musl"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL "https://github.com/EmbarkStudios/cargo-deny/releases/download/${tag}/${name}.tar.gz" | tar -xz -C "$tmp"
install -m 755 "$tmp/$name/cargo-deny" "$HOME/.cargo/bin/cargo-deny"
cargo-deny --version
