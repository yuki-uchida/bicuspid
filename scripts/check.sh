#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
blood pkg fetch
blood check --frozen
blood lint app cli core
if [ "$(uname)" = Darwin ]; then
  blood test --frozen
else
  blood test --frozen core cli
fi
blood build --frozen --release bicuspid.cli.main -o bicuspid
./bicuspid --version
if [ "${1:-}" = planted ]; then scripts/planted-failures.sh; fi
