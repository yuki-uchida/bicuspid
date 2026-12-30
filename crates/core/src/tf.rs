//! What Terraform knows about the infrastructure, and what a plan does to it.

pub mod estate;
mod judge;
pub mod progress;
pub(crate) mod release;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::LazyLock,
};

use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    assess::Finding,
    collect::{InputDigest, Reader, SAVED},
    config::{Environment, Terraform},
    diff::{Action, FieldChange, compare},
    exec::{Query, Tools},
    live::{Fetched, LiveState},
    object::{hide_in, hide_value},
    review::{self, Review, Row, Tool},
};

/// One resource as Terraform last saw it, with secrets hidden.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    pub address: String,
    pub kind: String,
    pub values: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub address: String,
    pub kind: String,
    pub action: PlannedAction,
    pub before: Value,
    /// Without what is only known after the apply; `unknown` marks that.
    pub after: Value,
    pub unknown: Value,
    /// The fields that make Terraform replace instead of update.
    pub replace_paths: Vec<String>,
    /// The arguments the configuration sets. The provider computes the rest.
    pub configured: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedAction {
    Create,
    Update,
    Delete,
    /// The old one goes before the new one comes.
    DeleteThenCreate,
    CreateThenDelete,
    /// Terraform stops managing it; the real thing stays.
    Forget,
    /// Terraform starts managing something that exists.
    Import,
}

impl PlannedAction {
    pub fn replaces(self) -> bool {
        matches!(self, Self::DeleteThenCreate | Self::CreateThenDelete)
    }

    /// The real thing goes.
    pub fn deletes(self) -> bool {
        self == Self::Delete || self.replaces()
    }

    pub fn shown(self) -> Action {
        match self {
            Self::Create => Action::Create,
            Self::Update | Self::Import => Action::Update,
            Self::Delete | Self::Forget => Action::Delete,
            Self::DeleteThenCreate | Self::CreateThenDelete => Action::Replace,
        }
    }
}

/// `terraform show -json` of a plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// When `terraform plan` ran.
    pub planned_at: Option<Timestamp>,
    pub terraform_version: String,
    pub errored: bool,
    /// False with `-target` or deferred changes.
    pub complete: bool,
    /// The resources before the change, refreshed by `terraform plan`.
    pub resources: Vec<Resource>,
    pub changes: Vec<Change>,
    /// What was changed outside of Terraform since its last apply.
    pub drift: Vec<Change>,
}

impl Plan {
    pub fn parse(text: &str) -> Result<Self> {
        let plan: Value =
            serde_json::from_str(text).context("terraform show の出力を JSON として読めません")?;
        let version = plan["format_version"].as_str().unwrap_or_default();
        ensure!(
            version.starts_with("1."),
            "この plan の形式 {version:?} には対応していません"
        );
        ensure!(
            plan.get("planned_values").is_some() || plan.get("resource_changes").is_some(),
            "これは plan ではありません（terraform plan -out で作ったファイルを指定してください）"
        );
        Ok(Self {
            planned_at: plan["timestamp"]
                .as_str()
                .and_then(|text| text.parse().ok()),
            terraform_version: plan["terraform_version"]
                .as_str()
                .unwrap_or("不明")
                .to_owned(),
            errored: plan["errored"].as_bool().unwrap_or(false),
            // Older versions do not say, and cannot defer a change either.
            complete: plan["complete"].as_bool().unwrap_or(true),
            resources: resources(&plan["prior_state"]["values"]),
            changes: changes(
                &plan["resource_changes"],
                &arguments(&plan["configuration"]),
            )?,
            drift: changes(&plan["resource_drift"], &BTreeMap::new())?,
        })
    }
}

/// `terraform show -json` of the state.
pub fn parse_state(text: &str) -> Result<Vec<Resource>> {
    let state: Value =
        serde_json::from_str(text).context("terraform show の出力を JSON として読めません")?;
    Ok(resources(&state["values"]))
}

