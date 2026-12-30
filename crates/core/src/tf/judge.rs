//! What a plan does to what runs. Every rule claims the changes, or the single
//! fields, it can explain. Whatever nobody claims ends up as "未確認".

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde_json::Value;

use super::{Change, Plan, PlannedAction};
use crate::{
    assess::{Level, Report},
    diff::{Effect, FieldChange},
    live::{Fetched, LiveState, Pod},
    topology::Topology,
};

const NODE_POOLS: &str = "GKE ドキュメント「Add and manage node pools」";
const CLUSTER_UPGRADES: &str = "GKE ドキュメント「Standard cluster upgrades」";
const SQL_SETTINGS: &str = "Cloud SQL ドキュメント「About instance settings」";
const RUN_ROLLOUTS: &str =
    "Cloud Run ドキュメント「Rollbacks, gradual rollouts, and traffic migration」";
const SUBNETS: &str = "VPC ドキュメント「Create and manage VPC networks」";
const PROVIDER: &str = "Google provider の各リソースの説明";

pub(super) struct Judged {
    pub report: Report,
    /// One for each change of the plan, in its order.
    pub effects: Vec<Effect>,
}

struct Item<'a> {
    change: &'a Change,
    fields: Vec<FieldChange>,
    /// The fields nobody has explained yet.
    open: BTreeSet<usize>,
    /// Whether the change as a whole still needs an explanation.
    whole: bool,
    effect: Effect,
}

struct Case<'a> {
    plan: &'a Plan,
    /// Whether the plan was made on the state as it is now.
    latest: &'a Fetched<bool>,
    live: Option<&'a LiveState>,
    now: Timestamp,
    items: Vec<Item<'a>>,
}

type Rule = fn(&mut Case, &mut Report);

const RULES: &[(&str, Rule)] = &[
    ("plan-complete", plan_complete),
    ("plan-age", plan_age),
    ("stale-plan", stale_plan),
    ("outside-changes", outside_changes),
    ("refused", refused),
    ("data", data),
    ("cluster", cluster),
    ("node-pool", node_pool),
    ("cloud-sql", cloud_sql),
    ("instance", instance),
    ("cloud-run", cloud_run),
    ("bigquery", bigquery),
    ("exposure", exposure),
    ("access", access),
    ("network", network),
    ("address", address),
    ("helm-release", helm_release),
    ("harmless", harmless),
    ("unexplained", unexplained),
];

pub(super) fn judge(
    plan: &Plan,
    latest: &Fetched<bool>,
    live: Option<&LiveState>,
    now: Timestamp,
) -> Judged {
    let items = plan
        .changes
        .iter()
        .map(|change| {
            let fields = change.fields();
            let update = change.action == PlannedAction::Update;
            Item {
                change,
                open: if update {
                    (0..fields.len()).collect()
                } else {
                    BTreeSet::new()
                },
                // An update without a visible field is still an update.
                whole: !update || fields.is_empty(),
                fields,
                effect: Effect::Settings,
            }
        })
        .collect();
    let mut case = Case {
        plan,
        latest,
        live,
        now,
        items,
    };
    let mut report = Report::default();
    for (name, rule) in RULES {
        report.run(name, |report| rule(&mut case, report));
    }
    // "Nothing is deleted" may not stand next to a change nobody understands.
    if case
        .items
        .iter()
        .any(|item| item.effect == Effect::Unexplained)
    {
        report
            .passed
            .retain(|check| !matches!(check.rule, "data" | "exposure"));
    }
    Judged {
        report,
        effects: case.items.iter().map(|item| item.effect).collect(),
    }
}

fn under(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

impl Item<'_> {
    fn label(&self) -> String {
        let name = self.change.name();
        if self.change.address.contains(name) {
            self.change.address.clone()
        } else {
            format!("{}（{name}）", self.change.address)
        }
    }

    fn explain(&mut self, effect: Effect) {
        self.effect = self.effect.min(effect);
    }

    /// Claims a change that is not an update, and says what it is about.
    fn claim(&mut self, effect: Effect) -> String {
        self.whole = false;
        self.explain(effect);
        let replaced_by = match self.change.replace_paths.as_slice() {
            [] => String::new(),
            paths => format!(" … {} が変わるため作り直し", paths.join(", ")),
        };
        match self.change.action {
            PlannedAction::Delete => format!("{} を削除", self.label()),
            PlannedAction::Create => format!("{} を作成", self.label()),
            PlannedAction::DeleteThenCreate => {
                format!("{} を消してから作る{replaced_by}", self.label())
            }
            PlannedAction::CreateThenDelete => {
                format!("{} を作ってから消す{replaced_by}", self.label())
            }
            _ => self.label(),
        }
    }

    /// Claims the fields under `prefixes`, and shows how they change.
    fn claim_fields(&mut self, prefixes: &[&str], effect: Effect) -> Vec<String> {
        if self.change.action != PlannedAction::Update {
            return Vec::new();
        }
        let taken: Vec<usize> = self
            .open
            .iter()
            .copied()
            .filter(|index| {
                prefixes
                    .iter()
                    .any(|prefix| under(&self.fields[*index].path, prefix))
            })
            .collect();
        if !taken.is_empty() {
            self.explain(effect);
        }
        taken
            .into_iter()
            .map(|index| {
                self.open.remove(&index);
                self.show(index)
            })
            .collect()
    }

    fn show(&self, index: usize) -> String {
        let field = &self.fields[index];
        let value = |value: &Option<String>| -> String {
            let text = value.as_deref().unwrap_or("なし");
            if text.chars().count() > 80 {
                text.chars().take(80).chain(['…']).collect()
            } else {
                text.to_owned()
            }
        };
        format!(
            "{}: {} {} → {}",
            self.label(),
            field.path,
            value(&field.before),
            value(&field.after)
        )
    }

    fn was(&self, pointer: &str) -> &Value {
        self.change.before.pointer(pointer).unwrap_or(&Value::Null)
    }

    fn becomes(&self, pointer: &str) -> &Value {
        self.change.after.pointer(pointer).unwrap_or(&Value::Null)
    }
}

impl<'a> Case<'a> {
    fn of<'b>(&'b mut self, kinds: &'b [&'b str]) -> impl Iterator<Item = &'b mut Item<'a>> {
        self.items
            .iter_mut()
            .filter(|item| kinds.contains(&item.change.kind.as_str()))
    }

    /// Claims fields of all resources of these kinds.
    fn fields(&mut self, kinds: &[&str], prefixes: &[&str], effect: Effect) -> Vec<String> {
        self.of(kinds)
            .flat_map(|item| item.claim_fields(prefixes, effect))
            .collect()
    }

    /// Claims whole changes of these kinds.
    fn whole(
        &mut self,
        kinds: &[&str],
        wanted: impl Fn(&Item) -> bool,
        effect: Effect,
    ) -> Vec<String> {
        self.of(kinds)
            .filter(|item| item.whole && wanted(item))
            .map(|item| item.claim(effect))
            .collect()
    }
}

/// Adds a finding when there is something to say.
fn say(
    report: &mut Report,
    evidence: Vec<String>,
    level: Level,
    title: &str,
    impact: &str,
    action: &str,
    source: &'static str,
) {
    if !evidence.is_empty() {
        report
            .add(level, title, impact, action)
            .because(evidence)
            .documented_in(source);
    }
}

