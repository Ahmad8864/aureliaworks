#!/usr/bin/env bash
# Release build inside the sniper SDK.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
image="${SNIPER_SDK:-registry.gitlab.steamos.cloud/steamrt/sniper/sdk:latest}"
mkdir -p "$root/target/sniper-rust"
docker run --rm -u "$(id -u):$(id -g)" \
    -v "$root:/src" -w /src \
    -v "$root/target/sniper-rust:/rust" \
    -e RUSTUP_HOME=/rust/rustup -e CARGO_HOME=/rust/cargo \
    -e CARGO_TARGET_DIR=/src/target/sniper \
    "$image" bash -c '
        set -e
        if [ ! -x /rust/cargo/bin/cargo ]; then
            curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
        fi
        /rust/cargo/bin/cargo build --release --lib
    '
"$root/scripts/check-glibc.sh" "$root/target/sniper/release/libsteamclient.so"