fn resources(values: &Value) -> Vec<Resource> {
    fn add(module: &Value, out: &mut Vec<Resource>) {
        for resource in module["resources"].as_array().into_iter().flatten() {
            if resource["mode"] != "managed" {
                continue;
            }
            let (Some(address), Some(kind)) =
                (resource["address"].as_str(), resource["type"].as_str())
            else {
                continue;
            };
            out.push(Resource {
                address: address.to_owned(),
                kind: kind.to_owned(),
                values: hidden(&resource["values"], &resource["sensitive_values"]),
            });
        }
        for child in module["child_modules"].as_array().into_iter().flatten() {
            add(child, out);
        }
    }
    let mut out = Vec::new();
    add(&values["root_module"], &mut out);
    out
}

/// The arguments set in the configuration, by address without instance keys.
fn arguments(configuration: &Value) -> BTreeMap<String, BTreeSet<String>> {
    fn add(module: &Value, prefix: &str, out: &mut BTreeMap<String, BTreeSet<String>>) {
        for resource in module["resources"].as_array().into_iter().flatten() {
            if let (Some(address), Some(set)) = (
                resource["address"].as_str(),
                resource["expressions"].as_object(),
            ) {
                out.insert(format!("{prefix}{address}"), set.keys().cloned().collect());
            }
        }
        for (name, call) in module["module_calls"].as_object().into_iter().flatten() {
            add(&call["module"], &format!("{prefix}module.{name}."), out);
        }
    }
    let mut out = BTreeMap::new();
    add(&configuration["root_module"], "", &mut out);
    out
}

/// `module.a["x.y"].google_b.c[0]` as `module.a.google_b.c`.
fn without_keys(address: &str) -> String {
    let (mut out, mut inside, mut quoted) = (String::new(), false, false);
    for c in address.chars() {
        match c {
            '"' if inside => quoted = !quoted,
            '[' if !quoted => inside = true,
            ']' if !quoted => inside = false,
            _ if inside => {}
            _ => out.push(c),
        }
    }
    out
}

fn changes(list: &Value, arguments: &BTreeMap<String, BTreeSet<String>>) -> Result<Vec<Change>> {
    let mut out = Vec::new();
    for resource in list.as_array().into_iter().flatten() {
        if resource["mode"] == "data" {
            continue;
        }
        let address = resource["address"]
            .as_str()
            .context("plan に address のない変更があります")?;
        let change = &resource["change"];
        let actions: Vec<&str> = change["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let action = match actions.as_slice() {
            ["no-op"]
                if change
                    .get("importing")
                    .is_some_and(|import| !import.is_null()) =>
            {
                PlannedAction::Import
            }
            ["no-op" | "read"] => continue,
            ["create"] => PlannedAction::Create,
            ["update"] => PlannedAction::Update,
            ["delete"] => PlannedAction::Delete,
            ["delete", "create"] => PlannedAction::DeleteThenCreate,
            ["create", "delete"] => PlannedAction::CreateThenDelete,
            ["forget"] => PlannedAction::Forget,
            // Guessing here would show a change as something it is not.
            other => {
                bail!(
                    "{address} の操作 {other:?} を Bicuspid は知りません。新しい Bicuspid が必要です"
                )
            }
        };
        out.push(Change {
            address: address.to_owned(),
            kind: resource["type"].as_str().unwrap_or_default().to_owned(),
            action,
            before: hidden(&change["before"], &change["before_sensitive"]),
            after: hidden(&change["after"], &change["after_sensitive"]),
            unknown: change["after_unknown"].clone(),
            replace_paths: change["replace_paths"]
                .as_array()
                .into_iter()
                .flatten()
                .map(path_of)
                .collect(),
            configured: arguments.get(&without_keys(address)).cloned(),
        });
    }
    Ok(out)
}

