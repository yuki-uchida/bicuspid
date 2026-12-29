#!/usr/bin/env bash
# What a change has to pass. The app is part of it on macOS only.
#   scripts/check.sh           format, lints, tests, dependencies
#   scripts/check.sh planted   and that the tests notice each missing rule
set -euo pipefail
cd "$(dirname "$0")/.."
packages=()
[ "$(uname)" != Darwin ] || packages=(--workspace)

cargo fmt --all --check
cargo clippy "${packages[@]+"${packages[@]}"}" --all-targets --all-features --locked -- -D warnings
cargo test "${packages[@]+"${packages[@]}"}" --locked
if command -v cargo-deny >/dev/null; then
  cargo deny --locked check
else
  echo "注意: cargo-deny がないため、依存の検査を飛ばしました（cargo install cargo-deny）" >&2
  [ -z "${CI:-}" ] || exit 1
fi
[ "${1:-}" != planted ] || scripts/planted-failures.sh