fn deletes(item: &Item) -> bool {
    item.change.action.deletes()
}

fn plan_complete(case: &mut Case, report: &mut Report) {
    if case.plan.errored {
        report.add(
            Level::Stop,
            "この plan は途中でエラーになっています",
            "変更の全体が入っていません。",
            "terraform plan のエラーを直して、plan を作り直します。",
        );
    } else if case.plan.complete {
        report.pass("plan には必要な変更がすべて入っている");
    } else {
        report.add(
            Level::Unknown,
            "この plan は変更の一部だけです",
            "-target や延期のために外れた変更があります。適用しても、設定ファイルのとおりにはなりません。",
            "外れたものが何かを確かめます。わざと絞ったのでなければ、-target なしで plan を作り直します。",
        );
    }
}

fn plan_age(case: &mut Case, report: &mut Report) {
    const OLD_HOURS: i64 = 24;
    let Some(planned_at) = case.plan.planned_at else {
        report.add(
            Level::Unknown,
            "plan をいつ作ったか分かりません",
            "その後にインフラが変わっていても気づけません。",
            "適用の直前に plan を作り直します。",
        );
        return;
    };
    let hours = case.now.duration_since(planned_at).as_hours();
    if hours >= OLD_HOURS {
        report.add(
            Level::Caution,
            format!("plan が {hours} 時間前のものです"),
            "plan の後に Google Cloud 側で変わったことは、この確認に入っていません。",
            "terraform plan をやり直して、確認し直します。",
        );
    }
}

fn stale_plan(case: &mut Case, report: &mut Report) {
    crate::assess::plan_state(case.latest, report);
}

fn outside_changes(case: &mut Case, report: &mut Report) {
    let evidence: Vec<String> = case
        .plan
        .drift
        .iter()
        .flat_map(|change| {
            if change.action.deletes() {
                return vec![format!("{} が Terraform の外で削除された", change.address)];
            }
            change
                .fields()
                .into_iter()
                .map(|field| {
                    let value = |value: Option<String>| value.unwrap_or_else(|| "なし".to_owned());
                    format!(
                        "{}: {} {} → {}",
                        change.address,
                        field.path,
                        value(field.before),
                        value(field.after)
                    )
                })
                .collect()
        })
        .collect();
    if evidence.is_empty() {
        report.pass(
            "Terraform の外で変えられたものは、plan に出ていない（-refresh=false の plan には出ません）",
        );
        return;
    }
    report
        .add(
            Level::Caution,
            "Terraform の外で変更されたものがあります",
            "設定ファイルに書いてある項目は、適用すると設定ファイルの値に戻ります。",
            "誰が何のために変えたかを確かめ、残すなら設定ファイルにも書きます。",
        )
        .because(evidence);
}

fn refused(case: &mut Case, report: &mut Report) {
    let mut evidence = Vec::new();
    for item in case.items.iter_mut().filter(|item| deletes(item)) {
        let protection = &item.change.before["deletion_protection"];
        // Unset means protected everywhere except on a VM.
        let unset = protection.is_null()
            && item.change.before.get("deletion_protection").is_some()
            && item.change.kind != "google_compute_instance";
        let why = if protection == true || unset {
            "deletion_protection"
        } else if item.was("/settings/0/deletion_protection_enabled") == true {
            "settings.deletion_protection_enabled"
        } else if item.was("/deletion_policy") == "PREVENT" {
            "deletion_policy = PREVENT"
        } else {
            continue;
        };
        evidence.push(format!(
            "{}（今の {why} が削除を拒否）",
            item.claim(Effect::Rejected)
        ));
    }
    if evidence.is_empty() {
        report.pass("削除保護で途中失敗するものはない");
    }
    say(
        report,
        evidence,
        Level::Stop,
        "削除保護のため、適用の途中で失敗します",
        "plan は通りますが、適用中にここで止まり、先に終わった変更だけが残ります。",
        "本当に消してよいかを確かめます。消すなら、保護を外す変更だけを先に適用してから、plan を作り直します。",
        PROVIDER,
    );
    // The provider only learns whether the VM runs when it applies.
    let evidence: Vec<String> = case
        .of(&["google_compute_instance"])
        .filter(|item| {
            item.becomes("/allow_stopping_for_update") != true
                && item.was("/desired_status") != "TERMINATED"
        })
        .flat_map(|item| item.claim_fields(NEEDS_STOP, Effect::Rejected))
        .collect();
    say(
        report,
        evidence,
        Level::Stop,
        "VM を止めないと変えられない項目があり、適用の途中で失敗します",
        "allow_stopping_for_update が true でないと、動いている VM のこの変更は拒否されます。",
        "VM が止まってよい時間に、allow_stopping_for_update = true を付けて適用します。",
        PROVIDER,
    );
}

/// The fields of a VM that only change while it is stopped.
const NEEDS_STOP: &[&str] = &[
    "machine_type",
    "min_cpu_platform",
    "service_account",
    "enable_display",
    "shielded_instance_config",
    "advanced_machine_features",
    "network_interface.network",
    "network_interface.subnetwork",
    "scheduling.node_affinities",
];

/// Resources that hold data which is gone with them.
const DATA: &[&str] = &[
    "google_alloydb_cluster",
    "google_artifact_registry_repository",
    "google_bigquery_dataset",
    "google_bigquery_table",
    "google_bigtable_instance",
    "google_bigtable_table",
    "google_compute_disk",
    "google_compute_instance",
    "google_compute_region_disk",
    "google_filestore_instance",
    "google_firestore_database",
    "google_pubsub_subscription",
    "google_pubsub_topic",
    "google_redis_cluster",
    "google_redis_instance",
    "google_secret_manager_secret",
    "google_secret_manager_secret_version",
    "google_spanner_database",
    "google_spanner_instance",
    "google_sql_database",
    "google_sql_database_instance",
    "google_storage_bucket",
    "google_storage_bucket_object",
];