/// Terraform's own marks first, then what looks like a secret without one.
fn hidden(value: &Value, sensitive: &Value) -> Value {
    fn mask(value: &mut Value, sensitive: &Value) {
        match (value, sensitive) {
            (Value::Null, _) => {}
            (value, Value::Bool(true)) => hide_value(value),
            (Value::Object(map), Value::Object(marks)) => {
                for (key, mark) in marks {
                    if let Some(entry) = map.get_mut(key) {
                        mask(entry, mark);
                    }
                }
            }
            (Value::Array(items), Value::Array(marks)) => {
                items
                    .iter_mut()
                    .zip(marks)
                    .for_each(|(item, mark)| mask(item, mark));
            }
            _ => {}
        }
    }
    let mut value = value.clone();
    mask(&mut value, sensitive);
    hide_in(&mut value);
    value
}

fn path_of(path: &Value) -> String {
    let mut out = String::new();
    for part in path.as_array().into_iter().flatten() {
        match part {
            Value::String(name) if out.is_empty() => out.push_str(name),
            Value::String(name) => out.extend([".", name]),
            // Provider blocks are lists, mostly of one.
            _ => {}
        }
    }
    out
}

/// `node_config[0].spot` as `node_config.spot`: provider blocks are lists.
fn without_indexes(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('[') {
        let end = rest[start..]
            .find(']')
            .map_or(rest.len(), |end| start + end);
        let inside = &rest[start + 1..end];
        if inside.bytes().all(|byte| byte.is_ascii_digit()) {
            out.push_str(&rest[..start]);
        } else {
            out.push_str(&rest[..(end + 1).min(rest.len())]);
        }
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    out + rest
}

pub const AFTER_APPLY: &str = "（適用後に決まる）";

impl Change {
    /// What differs, field by field.
    pub fn fields(&self) -> Vec<FieldChange> {
        if self.action != PlannedAction::Update && !self.action.replaces() {
            return Vec::new();
        }
        let mut after = self.after.clone();
        fill_unknown(&mut after, &self.unknown);
        let mut fields = Vec::new();
        compare("", &self.before, &after, &mut fields);
        let empty = |value: &Option<String>| {
            value.as_deref().is_none_or(|value| {
                matches!(
                    value,
                    "null" | "[]" | "{}" | "" | "0" | "false" | AFTER_APPLY
                )
            })
        };
        let computed = |field: &FieldChange| {
            let name = field.path.split(['.', '[']).next().unwrap_or_default();
            field.after.as_deref() == Some(AFTER_APPLY)
                && self
                    .configured
                    .as_ref()
                    .is_some_and(|set| !set.contains(name))
        };
        // From unset to a zero value is no change, which Terraform hides too.
        // What the provider only reports back, such as an etag, is no news either.
        fields.retain(|field| !(empty(&field.before) && empty(&field.after)) && !computed(field));
        for field in &mut fields {
            field.path = without_indexes(&field.path);
            for value in [&mut field.before, &mut field.after] {
                if value.as_deref() == Some("null") {
                    *value = None;
                }
            }
        }
        fields
    }

    /// The name people know it by in Google Cloud.
    pub fn name(&self) -> &str {
        let values = if self.before.is_object() {
            &self.before
        } else {
            &self.after
        };
        display_name(&self.kind, values).unwrap_or(&self.address)
    }
}

impl Resource {
    pub fn name(&self) -> &str {
        display_name(&self.kind, &self.values).unwrap_or(&self.address)
    }

    /// The few values an operator looks for first.
    pub fn facts(&self) -> Vec<String> {
        let fields: &[(&str, &str)] = match self.kind.as_str() {
            "google_container_cluster" => &[
                ("", "/location"),
                ("", "/master_version"),
                ("", "/release_channel/0/channel"),
            ],
            "google_container_node_pool" => &[
                ("", "/node_config/0/machine_type"),
                ("ノード ", "/node_count"),
                ("", "/version"),
            ],
            "google_sql_database_instance" => &[
                ("", "/database_version"),
                ("", "/settings/0/tier"),
                ("", "/settings/0/availability_type"),
            ],
            "google_compute_instance" => &[
                ("", "/machine_type"),
                ("", "/zone"),
                ("", "/current_status"),
            ],
            "google_cloud_run_v2_service" => &[
                ("", "/template/0/containers/0/image"),
                ("", "/ingress"),
                ("", "/uri"),
            ],
            "google_bigquery_dataset" | "google_storage_bucket" => &[("", "/location")],
            "google_bigquery_table" => &[("行 ", "/num_rows")],
            "google_compute_subnetwork" => &[("", "/ip_cidr_range"), ("", "/region")],
            "google_compute_address" | "google_compute_global_address" => &[("", "/address")],
            "google_dns_record_set" => &[("", "/type"), ("", "/rrdatas/0")],
            "helm_release" => &[
                ("", "/namespace"),
                ("revision ", "/metadata/0/revision"),
                ("", "/status"),
            ],
            _ => &[],
        };
        fields
            .iter()
            .filter_map(|(label, pointer)| {
                let value = match self.values.pointer(pointer)? {
                    Value::String(text) if !text.is_empty() => text.clone(),
                    Value::Number(number) => number.to_string(),
                    _ => return None,
                };
                Some(format!("{label}{value}"))
            })
            .collect()
    }
}

fn display_name<'a>(kind: &str, values: &'a Value) -> Option<&'a str> {
    let field = match kind {
        "google_bigquery_table" => "table_id",
        "google_bigquery_dataset" => "dataset_id",
        "google_secret_manager_secret" => "secret_id",
        "google_service_account" => "account_id",
        "google_project_service" => "service",
        _ => "name",
    };
    values[field].as_str().filter(|name| !name.is_empty())
}

