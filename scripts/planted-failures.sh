#!/usr/bin/env bash
# Turns off one rule at a time and expects a test to fail each time. A rule
# whose absence nobody notices is not tested. Works on a copy of the sources.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
copy=$(mktemp -d)
trap 'rm -rf "$copy"' EXIT
cp -R "$root/crates" "$root/Cargo.toml" "$root/Cargo.lock" "$root/rust-toolchain.toml" "$copy/"
export CARGO_TARGET_DIR=$root/target/planted
# The tests run once for every rule, which is worth a slower first build.
export CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_PROFILE_DEV_DEBUG=0
unnoticed=0
check() { # <file> <name> <sed expression>
  local file=$copy/$1
  cp "$file" "$file.orig"
  sed -i.bak -E "$3" "$file"
  if cmp -s "$file" "$file.orig"; then echo "NOT PLANTED $2"; unnoticed=1
  elif ! (cd "$copy" && cargo build -q -p bicuspid-core 2>/dev/null); then echo "DOES NOT BUILD $2"; unnoticed=1
  elif (cd "$copy" && cargo test -q -p bicuspid-core >/dev/null 2>&1); then echo "UNNOTICED   $2"; unnoticed=1
  else echo "caught      $2"; fi
  mv "$file.orig" "$file"
}
(cd "$copy" && cargo test -q -p bicuspid-core >/dev/null 2>&1) || { echo "the tests fail before planting anything"; exit 1; }
for rules in crates/core/src/assess/{rules,moq_wasm}.rs crates/core/src/tf/judge.rs; do
  for rule in $(sed -nE 's/^    \("([a-z-]+)", [a-z_]+\),$/\1/p' "$root/$rules"); do
    check "$rules" "$rule" "/^    \\(\"$rule\", [a-z_]+\\),\$/d"
  done
done
exit $unnoticed