fn data(case: &mut Case, report: &mut Report) {
    let abandoned = case
        .items
        .iter_mut()
        .filter(|item| {
            item.change.action == PlannedAction::Forget
                || deletes(item) && item.was("/deletion_policy") == "ABANDON"
        })
        .map(|item| item.claim(Effect::Settings))
        .collect();
    say(
        report,
        abandoned,
        Level::Note,
        "Terraform の管理から外れるだけで、実物は残ります",
        "以後の変更や削除は、Terraform からはできません。",
        "残った実物を誰が管理するかを決めておきます。",
        PROVIDER,
    );
    let not_a_view =
        |item: &Item| item.was("/view/0").is_null() && item.was("/materialized_view/0").is_null();
    let empty_only = |item: &Item| match item.change.kind.as_str() {
        "google_storage_bucket" => item.was("/force_destroy") != true,
        "google_bigquery_dataset" => item.was("/delete_contents_on_destroy") != true,
        _ => false,
    };
    let replaced = case.whole(
        DATA,
        |item| item.change.action.replaces() && not_a_view(item) && !empty_only(item),
        Effect::DataDeleted,
    );
    let databases = case.whole(
        &["google_sql_database_instance"],
        deletes,
        Effect::DataDeleted,
    );
    let deleted = case.whole(
        DATA,
        |item| deletes(item) && not_a_view(item) && !empty_only(item),
        Effect::DataDeleted,
    );
    let only_when_empty = case.whole(
        DATA,
        |item| deletes(item) && empty_only(item),
        Effect::DataDeleted,
    );
    if [&replaced, &databases, &deleted, &only_when_empty]
        .iter()
        .all(|lines| lines.is_empty())
    {
        report.pass("データを持つリソースは消えない");
    }
    say(
        report,
        replaced,
        Level::Stop,
        "作り直しのために、中のデータが消えます",
        "その場では変えられない項目を変えるため、いったん削除して空のものを作ります。",
        "データを残すなら、別の名前で新しく作って移してから、古いものを消します。",
        PROVIDER,
    );
    say(
        report,
        databases,
        Level::Caution,
        "データベースを、自動バックアップごと削除します",
        "中のデータが消えます。自動バックアップも、残す設定をしていなければインスタンスと一緒に消えるため、後から戻せません。",
        "使っている人がいないことを確かめます。データを残すなら、先に Cloud Storage へ書き出すか、最終バックアップを取ります。",
        SQL_SETTINGS,
    );
    say(
        report,
        deleted,
        Level::Caution,
        "データが入ったリソースを削除します",
        "中のデータも一緒に消えます。",
        "使っている人がいないこと、必要なデータの控えがあることを確かめます。",
        PROVIDER,
    );
    say(
        report,
        only_when_empty,
        Level::Caution,
        "空でなければ削除に失敗します",
        "中身が残っていると適用の途中で止まり、先に終わった変更だけが残ります。空なら消えます。",
        "中身を確かめて、要らなければ先に空にします。",
        PROVIDER,
    );
    // A view holds no data, but whoever reads it notices.
    let views = case.whole(&["google_bigquery_table"], deletes, Effect::Stopped);
    say(
        report,
        views,
        Level::Caution,
        "BigQuery のビューがなくなります",
        "元のテーブルのデータは残りますが、このビューを使うクエリは失敗します。作り直しなら、その間だけです。",
        "ビューを使っているものを確かめます。",
        PROVIDER,
    );
}

fn cluster(case: &mut Case, report: &mut Report) {
    const KIND: &[&str] = &["google_container_cluster"];
    say(
        report,
        case.whole(KIND, deletes, Effect::Stopped),
        Level::Stop,
        "GKE クラスタがなくなります",
        "クラスタの中のものがすべて止まります。作り直しても、中身は戻りません。",
        "別のクラスタを先に作り、接続を移してから消します。",
        PROVIDER,
    );
    let zonal = case
        .of(KIND)
        .filter(|item| {
            item.was("/location")
                .as_str()
                .is_some_and(|location| location.matches('-').count() == 2)
        })
        .count()
        > 0;
    say(
        report,
        case.fields(
            KIND,
            &["min_master_version", "release_channel"],
            Effect::Settings,
        ),
        Level::Caution,
        "クラスタのコントロールプレーンが更新されることがあります",
        if zonal {
            "ゾーンクラスタなので、更新の間は Kubernetes API が止まり、kubectl も helm も使えません。動いている Pod はほぼそのまま動きます。"
        } else {
            "リージョンクラスタなので、Kubernetes API は使えたままです。ノードはこの変更だけでは入れ替わりません。"
        },
        "リリースの適用と同じ時間に重ねません。",
        CLUSTER_UPGRADES,
    );
    say(
        report,
        case.fields(
            KIND,
            &[
                "master_authorized_networks_config",
                "private_cluster_config",
                "control_plane_endpoints_config",
            ],
            Effect::Settings,
        ),
        Level::Caution,
        "クラスタに接続できる場所が変わります",
        "新しい設定に入っていない場所からは、kubectl・helm・Bicuspid がつながらなくなります。動いている Pod はそのままです。",
        "運用で使う接続元と CI が、変更後の許可に入っていることを確かめます。",
        PROVIDER,
    );
    say(
        report,
        case.fields(
            KIND,
            &[
                "node_config",
                "node_pool",
                "node_version",
                "initial_node_count",
            ],
            Effect::Restarted,
        ),
        Level::Caution,
        "クラスタに直接書かれたノードの設定が変わります",
        "ノードが入れ替わり、その上の Pod が移ります。",
        "ノードプールは google_container_node_pool に分けると、影響の範囲を絞れます。",
        NODE_POOLS,
    );
}

struct OnPool {
    nodes: usize,
    /// The Pods that take connections.
    serving: Vec<String>,
    others: usize,
    /// The nodes that Pods of one workload need, because no two share one.
    apart: usize,
}

/// What runs on a pool now. `None` when it cannot be told.
fn on_pool(live: Option<&LiveState>, pool: &str) -> Option<OnPool> {
    let live = live?;
    let nodes: BTreeSet<&str> = live
        .nodes
        .known()?
        .iter()
        .filter(|node| node.pool.as_deref() == Some(pool))
        .map(|node| node.name.as_str())
        .collect();
    if nodes.is_empty() {
        return None;
    }
    let here = || {
        live.pods.iter().filter(|pod| {
            !pod.finished && pod.node.as_deref().is_some_and(|node| nodes.contains(node))
        })
    };
    let topology = Topology::now(live);
    let serves = topology.serving();
    let is_serving = |pod: &&Pod| pod.workload.as_ref().is_some_and(|id| serves.contains(id));
    let serving: Vec<String> = here()
        .filter(is_serving)
        .map(|pod| match (&live.load, live.load_of(pod)) {
            (Some(load), Some(count)) => format!("{}（{count} {}）", pod.name, load.name),
            _ => pod.name.clone(),
        })
        .collect();
    let apart = topology
        .workloads
        .values()
        // A DaemonSet follows the nodes.
        .filter(|one| one.is_one_per_node() && one.id.kind != "DaemonSet")
        .map(|one| {
            here()
                .filter(|pod| pod.workload.as_ref() == Some(&one.id))
                .count()
        });
    Some(OnPool {
        nodes: nodes.len(),
        others: here().count() - serving.len(),
        apart: apart.max().unwrap_or(0),
        serving,
    })
}

impl OnPool {
    fn describe(&self) -> String {
        let nodes = self.nodes;
        match self.serving.as_slice() {
            [] => format!(
                "ノード {nodes} 台で、このリリースの Pod {} 個が動いている（接続を受けるものはない）",
                self.others
            ),
            serving => format!(
                "ノード {nodes} 台で、接続を受ける Pod が動いている: {}",
                serving.join("・")
            ),
        }
    }
}