fn fill_unknown(after: &mut Value, unknown: &Value) {
    match (after, unknown) {
        (after, Value::Bool(true)) => *after = Value::String(AFTER_APPLY.to_owned()),
        (Value::Object(after), Value::Object(unknown)) => {
            for (key, mark) in unknown {
                if !matches!(mark, Value::Bool(false)) {
                    fill_unknown(after.entry(key.clone()).or_insert(Value::Null), mark);
                }
            }
        }
        (Value::Array(after), Value::Array(unknown)) => {
            after
                .iter_mut()
                .zip(unknown)
                .for_each(|(after, mark)| fill_unknown(after, mark));
        }
        _ => {}
    }
}

/// The part of Google Cloud a resource belongs to, in the order of the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Gke,
    Network,
    CloudRun,
    ComputeEngine,
    CloudSql,
    BigQuery,
    Storage,
    Access,
    Other,
}

impl Area {
    pub const ALL: [Self; 9] = [
        Self::Gke,
        Self::Network,
        Self::CloudRun,
        Self::ComputeEngine,
        Self::CloudSql,
        Self::BigQuery,
        Self::Storage,
        Self::Access,
        Self::Other,
    ];

    pub fn of(kind: &str) -> Self {
        let Some(kind) = kind.strip_prefix("google_") else {
            return if kind == "helm_release" || kind.starts_with("kubernetes_") {
                Self::Gke
            } else {
                Self::Other
            };
        };
        let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| kind.starts_with(prefix));
        if kind.contains("_iam_") || starts(&["service_account", "project_iam", "secret_manager"]) {
            Self::Access
        } else if starts(&["container_", "gke_"]) {
            Self::Gke
        } else if starts(&["cloud_run"]) {
            Self::CloudRun
        } else if starts(&["sql_"]) {
            Self::CloudSql
        } else if starts(&["bigquery_"]) {
            Self::BigQuery
        } else if starts(&["storage_"]) {
            Self::Storage
        } else if starts(&[
            "compute_instance",
            "compute_disk",
            "compute_image",
            "compute_snapshot",
            "compute_autoscaler",
            "compute_region_instance",
            "compute_region_autoscaler",
            "compute_region_disk",
        ]) {
            Self::ComputeEngine
        } else if starts(&[
            "compute_",
            "dns_",
            "network_",
            "vpc_access",
            "service_networking",
            "certificate_manager",
        ]) {
            Self::Network
        } else {
            Self::Other
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gke => "GKE",
            Self::Network => "ネットワーク",
            Self::CloudRun => "Cloud Run",
            Self::ComputeEngine => "Compute Engine",
            Self::CloudSql => "Cloud SQL",
            Self::BigQuery => "BigQuery",
            Self::Storage => "Cloud Storage",
            Self::Access => "権限・シークレット",
            Self::Other => "その他",
        }
    }
}

