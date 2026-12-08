#!/usr/bin/env bash
# Run everything CI runs. Usage: scripts/check.sh
set -euo pipefail
cd "$(dirname "$0")/.."
if cargo fmt --version >/dev/null 2>&1; then cargo fmt --all --check; else echo "note: rustfmt not installed, skipping format check"; fi
if cargo clippy --version >/dev/null 2>&1; then cargo clippy --workspace --all-targets -- -D warnings; else echo "note: clippy not installed, skipping lints"; fi
cargo build --workspace
cargo test --workspace
cargo run -q -p frc-driver -- doctor
