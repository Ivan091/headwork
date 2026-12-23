#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

stub="$PWD/scripts/stub-cc.sh"
export CC_x86_64_pc_windows_msvc="$stub" CXX_x86_64_pc_windows_msvc="$stub" AR_x86_64_pc_windows_msvc="$stub"
rustup target add x86_64-pc-windows-msvc
cargo clippy --workspace --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