/// The address of the resource this one sits in: a node pool in its cluster, a
/// table in its dataset.
pub fn parent<'a>(resource: &Resource, all: &'a [Resource]) -> Option<&'a Resource> {
    let (field, kind) = match resource.kind.as_str() {
        "google_container_node_pool" => ("/cluster", "google_container_cluster"),
        "google_container_cluster" if resource.values["subnetwork"].is_string() => {
            ("/subnetwork", "google_compute_subnetwork")
        }
        // Terraform installs it into the cluster its provider is set to, which
        // no resource says. With one cluster there is no doubt.
        "helm_release" => {
            let mut clusters = all
                .iter()
                .filter(|candidate| candidate.kind == "google_container_cluster");
            return clusters.next().filter(|_| clusters.next().is_none());
        }
        "google_container_cluster"
        | "google_compute_firewall"
        | "google_compute_router"
        | "google_compute_subnetwork" => ("/network", "google_compute_network"),
        "google_compute_instance" => (
            "/network_interface/0/subnetwork",
            "google_compute_subnetwork",
        ),
        "google_sql_database" | "google_sql_user" => ("/instance", "google_sql_database_instance"),
        "google_bigquery_table" => ("/dataset_id", "google_bigquery_dataset"),
        "google_cloud_run_v2_service_iam_member" | "google_cloud_run_v2_service_iam_binding" => {
            ("/name", "google_cloud_run_v2_service")
        }
        "google_compute_router_nat" => ("/router", "google_compute_router"),
        "google_dns_record_set" => ("/managed_zone", "google_dns_managed_zone"),
        _ => return None,
    };
    let last = |text: &str| text.rsplit('/').next().unwrap_or_default().to_owned();
    let wanted = last(resource.values.pointer(field)?.as_str()?);
    all.iter()
        .find(|candidate| candidate.kind == kind && candidate.name() == wanted)
}

/// Everything a review of a plan rests on. Like `collect::Snapshot`, it holds no
/// secret and gives the same verdict anywhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub taken_at: Timestamp,
    pub environment: String,
    pub title: String,
    pub production: bool,
    pub settings: Terraform,
    pub digest: InputDigest,
    pub plan: Plan,
    /// The cluster the node pools and addresses of the plan are used by.
    pub live: Fetched<LiveState>,
    /// Whether the plan was made on the state as it is now.
    #[serde(default = "not_compared")]
    pub is_latest: Fetched<bool>,
    /// Read just now, not opened from a file that anyone may have edited.
    #[serde(skip)]
    pub is_fresh: bool,
}

/// For reviews saved before this was compared.
pub(crate) static NOT_COMPARED: LazyLock<Fetched<bool>> = LazyLock::new(|| {
    Fetched::Unavailable("この確認では Terraform の状態と比べていません".to_owned())
});

fn not_compared() -> Fetched<bool> {
    NOT_COMPARED.clone()
}

/// Which version of the state this is. Nothing else of it is kept, because a
/// state has secrets in the clear.
#[derive(Debug, Default, PartialEq, Deserialize)]
struct StateVersion {
    serial: u64,
    lineage: String,
}

impl StateVersion {
    /// Before the first apply there is no state, which is the empty text.
    fn parse(text: &str) -> Result<Self> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(text).context("Terraform の状態の版を読めません")
    }

    /// The version a plan file was made on: what `terraform apply` compares.
    fn of_plan(plan: &Path) -> Result<Self> {
        let mut plan = zip::ZipArchive::new(std::fs::File::open(plan)?)
            .context("plan のファイルを開けません")?;
        let state = plan
            .by_name("tfstate")
            .context("plan のファイルに状態の版が入っていません")?;
        Self::parse(&std::io::read_to_string(state)?)
    }
}

