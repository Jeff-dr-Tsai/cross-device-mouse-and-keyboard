#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
cargo fmt --all --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo clippy --locked --offline --all-targets --target x86_64-pc-windows-gnullvm -- -D warnings
cargo build --release --locked --offline
cargo test --release --locked --offline
python3 tests/profile_menu.py