fn node_pool(case: &mut Case, report: &mut Report) {
    const KIND: &[&str] = &["google_container_node_pool"];
    const RECREATES: &[&str] = &["node_config", "version"];
    let live = case.live;
    let unread = || "このプールで今何が動いているかは読めていない".to_owned();
    let mut lost = (Vec::new(), Vec::new(), Vec::new());
    for item in case.of(KIND).filter(|item| item.whole && deletes(item)) {
        let pool = item.change.name().to_owned();
        let line = item.claim(Effect::Stopped);
        let ahead = item.change.action == PlannedAction::CreateThenDelete;
        match on_pool(live, &pool) {
            None => lost.0.extend([line, unread()]),
            Some(now) if !now.serving.is_empty() && !ahead => lost.1.extend([line, now.describe()]),
            Some(now) => lost.2.extend([line, now.describe()]),
        }
    }
    let gone = "ノードプールがなくなります";
    say(
        report,
        lost.1,
        Level::Stop,
        "接続を受ける Pod が動いているノードプールがなくなります",
        "代わりのノードができる前に、このプールの Pod がすべて止まります。",
        "新しい名前でノードプールを足し、Pod を移してから、古いプールを消します。",
        NODE_POOLS,
    );
    say(
        report,
        lost.0,
        Level::Unknown,
        gone,
        "このプールの Pod はすべて止まります。接続を受けるものがあるかどうかを、Bicuspid は確かめられていません。",
        "このプールで動いている Pod を調べ、ほかのプールに空きがあることを確かめます。",
        NODE_POOLS,
    );
    say(
        report,
        lost.2,
        Level::Caution,
        gone,
        "このプールの Pod は、ほかのノードに移ります。空きがなければ起動できずに待ちます。",
        "移る先のノードに空きがあることを確かめます。",
        NODE_POOLS,
    );
    // GKE changes these on the running nodes.
    say(
        report,
        case.fields(KIND, &["node_config.labels"], Effect::Settings),
        Level::Caution,
        "ノードのラベルが変わります",
        "ノードは入れ替わりません。nodeSelector が合わなくなった Pod は、次に起動するときに置き場所がなくなります。",
        "チャートの nodeSelector と合っていることを確かめます。",
        NODE_POOLS,
    );
    say(
        report,
        case.fields(KIND, &["node_config.tags"], Effect::Settings),
        Level::Caution,
        "ノードのネットワークタグが変わります",
        "タグを宛先にしたファイアウォールの規則は、タグが外れたノードにはすぐに効かなくなります。許可の規則なら、外からの接続が届かなくなります。",
        "ファイアウォールの target_tags と、変更後のタグが合っていることを確かめます。",
        NODE_POOLS,
    );
    taints(case, report);
    let mut recreated = Vec::new();
    let mut serves = false;
    let (mut resized, mut too_few, mut unread_empty) = (Vec::new(), Vec::new(), Vec::new());
    let mut automatic = Vec::new();
    for item in case.of(KIND) {
        let lines = item.claim_fields(RECREATES, Effect::Restarted);
        if !lines.is_empty() {
            recreated.extend(lines);
            let now = on_pool(live, item.change.name());
            serves |= now.as_ref().is_none_or(|now| !now.serving.is_empty());
            recreated.push(now.map_or_else(unread, |now| now.describe()));
        }
        let mut sizes = item.claim_fields(
            &[
                "node_count",
                "initial_node_count",
                "autoscaling",
                // GKE adds and removes the nodes of a zone.
                "node_locations",
            ],
            Effect::Scaled,
        );
        if !sizes.is_empty() {
            let now = on_pool(live, item.change.name());
            let most = most_nodes(item, now.as_ref());
            if let Some(most) = most {
                sizes.push(format!("変更後のノードは最大 {most} 台"));
            }
            sizes.push(now.as_ref().map_or_else(unread, OnPool::describe));
            match (most, &now) {
                (Some(most), Some(now)) if most < now.apart as u64 => {
                    item.explain(Effect::Stopped);
                    &mut too_few
                }
                (Some(0), None) => &mut unread_empty,
                _ => &mut resized,
            }
            .extend(sizes);
        }
        automatic.extend(item.claim_fields(
            &["upgrade_settings", "management", "node_drain_config"],
            Effect::Settings,
        ));
    }
    automatic.extend(case.fields(
        &["google_container_cluster"],
        &["maintenance_policy"],
        Effect::Settings,
    ));
    say(
        report,
        automatic,
        Level::Note,
        "GKE がノードを自動で更新する条件が変わります",
        "適用しただけでは、動いているものは変わりません。自動更新が始まると、ノードが入れ替わり、その上の Pod は別のノードに移ります。",
        "自動更新がリリースの適用や利用の多い時間に重ならないことを、メンテナンスの時間帯で確かめます。",
        CLUSTER_UPGRADES,
    );
    say(
        report,
        recreated,
        Level::Caution,
        "ノードが 1 台ずつ入れ替わります",
        if serves {
            "Terraform には「変更」と出ますが、このプールのノードはすべて作り直しになります。上の Pod はそのたびに止まり、接続が切れて、別のノードで起動します。何度も移る Pod もあります。適用するとすぐ始まり、メンテナンスの時間帯は待ちません。"
        } else {
            "Terraform には「変更」と出ますが、このプールのノードはすべて作り直しになり、上の Pod は別のノードに移ります。適用するとすぐ始まり、メンテナンスの時間帯は待ちません。"
        },
        "接続の少ない時間に行い、ライブでノードと Pod の動きを見ます。リリースの適用とは重ねません。",
        NODE_POOLS,
    );
    say(
        report,
        too_few,
        Level::Stop,
        "ノードの台数が、1 ノードに 1 台だけ置かれる Pod より少なくなります",
        "なくなったノードの Pod は止まり、置けるノードがないので戻れません。",
        "その Pod を別のノードプールへ移すか、台数を減らしてから、ノードを減らします。",
        NODE_POOLS,
    );
    say(
        report,
        unread_empty,
        Level::Unknown,
        "ノードプールのノードが 0 台になります",
        "このプールの Pod はすべて止まります。接続を受けるものがあるかどうかを、Bicuspid は確かめられていません。",
        "このプールで動いている Pod を調べ、ほかのプールに空きがあることを確かめます。",
        NODE_POOLS,
    );
    say(
        report,
        resized,
        Level::Caution,
        "ノードの台数が変わります",
        "減らすと、そのノードの Pod は止まって別のノードへ移ります。空きがなければ起動できずに待ちます。",
        "変更後のノードに、Pod の数と、適用のときに一時的に増える数が収まることを確かめます。リージョンクラスタの台数はゾーンごとの数です。",
        NODE_POOLS,
    );
}

/// The most nodes a pool can have after the change, when the plan tells.
fn most_nodes(item: &Item, now: Option<&OnPool>) -> Option<u64> {
    let scaling = item.becomes("/autoscaling/0");
    let number = |name: &str| scaling[name].as_u64();
    if let Some(total) = number("total_max_node_count").filter(|total| *total > 0) {
        return Some(total);
    }
    let in_a_zone = if scaling.is_object() {
        number("max_node_count")?
    } else {
        item.becomes("/node_count").as_u64()?
    };
    if in_a_zone == 0 {
        return Some(0);
    }
    let zones = match item.becomes("/node_locations").as_array() {
        Some(zones) if !zones.is_empty() => zones.len() as u64,
        // As many as the nodes that run now say.
        _ => {
            let before = item
                .was("/node_count")
                .as_u64()
                .filter(|count| *count > 0)?;
            (now?.nodes as u64).div_ceil(before)
        }
    };
    Some(in_a_zone * zones)
}