const SNAPSHOT_SCHEMA: u32 = 2;

impl Snapshot {
    pub fn parse(text: &str) -> Result<Self> {
        let snapshot: Self =
            serde_json::from_str(text).context("Terraform の確認として読めません")?;
        ensure!(
            snapshot.schema == SNAPSHOT_SCHEMA,
            "この確認は別のバージョンの Bicuspid で作られています"
        );
        Ok(snapshot)
    }

    pub fn review(&self) -> Review {
        let judged = judge::judge(
            &self.plan,
            &self.is_latest,
            self.live.known(),
            self.taken_at,
        );
        let mut findings: Vec<Finding> = judged.report.findings;
        findings.sort_by_key(|finding| finding.level);
        let count = |wanted: &dyn Fn(PlannedAction) -> bool| {
            self.plan
                .changes
                .iter()
                .filter(|change| wanted(change.action))
                .count()
        };
        let mut changes: Vec<Row> = self
            .plan
            .changes
            .iter()
            .zip(judged.effects)
            .map(|(change, effect)| Row {
                action: change.action.shown(),
                target: change.address.clone(),
                effect,
                fields: change.fields(),
            })
            .collect();
        changes.sort_by(|a, b| {
            a.effect
                .cmp(&b.effect)
                .then_with(|| a.target.cmp(&b.target))
        });
        let verdict = review::verdict(&findings, !changes.is_empty());
        Review {
            tool: Tool::Terraform,
            title: format!("{} の Terraform の確認", self.title),
            environment: self.environment.clone(),
            production: self.production,
            taken_at: self.taken_at,
            verdict,
            facts: vec![
                ("環境", format!("{}{}", self.title, if self.production { "（本番）" } else { "" })),
                ("フォルダ", self.settings.dir.display().to_string()),
                ("plan", self.digest.path.display().to_string()),
                (
                    "plan を作った時刻",
                    self.plan
                        .planned_at
                        .map_or_else(|| "不明".to_owned(), review::time),
                ),
                ("Terraform", self.plan.terraform_version.clone()),
            ],
            headline: if changes.is_empty() {
                "インフラは変わりません".to_owned()
            } else {
                format!(
                    "作成 {}・変更 {}・作り直し {}・削除 {}",
                    count(&|action| action == PlannedAction::Create),
                    count(&|action| matches!(action, PlannedAction::Update | PlannedAction::Import)),
                    count(&PlannedAction::replaces),
                    count(&|action| matches!(action, PlannedAction::Delete | PlannedAction::Forget)),
                )
            },
            summary: "Terraform は、この plan の変更だけを依存の順に実行します。途中で失敗すると、そこまでの変更は残ります。".to_owned(),
            next: review::next_step(
                verdict,
                "確認した plan のファイルをそのまま適用し、ライブで 1 つずつ終わるのを見ます。",
            ),
            way_back: (!changes.is_empty()).then_some(
                "Terraform に巻き戻しはありません。前のコードで plan を作り直し、同じように確認します。消えたデータは戻りません。",
            ),
            findings,
            passed: judged.report.passed,
            pods: Vec::new(),
            changes,
            inputs: vec![self.digest.clone()],
            command: if self.is_fresh {
                self.settings.apply_command(&self.digest.path)
            } else {
                Err(SAVED)
            },
        }
    }
}

fn is_json(plan: &Path) -> bool {
    plan.extension()
        .is_some_and(|extension| extension == "json")
}

