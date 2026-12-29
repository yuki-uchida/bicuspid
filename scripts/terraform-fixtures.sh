#!/usr/bin/env bash
# Plans before.tf → after.tf with the real Terraform and Google provider. It
# never talks to Google Cloud: the state is made from the plan that creates
# before.tf, and the second plan does not refresh.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
here=$root/crates/core/tests/terraform
terraform=${TERRAFORM:-terraform}
work=${WORK:-$(mktemp -d)}
export GOOGLE_OAUTH_ACCESS_TOKEN=offline GOOGLE_PROJECT=example TF_VAR_db_password=hunter2 CHECKPOINT_DISABLE=1
cat > "$work/versions.tf" <<'TF'
terraform {
  required_providers {
    google = { source = "hashicorp/google" }
  }
}
provider "google" {
  project = "example"
}
variable "db_password" {
  type      = string
  sensitive = true
}
TF
rm -f "$work"/terraform.tfstate* "$work/main.tf"
"$terraform" -chdir="$work" init -no-color -input=false > /dev/null
cp "$here/before.tf" "$work/main.tf"
"$terraform" -chdir="$work" plan -no-color -input=false -out=create.tfplan > /dev/null
"$terraform" -chdir="$work" show -json create.tfplan > "$work/create.json"
"$terraform" -chdir="$work" providers schema -json > "$work/schema.json"
python3 - "$work" <<'PY'
import json, sys
work = sys.argv[1]
plan = json.load(open(f"{work}/create.json"))
schemas = json.load(open(f"{work}/schema.json"))["provider_schemas"]["registry.terraform.io/hashicorp/google"]["resource_schemas"]
paths = {
    "google_compute_network": "projects/example/global/networks/{name}",
    "google_compute_subnetwork": "projects/example/regions/asia-northeast1/subnetworks/{name}",
    "google_compute_firewall": "projects/example/global/firewalls/{name}",
    "google_container_cluster": "projects/example/locations/asia-northeast1/clusters/{name}",
    "google_container_node_pool": "projects/example/locations/asia-northeast1/clusters/moq/nodePools/{name}",
}
ids = {r["address"]: paths.get(r["type"], "{type}/{name}").format(type=r["type"], name=r["values"].get("name") or r["name"])
       for r in plan["planned_values"]["root_module"]["resources"]}
config = {r["address"]: r for r in plan["configuration"]["root_module"]["resources"]}
def references(address, field):
    for ref in config[address]["expressions"].get(field, {}).get("references", []):
        base, _, attribute = ref.rpartition(".")
        if base in ids:
            return ids[base] if attribute == "id" else None
resources = []
for r in plan["planned_values"]["root_module"]["resources"]:
    schema = schemas[r["type"]]
    values = {name: None for name in schema["block"].get("attributes", {})}
    values |= {name: [] for name, block in schema["block"].get("block_types", {}).items() if block["nesting_mode"] != "single"}
    values |= {name: None for name, block in schema["block"].get("block_types", {}).items() if block["nesting_mode"] == "single"}
    values |= r["values"]
    values["id"] = ids[r["address"]]
    for field in values:
        if values[field] is None and field in config[r["address"]]["expressions"]:
            values[field] = references(r["address"], field)
        # A real state has no unset collection; null would plan a needless update.
        kind = schema["block"].get("attributes", {}).get(field, {}).get("type")
        if values[field] is None and isinstance(kind, list):
            values[field] = {} if kind[0] == "map" else []
    if r["type"] == "google_container_cluster":
        values["node_locations"] = ["asia-northeast1-a", "asia-northeast1-b", "asia-northeast1-c"]
    if r["type"] == "google_compute_instance":
        values["network_interface"][0] |= {"subnetwork": ids["google_compute_subnetwork.relay"], "subnetwork_project": "example"}
    resources.append({"mode": "managed", "type": r["type"], "name": r["name"],
        "provider": 'provider["registry.terraform.io/hashicorp/google"]',
        "instances": [{"schema_version": schema["version"], "attributes": values,
                       "sensitive_attributes": []}]})
json.dump({"version": 4, "terraform_version": plan["terraform_version"], "serial": 1,
           "lineage": "00000000-0000-0000-0000-000000000000", "outputs": {}, "resources": resources},
          open(f"{work}/terraform.tfstate", "w"))
PY
cp "$here/after.tf" "$work/main.tf"
TF_VAR_db_password=hunter3 "$terraform" -chdir="$work" plan -no-color -input=false -refresh=false -out=tfplan > "$work/plan.txt"
"$terraform" -chdir="$work" show -json tfplan > "$here/plan.json"
"$terraform" -chdir="$work" show -json > "$here/state.json"
grep -E '^Plan:' "$work/plan.txt"

# A plan file with the state it was made on.
small=$(mktemp -d)
printf 'resource "terraform_data" "a" {\n  input = "one"\n}\n' > "$small/main.tf"
"$terraform" -chdir="$small" init -no-color > /dev/null
"$terraform" -chdir="$small" apply -auto-approve -no-color > /dev/null
"$terraform" -chdir="$small" plan -no-color -replace=terraform_data.a -out=tfplan > /dev/null
"$terraform" -chdir="$small" state pull > "$here/small.tfstate"
cp "$small/tfplan" "$here/small.tfplan"
