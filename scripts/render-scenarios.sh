#!/usr/bin/env bash
# Renders the moq-wasm chart for every test scenario, so the rule tests judge
# what the real chart produces. Usage: scripts/render-scenarios.sh <moq-wasm checkout>
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source=${1:?usage: render-scenarios.sh <moq-wasm checkout>}
helm=${HELM:-helm}
values=$root/crates/core/tests/values
out=$root/crates/core/tests/rendered
rm -f "$out"/*.yaml
for scenario in "$values"/*.yaml; do
  name=$(basename "$scenario" .yaml)
  [[ $name == _base ]] && continue
  # Each scenario states only what differs from _base.
  "$helm" template moqt "$source/deploy/helm/moq-wasm" --namespace moqt --is-upgrade \
    -f "$values/_base.yaml" -f "$scenario" |
    # The generated Secrets are new on every run and of no use to the tests.
    awk 'BEGIN { RS = "---\n"; ORS = "" } NF && $0 !~ /\nkind: Secret\n/ { print "---\n" $0 }' \
      > "$out/$name.yaml"
done
git -C "$source" rev-parse HEAD > "$out/COMMIT"
cp "$source/LICENSE" "$out/"
echo "$(ls "$out"/*.yaml | wc -l | tr -d ' ') scenarios from $(cat "$out/COMMIT")"