impl Terraform {
    /// Applies the reviewed plan file, never a new plan.
    pub(crate) fn apply_command(&self, plan: &Path) -> Result<String, &'static str> {
        use crate::collect::quote;
        if is_json(plan) {
            return Err(
                "JSON にした plan は適用できません。terraform plan -out のファイルを選んで確認し直してください",
            );
        }
        let mut command = format!(
            "terraform {} apply",
            quote(&format!("-chdir={}", self.dir.display()))
        );
        if self.log.is_some() {
            command += " -json";
        }
        command = format!("{command} {}", quote(&plan.to_string_lossy()));
        if let Some(log) = &self.log {
            // `tee` without its folder writes nothing while the apply runs, and
            // hides whether the apply failed. In parentheses, so that the
            // operator's shell keeps its own settings.
            let folder = log.parent().unwrap_or(Path::new("/"));
            command = format!(
                "(set -o pipefail; mkdir -p {} && {command} | tee {})",
                quote(&folder.to_string_lossy()),
                quote(&log.to_string_lossy())
            );
        }
        Ok(command)
    }

    pub fn state(&self, tools: &Tools) -> Result<Vec<Resource>> {
        parse_state(&tools.terraform(&Query::TerraformShow {
            dir: &self.dir,
            plan: None,
        })?)
    }

    pub(crate) fn is_latest(&self, tools: &Tools, plan: &Path) -> Fetched<bool> {
        if is_json(plan) {
            return Fetched::Unavailable(
                "JSON にした plan には、状態の版が入っていません".to_owned(),
            );
        }
        let now =
            || StateVersion::parse(&tools.terraform(&Query::TerraformState { dir: &self.dir })?);
        Fetched::from_result(StateVersion::of_plan(plan).and_then(|planned| Ok(planned == now()?)))
    }

    /// A plan file as JSON, or the JSON `terraform show -json` made of one.
    pub(crate) fn read_plan(&self, tools: &Tools, path: &Path) -> Result<String> {
        ensure!(
            path.is_file(),
            "plan のファイル {} がありません",
            path.display()
        );
        if is_json(path) {
            return Ok(std::fs::read_to_string(path)?);
        }
        tools.terraform(&Query::TerraformShow {
            dir: &self.dir,
            plan: Some(path),
        })
    }

    /// `given`, or the plan of the configuration.
    pub(crate) fn plan_file(&self, given: Option<&Path>) -> Result<PathBuf> {
        given
            .or(self.plan.as_deref())
            .map(Path::to_owned)
            .context("plan がありません。設定の terraform.plan に書くか、--plan で指定してください")
    }
}

impl Environment {
    pub fn terraform(&self) -> Result<&Terraform> {
        self.terraform.as_ref().with_context(|| {
            format!(
                "環境 {} の設定に [environment.terraform] がありません",
                self.name
            )
        })
    }
}