/// GKE changes taints on the running nodes, and NoExecute throws Pods out at
/// once: no drain, no PodDisruptionBudget.
fn taints(case: &mut Case, report: &mut Report) {
    let live = case.live;
    let (mut evicted, mut pushed_out, mut blocked) = (Vec::new(), Vec::new(), Vec::new());
    for item in case.of(&["google_container_node_pool"]) {
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let before = list(item.was("/node_config/0/taint"));
        let expelling: Vec<Value> = list(item.becomes("/node_config/0/taint"))
            .into_iter()
            .filter(|taint| !before.contains(taint) && taint["effect"] == "NO_EXECUTE")
            .collect();
        let mut lines = item.claim_fields(
            &["node_config.taint"],
            if expelling.is_empty() {
                Effect::Settings
            } else {
                Effect::Stopped
            },
        );
        if lines.is_empty() {
            continue;
        }
        if expelling.is_empty() {
            blocked.extend(lines);
            continue;
        }
        let now = on_pool(live, item.change.name());
        lines.push(now.as_ref().map_or_else(
            || "このプールで今何が動いているかは読めていない".to_owned(),
            OnPool::describe,
        ));
        let is_harmless = now.is_some_and(|now| now.serving.is_empty())
            || expelling.iter().all(|taint| is_tolerated(live, taint));
        if is_harmless {
            &mut pushed_out
        } else {
            &mut evicted
        }
        .extend(lines);
    }
    const TAINTS: &str = "Kubernetes ドキュメント「Taints and Tolerations」";
    say(
        report,
        evicted,
        Level::Stop,
        "接続を受ける Pod が、ノードから一斉に追い出されます",
        "NO_EXECUTE の taint は、toleration のない Pod をすぐに追い出します。PodDisruptionBudget は効かず、このプールの Pod がまとめて止まります。",
        "Pod に toleration を付けて先に適用するか、新しいノードプールを足して Pod を移します。",
        TAINTS,
    );
    say(
        report,
        pushed_out,
        Level::Caution,
        "ノードから Pod が追い出されます",
        "NO_EXECUTE の taint は、toleration のない Pod をすぐに追い出します。",
        "追い出される Pod が止まってよいこと、ほかのノードに空きがあることを確かめます。",
        TAINTS,
    );
    say(
        report,
        blocked,
        Level::Caution,
        "ノードの taint が変わります",
        "今動いている Pod はそのままです。toleration が合わない Pod は、次に起動するときに置き場所がなくなります。次のリリースやノードの更新で困ります。",
        "チャートの tolerations と合っていることを確かめます。",
        TAINTS,
    );
}

/// Whether everything that takes connections can stay on a node with this.
fn is_tolerated(live: Option<&LiveState>, taint: &Value) -> bool {
    let Some(live) = live else { return false };
    let topology = Topology::now(live);
    let mut serving = topology
        .serving()
        .into_iter()
        .filter_map(|id| topology.workloads.get(id))
        .peekable();
    serving.peek().is_some()
        && serving.all(|workload| {
            workload.template["spec"]["tolerations"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|toleration| {
                    let exists = toleration["operator"] == "Exists";
                    // `tolerationSeconds` only delays it.
                    toleration["tolerationSeconds"].is_null()
                        && (toleration["effect"].is_null() || toleration["effect"] == "NoExecute")
                        && (exists && toleration["key"].is_null()
                            || toleration["key"] == taint["key"]
                                && (exists || toleration["value"] == taint["value"]))
                })
        })
}

fn cloud_sql(case: &mut Case, report: &mut Report) {
    const KIND: &[&str] = &["google_sql_database_instance"];
    say(
        report,
        case.fields(KIND, &["database_version"], Effect::Restarted),
        Level::Caution,
        "データベースのバージョンが変わります",
        "更新の間は接続できません。メジャーバージョンは元に戻せません。",
        "控えを取り、複製したインスタンスで先に試します。",
        SQL_SETTINGS,
    );
    say(
        report,
        case.fields(
            KIND,
            &[
                "settings.tier",
                "settings.edition",
                "settings.availability_type",
                "settings.location_preference",
                "settings.ip_configuration.private_network",
                "settings.backup_configuration.point_in_time_recovery_enabled",
                "settings.backup_configuration.binary_log_enabled",
            ],
            Effect::Restarted,
        ),
        Level::Caution,
        "Cloud SQL が再起動し、その間は接続が切れます",
        "CPU とメモリの変更は Enterprise エディションで 60 秒未満、高可用性やプライベート IP の変更は数分止まります。",
        "アプリが再接続することを確かめ、使われていない時間に行います。",
        SQL_SETTINGS,
    );
    say(
        report,
        case.fields(KIND, &["settings.database_flags"], Effect::Restarted),
        Level::Caution,
        "データベースのフラグが変わります",
        "フラグによっては再起動が必要で、その間は接続が切れます。",
        "Cloud SQL の「Configure database flags」の表で、再起動が要るかを確かめます。",
        SQL_SETTINGS,
    );
    let backups_off: Vec<String> = case
        .of(KIND)
        .filter(|item| item.becomes("/settings/0/backup_configuration/0/enabled") != true)
        .flat_map(|item| {
            item.claim_fields(&["settings.backup_configuration.enabled"], Effect::Settings)
        })
        .collect();
    say(
        report,
        backups_off,
        Level::Caution,
        "Cloud SQL の自動バックアップが止まります",
        "以後に起きた事故からは、データを戻せなくなります。",
        "ほかの方法で控えを取っていることを確かめます。",
        SQL_SETTINGS,
    );
    case.fields(
        KIND,
        &[
            "settings.backup_configuration.enabled",
            "settings.disk_autoresize",
            "settings.disk_autoresize_limit",
            "settings.disk_size",
            "settings.insights_config",
            "settings.maintenance_window",
            "settings.user_labels",
            "settings.deletion_protection_enabled",
        ],
        Effect::Settings,
    );
}

fn instance(case: &mut Case, report: &mut Report) {
    const KIND: &[&str] = &["google_compute_instance"];
    say(
        report,
        case.fields(KIND, NEEDS_STOP, Effect::Restarted),
        Level::Caution,
        "VM が止まって、起動し直します",
        "その間、VM のサービスは使えません。固定していない外部 IP は変わります。",
        "止まってよい時間に行います。",
        PROVIDER,
    );
    say(
        report,
        case.fields(KIND, &["metadata"], Effect::Settings),
        Level::Caution,
        "VM のメタデータが変わります",
        "ssh-keys は VM に入れる人をすぐに変えます。startup-script とコンテナの宣言は、次の起動から効きます。",
        "入れる人が意図したとおりか、次の起動で動くものが正しいかを確かめます。",
        PROVIDER,
    );
    case.fields(KIND, &["allow_stopping_for_update"], Effect::Settings);
}

fn cloud_run(case: &mut Case, report: &mut Report) {
    const KIND: &[&str] = &["google_cloud_run_v2_service", "google_cloud_run_service"];
    say(
        report,
        case.whole(KIND, deletes, Effect::Stopped),
        Level::Caution,
        "Cloud Run のサービスがなくなります",
        "このサービスへのリクエストは失敗します。作り直しなら、新しいものが動くまでの間です。",
        "呼び出し元がないことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        case.fields(KIND, &["template"], Effect::Restarted),
        Level::Note,
        "Cloud Run の新しいリビジョンに切り替わります",
        "処理中のリクエストは最後まで処理されます。新しいリビジョンが起動しなければ、そこへは流れません。",
        "適用した後に、新しいリビジョンが動いていることを確かめます。",
        RUN_ROLLOUTS,
    );
    say(
        report,
        case.fields(KIND, &["traffic"], Effect::Settings),
        Level::Caution,
        "Cloud Run のリビジョンごとの割合が変わります",
        "リクエストが流れる先が変わります。古いリビジョンに戻すときは、起動の確認は行われません。",
        "流す先のリビジョンが今も動くことを確かめます。",
        RUN_ROLLOUTS,
    );
    let stopped: Vec<String> = case
        .of(KIND)
        .filter(|item| {
            item.becomes("/scaling/0/scaling_mode") == "MANUAL"
                && item.becomes("/scaling/0/manual_instance_count") == 0
        })
        .flat_map(|item| item.claim_fields(&["scaling"], Effect::Stopped))
        .collect();
    say(
        report,
        stopped,
        Level::Stop,
        "Cloud Run のインスタンスが 0 台に固定されます",
        "リクエストが来ても起動せず、すべて失敗します。",
        "manual_instance_count を 1 以上にするか、scaling_mode を AUTOMATIC にします。",
        PROVIDER,
    );
    say(
        report,
        case.fields(KIND, &["scaling"], Effect::Scaled),
        Level::Caution,
        "Cloud Run のインスタンス数の決まり方が変わります",
        "上限を下げると、混んだときにリクエストが待たされるか失敗します。",
        "変更後の台数で、最も混む時間に足りることを確かめます。",
        PROVIDER,
    );
    case.fields(
        KIND,
        &["client", "client_version", "annotations"],
        Effect::Settings,
    );
}

