#!/usr/bin/env bash
# Records the raw answers of a cluster in which step 1 of an update has been
# applied, for the tests of the programs themselves (crates/core/tests/cluster).
# Usage: capture-cluster.sh <context> <chart> <values of step 2>
set -euo pipefail
context=$1 chart=$2 next=$3
to=$(cd "$(dirname "$0")/.." && pwd)/crates/core/tests/cluster
kube=(kubectl --context "$context" -n moqt)
helm=(helm --kube-context "$context" -n moqt)
of=(-l app.kubernetes.io/instance=moqt -o json)
"${kube[@]}" get statefulsets.apps,deployments.apps,services,persistentvolumeclaims "${of[@]}" >"$to/workloads.json"
"${kube[@]}" get pods "${of[@]}" >"$to/pods.json"
"${kube[@]}" get secrets -o name >"$to/secrets.txt"
"${kube[@]}" get nodes -o json | jq -c 'del(.items[].status.images)' >"$to/nodes.json"
redis=$("${kube[@]}" get pods -o name | grep -- -redis-)
# The keys that Cutover's own script returns, in the same shape.
keys=$("${kube[@]}" exec "$redis" -- redis-cli --raw KEYS 'relay:*')
for key in $keys; do
  "${kube[@]}" exec "$redis" -- redis-cli --json HGETALL "$key"
done | jq -sc 'map(select(.relay_id))' >"$to/registry.json"
"${helm[@]}" status moqt -o json | jq '{name, namespace, version, info: (.info | del(.resources, .notes)), config: {auth: {token: "PLANTED-SECRET"}}}' >"$to/status.json"
# A Secret whose content must not come out of Cutover anywhere.
plant() { sed -E '/^kind: Secret$/,/^---$/ s/^(  [A-Za-z0-9_.-]+: ).*[A-Za-z0-9+/=]{12,}"?$/\1"UExBTlRFRC1TRUNSRVQ="/'; }
"${helm[@]}" get manifest moqt | plant >"$to/before.yaml"
"${helm[@]}" template moqt "$chart" -f "$next" --is-upgrade --no-hooks --dry-run=server | plant >"$to/after.yaml"