impl Reader<'_> {
    /// Reviews `plan`, or the plan of the configuration.
    pub fn review_plan(&self, plan: Option<&Path>) -> Result<Snapshot> {
        let settings = self.environment.terraform()?.clone();
        let path = settings.plan_file(plan)?;
        let digest = InputDigest::of(&path)?;
        let (plan, live, is_latest) = std::thread::scope(|scope| {
            let live = scope.spawn(|| Fetched::from_result(self.live()));
            let is_latest = scope.spawn(|| settings.is_latest(self.tools, &path));
            let plan = settings
                .read_plan(self.tools, &path)
                .and_then(|text| Plan::parse(&text));
            let ended = || "読み取り中に異常終了しました".to_owned();
            (
                plan,
                live.join()
                    .unwrap_or_else(|_| Fetched::Unavailable(ended())),
                is_latest
                    .join()
                    .unwrap_or_else(|_| Fetched::Unavailable(ended())),
            )
        });
        Ok(Snapshot {
            schema: SNAPSHOT_SCHEMA,
            taken_at: Timestamp::now(),
            environment: self.environment.name.clone(),
            title: self.environment.title().to_owned(),
            production: self.environment.production,
            settings,
            digest,
            plan: plan?,
            live,
            is_latest,
            is_fresh: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_of_blocks_go_and_names_stay() {
        assert_eq!(without_indexes("node_config[0].spot"), "node_config.spot");
        assert_eq!(
            without_indexes("template[0].containers[0].env[TOKEN]"),
            "template.containers.env[TOKEN]"
        );
        assert_eq!(without_indexes("name"), "name");
    }

    #[test]
    fn instance_keys_go_from_an_address() {
        assert_eq!(
            without_keys(r#"module.a["x].y"].google_b.c[0]"#),
            "module.a.google_b.c"
        );
    }

    #[test]
    fn something_that_is_not_a_plan_is_refused() {
        assert!(Plan::parse("{}").is_err());
        assert!(
            Plan::parse(r#"{"format_version":"1.0","values":{}}"#)
                .unwrap_err()
                .to_string()
                .contains("plan ではありません")
        );
        assert!(Plan::parse(r#"{"format_version":"2.0","resource_changes":[]}"#).is_err());
        let unheard_of = r#"{"format_version":"1.2","resource_changes":[{"address":"a.b","mode":"managed","change":{"actions":["melt"]}}]}"#;
        assert!(
            Plan::parse(unheard_of)
                .unwrap_err()
                .to_string()
                .contains("melt")
        );
    }

    /// A real plan, with a `terraform` that pulls `state`.
    fn is_latest(state: &str) -> Fetched<bool> {
        let desk = tempfile::tempdir().unwrap();
        let program = desk.path().join("terraform");
        std::fs::write(desk.path().join("state"), state).unwrap();
        std::fs::write(
            &program,
            "#!/bin/sh\n[ \"$2 $3\" = 'state pull' ] && cat \"$(dirname \"$0\")/state\"\n",
        )
        .unwrap();
        let mut mode = program.metadata().unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o700);
        std::fs::set_permissions(&program, mode).unwrap();
        let plan = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/terraform/small.tfplan");
        Terraform {
            dir: "/infra".into(),
            plan: None,
            log: None,
        }
        .is_latest(
            &Tools::from_path(format!("{}:/usr/bin:/bin", desk.path().display())),
            &plan,
        )
    }

    #[test]
    fn a_plan_is_compared_with_the_state_it_was_made_on() {
        let state = include_str!("../tests/terraform/small.tfstate");
        assert_eq!(is_latest(state), Fetched::Known(true));
        for moved_on in [
            state.replace("\"serial\": 1", "\"serial\": 2"),
            state.replace("\"lineage\": \"", "\"lineage\": \"0"),
            String::new(),
        ] {
            assert_eq!(is_latest(&moved_on), Fetched::Known(false));
        }
        assert!(is_latest("not a state").reason().is_some());
    }

    #[test]
    fn a_failed_apply_fails_although_it_is_logged() {
        let desk = tempfile::tempdir().unwrap();
        let log = desk.path().join("a folder/apply.jsonl");
        let command = Terraform {
            dir: "/infra".into(),
            plan: None,
            log: Some(log.clone()),
        }
        .apply_command(Path::new("/infra/tfplan"))
        .unwrap();
        let ended = std::process::Command::new("bash")
            .args([
                "-c",
                &format!("terraform() {{ echo \"$*\"; return 3; }}\n{command}"),
            ])
            .status()
            .unwrap();
        assert_eq!(ended.code(), Some(3));
        assert_eq!(
            std::fs::read_to_string(log).unwrap(),
            "-chdir=/infra apply -json /infra/tfplan\n"
        );
    }

    #[test]
    fn only_a_plan_file_can_be_applied() {
        let command = |plan: &str, log: Option<PathBuf>| {
            let dir = "/infra".into();
            Terraform {
                dir,
                plan: None,
                log,
            }
            .apply_command(Path::new(plan))
        };
        assert_eq!(
            command("/infra/tfplan", Some("/infra/apply.jsonl".into())).unwrap(),
            "(set -o pipefail; mkdir -p /infra && terraform -chdir=/infra apply -json /infra/tfplan | tee /infra/apply.jsonl)"
        );
        assert_eq!(
            command("/infra/tfplan", None).unwrap(),
            "terraform -chdir=/infra apply /infra/tfplan"
        );
        assert!(command("/infra/tfplan.json", None).is_err());
    }
}