fn bigquery(case: &mut Case, report: &mut Report) {
    say(
        report,
        case.fields(
            &["google_bigquery_table", "google_bigquery_dataset"],
            &[
                "expiration_time",
                "time_partitioning.expiration_ms",
                "default_table_expiration_ms",
                "default_partition_expiration_ms",
                "max_time_travel_hours",
            ],
            Effect::DataDeleted,
        ),
        Level::Caution,
        "BigQuery のデータの保存期間が変わります",
        "期限を短くすると、過ぎているデータが自動で消えます。",
        "変更後の期限より古いデータが要らないことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        case.fields(
            &["google_bigquery_table"],
            &["schema", "view", "materialized_view"],
            Effect::Settings,
        ),
        Level::Note,
        "BigQuery のテーブルやビューの定義が変わります",
        "今あるデータは残ります。足した列は、今ある行では空になります。",
        "書き込む側と読む側が、変更後の定義で動くことを確かめます。",
        PROVIDER,
    );
}

/// The fields of a resource that say who may connect or read.
fn openings(item: &Item) -> &'static [&'static str] {
    match item.change.kind.as_str() {
        "google_compute_firewall" => &["source_ranges"],
        "google_cloud_run_v2_service" | "google_cloud_run_service" => {
            &["ingress", "invoker_iam_disabled"]
        }
        "google_sql_database_instance" => &["settings.ip_configuration.authorized_networks"],
        "google_container_cluster" => &["master_authorized_networks_config"],
        "google_bigquery_dataset" => &["access"],
        "google_storage_bucket_acl" => &["role_entity", "predefined_acl"],
        kind if kind.ends_with("_iam_member") => &["member"],
        kind if kind.ends_with("_iam_binding") => &["members"],
        kind if kind.ends_with("_iam_policy") => &["policy_data"],
        kind if kind.ends_with("_access_control")
            || kind.ends_with("_dataset_access")
            || kind.ends_with("_object_acl") =>
        {
            &[
                "entity",
                "special_group",
                "iam_member",
                "role_entity",
                "predefined_acl",
            ]
        }
        _ => &[],
    }
}

fn is_open(value: &Value) -> bool {
    match value {
        // `policy_data` is JSON in a string.
        Value::String(text) if text.starts_with('{') => {
            serde_json::from_str(text).is_ok_and(|nested: Value| is_open(&nested))
        }
        Value::String(text) => {
            matches!(
                text.rsplit(':').next().unwrap_or(text),
                "allUsers" | "allAuthenticatedUsers"
            ) || matches!(
                text.as_str(),
                "0.0.0.0/0" | "::/0" | "INGRESS_TRAFFIC_ALL" | "publicRead" | "publicReadWrite"
            )
        }
        Value::Array(items) => items.iter().any(is_open),
        Value::Object(map) => map.values().any(is_open),
        _ => false,
    }
}

/// A firewall rule that lets nothing in.
fn denies(item: &Item) -> bool {
    item.change.kind == "google_compute_firewall"
        && (item.change.after["direction"] == "EGRESS"
            || item.change.after["allow"]
                .as_array()
                .is_none_or(Vec::is_empty))
}

fn exposure(case: &mut Case, report: &mut Report) {
    let mut evidence = Vec::new();
    for item in &mut case.items {
        let openings = openings(item);
        if denies(item) || openings.is_empty() {
            continue;
        }
        let public = |field: &str, value: &Value| {
            is_open(value) || field == "invoker_iam_disabled" && *value == true
        };
        if item.change.action == PlannedAction::Create {
            let opens = openings.iter().any(|path| {
                // A nested block is a list with one entry.
                let pointer = format!("/{}", path.replace('.', "/0/"));
                public(path, item.becomes(&pointer))
            });
            if opens {
                evidence.push(item.claim(Effect::Settings));
            }
            continue;
        }
        let open = |path: &str, value: &Option<String>| {
            value.as_deref().is_some_and(|text| {
                public(
                    path,
                    &serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned())),
                )
            })
        };
        let opened: Vec<usize> = item
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| {
                openings.iter().any(|path| under(&field.path, path))
                    && open(&field.path, &field.after)
                    && !open(&field.path, &field.before)
            })
            .map(|(index, _)| index)
            .collect();
        for index in opened {
            item.open.remove(&index);
            evidence.push(item.show(index));
        }
    }
    if evidence.is_empty() {
        report.pass("インターネット全体に新しく公開されるものはない");
    }
    say(
        report,
        evidence,
        Level::Caution,
        "インターネット全体に公開されます",
        "誰でも接続できるようになります。",
        "公開するつもりのものだけか、アプリ側の認証があるかを確かめます。",
        PROVIDER,
    );
    // What opened is claimed above; closing is worth a look too.
    say(
        report,
        case.fields(
            &[
                "google_cloud_run_v2_service",
                "google_cloud_run_service",
                "google_sql_database_instance",
            ],
            &[
                "ingress",
                "settings.ip_configuration.authorized_networks",
                "settings.ip_configuration.ipv4_enabled",
            ],
            Effect::Settings,
        ),
        Level::Caution,
        "接続を受け付ける範囲が変わります",
        "範囲から外れた接続元は、つながらなくなります。",
        "今の接続元が、変更後の範囲に入っていることを確かめます。",
        PROVIDER,
    );
}

/// How much a role gives away: the whole project, or all of one service.
fn weight(role: &str) -> Option<Level> {
    let name = role.rsplit(['/', '.']).next().unwrap_or(role);
    match name {
        "owner"
        | "editor"
        | "projectIamAdmin"
        | "securityAdmin"
        | "serviceAccountAdmin"
        | "serviceAccountKeyAdmin"
        | "serviceAccountTokenCreator" => Some(Level::Caution),
        _ => name
            .to_ascii_lowercase()
            .ends_with("admin")
            .then_some(Level::Note),
    }
}

/// The members of each role of one `_iam_*` resource.
fn grants(values: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut add = |binding: &Value| {
        let Some(role) = binding["role"].as_str() else {
            return;
        };
        let members = binding["members"].as_array().into_iter().flatten();
        found.entry(role.to_owned()).or_default().extend(
            members
                .chain([&binding["member"]])
                .filter_map(|member| member.as_str().map(str::to_owned)),
        );
    };
    add(values);
    let policy = values["policy_data"].as_str().unwrap_or_default();
    let policy: Value = serde_json::from_str(policy).unwrap_or_default();
    let bindings = policy["bindings"].as_array().into_iter().flatten();
    bindings.for_each(add);
    found
}

