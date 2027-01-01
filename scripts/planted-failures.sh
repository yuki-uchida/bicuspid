#!/usr/bin/env bash
# Skip one rule at a time in a disposable copy. A compiler error is not a catch.
set -euo pipefail
cd "$(dirname "$0")/.."
copy=$(mktemp -d)
trap 'rm -rf "$copy"' EXIT
cp -R core cli app fixtures examples workspace.blood package.lock "$copy/"
cd "$copy"
blood test core
unnoticed=0
if [ "$#" -eq 0 ]; then set -- rules moq_wasm tf_judge; fi
for group in "$@"; do
  file=core/$group.blood
  cp "$file" original
  rules=$(sed -nE 's/^        \("([a-z0-9-]+)", [a-z_0-9]+\),$/\1/p' original)
  [ -n "$rules" ] || exit 1
  key=rule.0
  if [ "$group" = tf_judge ]; then key=name; fi
  for rule in $rules; do
    sed "/^    for .* in rules {/a\\
        if $key == \"$rule\" { continue }
" original > "$file"
    if cmp -s original "$file"; then echo "NOT PLANTED $rule"; exit 1; fi
    blood check core
    if blood test core -x >result 2>&1; then
      echo "UNNOTICED $rule"
      unnoticed=1
    elif grep -Eq 'failed=[1-9]|^FAIL ' result; then
      echo "caught $rule"
    else
      cat result
      exit 1
    fi
  done
  mv original "$file"
done
exit "$unnoticed"