fn access(case: &mut Case, report: &mut Report) {
    let mut whole_list = Vec::new();
    let mut lost = Vec::new();
    let (mut strong, mut admins) = (Vec::new(), Vec::new());
    for item in &mut case.items {
        let kind = item.change.kind.as_str();
        let list = kind.ends_with("_iam_policy") || kind.ends_with("_iam_binding");
        if kind.contains("_iam_") {
            let had = grants(&item.change.before);
            for (role, members) in grants(&item.change.after) {
                let Some(weight) = weight(&role) else {
                    continue;
                };
                let is_new =
                    |member: &&String| had.get(&role).is_none_or(|had| !had.contains(*member));
                let new: Vec<_> = members.iter().filter(is_new).cloned().collect();
                let whom = if members.is_empty() {
                    "適用するまで分からない相手".to_owned()
                } else if new.is_empty() {
                    continue;
                } else {
                    new.join("、")
                };
                let line = format!("{}: {role} を {whom} に", item.label());
                if weight == Level::Caution {
                    strong.push(line);
                } else {
                    admins.push(line);
                }
            }
        }
        if !list && !kind.ends_with("_iam_member") && kind != "google_service_account" {
            continue;
        }
        let mut lines = item.claim_fields(
            &["members", "member", "policy_data", "role", "condition"],
            Effect::Settings,
        );
        if item.whole && (deletes(item) || list) {
            lines.push(item.claim(Effect::Settings));
        }
        if list { &mut whole_list } else { &mut lost }.extend(lines);
    }
    say(
        report,
        strong,
        Level::Caution,
        "強い権限を渡します",
        "渡した相手は、動いているものを止めたり、データを読んだり消したりできます。",
        "渡す相手が正しく、もっと狭い役割では足りないことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        admins,
        Level::Note,
        "サービスの管理者の権限を渡します",
        "渡した相手は、そのサービスのものを変えたり消したりできます。",
        "渡す相手が正しいことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        whole_list,
        Level::Caution,
        "権限の一覧を丸ごと置き換えます",
        "_iam_binding と _iam_policy は、書いていない相手の権限を消します。ほかで付けた権限もなくなります。",
        "今の権限の一覧と見比べて、消えて困る相手がいないことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        lost,
        Level::Caution,
        "権限がなくなります",
        "この権限で動いているものは、アクセスを拒否されるようになります。",
        "使っているサービスや人がいないことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        case.fields(
            &["google_sql_user"],
            &["password", "password_wo", "password_wo_version"],
            Effect::Settings,
        ),
        Level::Caution,
        "データベースのパスワードが変わります",
        "前のパスワードのままのアプリは、次の接続から失敗します。",
        "アプリに渡すパスワードも同時に変わることを確かめます。",
        PROVIDER,
    );
    say(
        report,
        case.whole(&["google_sql_user"], deletes, Effect::Settings),
        Level::Caution,
        "データベースのユーザーがなくなります",
        "このユーザーで接続しているアプリは、次の接続から失敗します。",
        "使っているアプリがないことを確かめます。",
        PROVIDER,
    );
}

fn network(case: &mut Case, report: &mut Report) {
    say(
        report,
        case.whole(
            &["google_compute_network", "google_compute_subnetwork"],
            deletes,
            Effect::Stopped,
        ),
        Level::Stop,
        "ネットワークがなくなります",
        "この上で動くものが残っていると削除は失敗し、作り直しでは上のものも道連れになります。",
        "先にこのネットワークを使うものを移すか消してから、別の plan で行います。",
        PROVIDER,
    );
    say(
        report,
        case.fields(
            &["google_compute_subnetwork"],
            &["ip_cidr_range"],
            Effect::Settings,
        ),
        Level::Note,
        "サブネットの範囲が広がります",
        "通信は途切れません。一度広げた範囲は元に戻せません。",
        "元の範囲を書いたファイアウォールや、GKE の接続元の許可も広げます。",
        SUBNETS,
    );
    let mut rules = case.whole(
        &["google_compute_firewall"],
        |item| deletes(item) || denies(item),
        Effect::Closed,
    );
    rules.extend(case.fields(
        &["google_compute_firewall"],
        &[
            "source_ranges",
            "source_tags",
            "target_tags",
            "allow",
            "deny",
            "direction",
            "disabled",
            "priority",
            "destination_ranges",
            "source_service_accounts",
            "target_service_accounts",
        ],
        Effect::Filtered,
    ));
    say(
        report,
        rules,
        Level::Caution,
        "ファイアウォールの許可が変わります",
        "許可から外れた通信は、すぐに届かなくなります。",
        "使っているポートとプロトコル（TCP・UDP）が、変更後も許可されることを確かめます。",
        PROVIDER,
    );
    // Which traffic a rule, a route or a policy catches depends on the others
    // around it, so nobody can tell from the plan alone.
    let mut paths = Vec::new();
    for item in &mut case.items {
        let kind = item.change.kind.as_str();
        let decides = kind.contains("firewall_policy")
            || kind.contains("security_policy")
            || matches!(
                kind,
                "google_compute_route"
                    | "google_compute_router"
                    | "google_compute_router_nat"
                    | "google_compute_router_peer"
                    | "google_compute_network_peering"
            );
        if !decides {
            continue;
        }
        if item.whole {
            paths.push(item.claim(Effect::Unexplained));
        } else {
            let open = std::mem::take(&mut item.open);
            item.explain(Effect::Unexplained);
            paths.extend(open.iter().map(|index| item.show(*index)));
        }
    }
    say(
        report,
        paths,
        Level::Unknown,
        "通信の許可や経路が変わります",
        "拒否の規則や経路は、動いているものの通信をすぐに止めることがあります。止まるかどうかは、優先順位とほかの規則で決まるため、Bicuspid は判断できません。",
        "入口のポートへの通信、ロードバランサーのヘルスチェック（35.191.0.0/16、130.211.0.0/22 など）、Pod とノードの範囲が、変更後も通ることを確かめます。",
        "VPC ドキュメント「Firewall policies」「Routes」",
    );
    let mut names = case.whole(&["google_dns_record_set"], deletes, Effect::Settings);
    names.extend(case.fields(
        &["google_dns_record_set"],
        &["rrdatas", "ttl", "routing_policy", "type"],
        Effect::Settings,
    ));
    say(
        report,
        names,
        Level::Caution,
        "DNS の向き先が変わります",
        "新しい接続は新しい向き先に行きます。前の答えは、TTL が過ぎるまで使われ続けます。",
        "新しい向き先が今つながることを確かめ、古い側は TTL が過ぎるまで残します。",
        PROVIDER,
    );
}

fn address(case: &mut Case, report: &mut Report) {
    const KIND: &[&str] = &["google_compute_address", "google_compute_global_address"];
    let live = case.live;
    let in_use: Option<Vec<(String, String)>> = live.map(|live| {
        let ids = live.objects.iter().map(|(id, _)| id);
        ids.filter(|id| matches!(id.kind.as_str(), "Service" | "Ingress"))
            .flat_map(|id| {
                let ips = live.addresses(id).into_iter();
                ips.map(move |ip| (ip.to_string(), id.to_string()))
            })
            .collect()
    });
    let (mut used, mut unknown, mut free) = (Vec::new(), Vec::new(), Vec::new());
    for item in case.of(KIND).filter(|item| item.whole && deletes(item)) {
        let ip = item
            .was("/address")
            .as_str()
            .unwrap_or("IP 不明")
            .to_owned();
        let line = format!("{}: {ip}", item.claim(Effect::Stopped));
        match &in_use {
            None => unknown.push(line),
            Some(services) => match services.iter().find(|(candidate, _)| *candidate == ip) {
                Some((_, service)) => used.push(format!("{line} を {service} が使っている")),
                None => free.push(line),
            },
        }
    }
    say(
        report,
        used,
        Level::Stop,
        "このリリースが使っている IP アドレスを手放します",
        "使用中なら削除は失敗します。手放せた場合は、同じ IP は二度と取れず、クライアントはつながらなくなります。",
        "この IP を使う Service や Ingress と DNS を、先に新しい IP へ移します。",
        PROVIDER,
    );
    say(
        report,
        unknown,
        Level::Unknown,
        "IP アドレスを手放します",
        "使っているものがあるかどうかを、Bicuspid は確かめられていません。",
        "DNS とロードバランサーで、この IP を使っていないことを確かめます。",
        PROVIDER,
    );
    say(
        report,
        free,
        Level::Caution,
        "IP アドレスを手放します",
        "このリリースは使っていません。同じ IP は二度と取れません。",
        "DNS や、ほかのシステムの許可リストに残っていないことを確かめます。",
        PROVIDER,
    );
}

fn helm_release(case: &mut Case, report: &mut Report) {
    let evidence = case
        .of(&["helm_release"])
        .map(|item| {
            let all: Vec<usize> = item.open.iter().copied().collect();
            item.open.clear();
            let mut line = item.claim(Effect::Unexplained);
            if !all.is_empty() {
                let paths: BTreeSet<&str> = all
                    .iter()
                    .map(|index| item.fields[*index].path.as_str())
                    .collect();
                line = format!(
                    "{line}: {} が変わる",
                    paths.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
            line
        })
        .collect::<Vec<_>>();
    if !evidence.is_empty() {
        report
            .add(
                Level::Unknown,
                "この plan は Helm リリースも変えます",
                "リリースの中身への影響は、この plan だけでは分かりません。",
                "「変更」で、この plan の Helm リリースを開いて確かめます（コマンドでは bicuspid check --plan）。",
            )
            .because(evidence);
    }
}

const RUNS: &[&str] = &[
    "google_cloud_run_service",
    "google_cloud_run_v2_job",
    "google_cloud_run_v2_service",
    "google_compute_instance",
    "google_container_cluster",
    "google_container_node_pool",
    "google_sql_database_instance",
];

/// Kinds that, when new, leave everything that exists as it is. Any other new
/// resource may act on what runs: a policy, a route, a version that is picked
/// up as the latest.
fn is_apart(kind: &str) -> bool {
    kind.ends_with("_iam_member")
        || kind.starts_with("google_monitoring_")
        || DATA.contains(&kind) && kind != "google_secret_manager_secret_version"
        || matches!(
            kind,
            "google_bigquery_dataset_access"
                | "google_bigquery_routine"
                | "google_compute_address"
                | "google_compute_backend_service"
                | "google_compute_firewall"
                | "google_compute_forwarding_rule"
                | "google_compute_global_address"
                | "google_compute_global_forwarding_rule"
                | "google_compute_health_check"
                | "google_compute_managed_ssl_certificate"
                | "google_compute_network"
                | "google_compute_region_backend_service"
                | "google_compute_region_health_check"
                | "google_compute_subnetwork"
                | "google_dns_managed_zone"
                | "google_dns_record_set"
                | "google_logging_metric"
                | "google_logging_project_sink"
                | "google_project_service"
                | "google_service_account"
                | "google_sql_user"
        )
}

fn harmless(case: &mut Case, report: &mut Report) {
    // Nothing goes yet, but the next plan can delete it.
    let mut unprotected = Vec::new();
    for item in case.items.iter_mut() {
        for (path, pointer, danger) in [
            ("deletion_protection", "/deletion_protection", false),
            (
                "settings.deletion_protection_enabled",
                "/settings/0/deletion_protection_enabled",
                false,
            ),
            ("force_destroy", "/force_destroy", true),
            (
                "delete_contents_on_destroy",
                "/delete_contents_on_destroy",
                true,
            ),
        ] {
            if *item.becomes(pointer) == danger {
                unprotected.extend(item.claim_fields(&[path], Effect::Settings));
            }
        }
    }
    say(
        report,
        unprotected,
        Level::Note,
        "削除の保護が外れます",
        "この適用では何も消えません。次に削除や作り直しの plan を適用すると、止められずに消えます。",
        "消すための準備でなければ、保護を付けたままにします。",
        PROVIDER,
    );
    const FIELDS: &[&str] = &[
        "description",
        "display_name",
        "labels",
        "terraform_labels",
        "effective_labels",
        "deletion_policy",
        "deletion_protection",
        "force_destroy",
        "delete_contents_on_destroy",
        "timeouts",
    ];
    for item in case.items.iter_mut() {
        if !item.change.kind.starts_with("google_") {
            // These only keep values in the state.
            let inert = ["random_", "tls_", "time_"]
                .iter()
                .any(|prefix| item.change.kind.starts_with(prefix));
            if inert && item.change.action == PlannedAction::Create {
                item.claim(Effect::Settings);
            }
            continue;
        }
        item.claim_fields(FIELDS, Effect::Settings);
        if item.change.kind == "google_container_cluster" {
            item.claim_fields(
                &["notification_config", "cost_management_config"],
                Effect::Settings,
            );
        }
        match item.change.action {
            // Something new next to what runs.
            PlannedAction::Create if item.whole && RUNS.contains(&item.change.kind.as_str()) => {
                item.claim(Effect::Started);
            }
            PlannedAction::Create if item.whole && is_apart(&item.change.kind) => {
                item.claim(Effect::Settings);
            }
            PlannedAction::Import if item.whole => {
                item.claim(Effect::Settings);
            }
            _ => {}
        }
    }
}

fn unexplained(case: &mut Case, report: &mut Report) {
    let mut evidence = Vec::new();
    for item in &mut case.items {
        if item.whole {
            evidence.push(match item.change.action {
                PlannedAction::Update => format!(
                    "{} を変更（どの項目が変わるかは plan に出ていない）",
                    item.label()
                ),
                _ => item.claim(Effect::Unexplained),
            });
            item.explain(Effect::Unexplained);
        }
        if !item.open.is_empty() {
            item.explain(Effect::Unexplained);
            evidence.extend(item.open.iter().map(|index| item.show(*index)));
        }
    }
    if evidence.is_empty() {
        if !case.items.is_empty()
            && case
                .items
                .iter()
                .all(|item| item.effect != Effect::Unexplained)
        {
            report.pass("すべての変更の影響が分かっている");
        }
        return;
    }
    report
        .add(
            Level::Unknown,
            "Bicuspid が影響を知らない変更があります",
            "止まるもの、消えるものがあるかどうかを判断できません。",
            "それぞれの公式ドキュメントで、動いているものへの影響を確かめます。",
        )
        .because(evidence);
}
