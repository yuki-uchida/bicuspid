//! The checks. Each one is a function in `RULES` and rests on something the
//! moq-wasm chart, its README or Kubernetes defines.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{Input, Level, Report};
use crate::{
    diff::{
        Action, Effect, FieldChange, LOAD_BALANCER_KINDS, ObjectChange, SOURCE_RANGES, is_explained,
    },
    live::{Fetched, LiveState, Node, Resources},
    object::{ManifestSet, ObjectId},
    phase::Phase,
    relay::{RelayGroup, Topology, host_of, image_tag, node_selector, requests},
};

const README_UPDATE: &str = "moq-wasm chart README「Updating the relays without downtime」";
const README_RELAYS: &str = "moq-wasm chart README「Relays」";
const README_INSTALL: &str = "moq-wasm chart README「Install」";
const RELAY_SHUTDOWN: &str = "docs/architecture/relay/architecture.md「Shutdown (Drain & GOAWAY)」";
const KUBERNETES: &str = "Kubernetes API の仕様";

pub(super) struct Context<'a> {
    pub input: &'a Input<'a>,
    pub before: &'a Topology,
    pub after: &'a Topology,
    pub changes: &'a [ObjectChange],
    pub phase: &'a Phase,
}

type Rule = fn(&Context, &mut Report);

const RULES: &[(&str, Rule)] = &[
    ("live", live_is_readable),
    ("stale-plan", stale_plan),
    ("release-status", release_status),
    ("drift", drift),
    ("rejected-update", rejected_update),
    ("data-loss", data_loss),
    ("shared-address", shared_address),
    ("addresses", addresses),
    ("standby-gets-clients", standby_gets_clients),
    ("target-ready", target_ready),
    ("public-host", public_host),
    ("endpoint", endpoint),
    ("certificate", certificate),
    ("relay-url", relay_url),
    ("redis", redis),
    ("production-restart", production_restart),
    ("affinity", affinity),
    ("nodes", nodes),
    ("new-demands", new_demands),
    ("placement", placement),
    ("capacity", capacity),
    ("stop-time", stop_time),
    ("image", image),
    ("image-name", image_name),
    ("sessions", sessions),
    ("services", services),
    ("missing-secrets", missing_secrets),
    ("unexplained", unexplained),
];

pub(super) fn run(context: &Context) -> Report {
    let mut report = Report::default();
    for (name, rule) in RULES {
        report.run(name, |report| rule(context, report));
    }
    report
}

impl Context<'_> {
    fn live(&self) -> Option<&LiveState> {
        self.input.live.known()
    }

    /// The groups clients are sent to when relays stop.
    fn targets(&self) -> Vec<&RelayGroup> {
        match self.phase {
            Phase::Cutover { to, .. } | Phase::SwitchOnly { to, .. } => to
                .iter()
                .filter_map(|name| self.after.groups.get(name))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The nodes the relays of a group run on now.
    fn nodes_of(&self, group: &str) -> BTreeSet<&str> {
        self.live()
            .into_iter()
            .flat_map(|live| &live.pods)
            .filter(|pod| pod.relay_group.as_deref() == Some(group) && !pod.finished)
            .filter_map(|pod| pod.node.as_deref())
            .collect()
    }

    /// Groups that run before and after.
    fn kept(&self) -> impl Iterator<Item = (&RelayGroup, &RelayGroup)> {
        self.before
            .running()
            .filter_map(|old| Some((old, self.after.groups.get(&old.name)?)))
            .filter(|(_, new)| new.replicas > 0)
    }
}

fn join<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join("・")
}

fn target_name(group: Option<&str>) -> &str {
    group.unwrap_or("全グループ")
}

fn live_is_readable(context: &Context, report: &mut Report) {
    match context.input.live {
        Fetched::Known(_) => {}
        Fetched::Unavailable(reason) => {
            report
                .add(
                    Level::Unknown,
                    "クラスタの現状を読めていません",
                    "リレーの Ready、セッション数、ノードの空きを確かめていません。",
                    "クラスタに接続して確認し直します。つながらない場合は cutover doctor で原因を調べます。",
                )
                .because([reason.clone()]);
        }
    }
}

fn stale_plan(context: &Context, report: &mut Report) {
    if let Some(latest) = context.input.plan_is_latest {
        super::plan_state(latest, report);
    }
}

fn release_status(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let release = &live.release;
    match release.status.as_str() {
        "deployed" | "superseded" | "not-installed" => {
            report.pass("Helm のリリースは処理中でも失敗中でもない");
        }
        status if status.starts_with("pending") => report
            .add(
                Level::Stop,
                "ほかの Helm 操作が終わっていません",
                "helm upgrade は「another operation is in progress」で失敗します。",
                "だれかが適用中でないか確認します。中断されたものなら helm history で状態を調べ、helm rollback で戻します。",
            )
            .because([format!("revision {} の状態: {status}", release.revision)])
            .documented_in("Helm のリリース状態"),
        status => report
            .add(
                Level::Caution,
                "前回の Helm 操作が成功していません",
                "クラスタに前回の変更が一部だけ残っている可能性があります。",
                "「差分」の変更前は失敗した revision の内容です。クラスタの実際の状態と合っているか確認します。",
            )
            .because([format!("revision {} の状態: {status}", release.revision)])
            .because(release.description.clone())
            .documented_in("Helm のリリース状態"),
    }
}

/// Someone changed the cluster without Helm, and the upgrade may undo it.
fn drift(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let mut differences = Vec::new();
    for (id, recorded) in context.input.before.iter() {
        let pointers: &[(&str, &str)] = match id.kind.as_str() {
            "StatefulSet" | "Deployment" => &[
                ("台数", "/spec/replicas"),
                ("イメージ", "/spec/template/spec/containers/0/image"),
            ],
            "Service" => &[
                ("宛先のグループ", "/spec/selector/moq-wasm.io~1relay-group"),
                ("sessionAffinity", "/spec/sessionAffinity"),
            ],
            _ => continue,
        };
        let Some(actual) = live.objects.get(&id.kind, &id.name) else {
            differences.push(format!("{id}: クラスタにありません"));
            continue;
        };
        for (label, pointer) in pointers {
            let (old, new) = (recorded.pointer(pointer), actual.pointer(pointer));
            // The API server fills in what the chart leaves out.
            let defaulted = old.is_none() && matches!(new.and_then(Value::as_str), Some("None"));
            if old != new && !defaulted && !(old.is_none() && *label == "台数") {
                differences.push(format!(
                    "{id} の{label}: Helm の記録 {} / 実際 {}",
                    show(old),
                    show(new)
                ));
            }
        }
    }
    if differences.is_empty() {
        report.pass("台数、イメージ、Service の宛先は Helm の記録どおり");
        return;
    }
    report
        .add(
            Level::Caution,
            "クラスタが Helm の記録と違います",
            "Helm を通さない変更があります。適用すると上書きされるか、そのまま残ります。",
            "だれが何のために変えたか確認し、必要な変更なら values に取り込みます。",
        )
        .because(differences);
}

fn show(value: Option<&Value>) -> String {
    match value {
        None => "なし".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

fn rejected_update(context: &Context, report: &mut Report) {
    let rejected: Vec<String> = context
        .changes
        .iter()
        .filter(|change| change.effect == Effect::Rejected)
        .map(|change| {
            format!(
                "{}: {}",
                change.id,
                join(change.fields.iter().map(|field| field.path.as_str()))
            )
        })
        .collect();
    if rejected.is_empty() {
        report.pass("変更できない項目への変更はない");
        return;
    }
    report
        .add(
            Level::Stop,
            "Kubernetes が受け付けない変更があります",
            "helm upgrade が途中で失敗し、一部だけ適用された状態になることがあります。",
            "その項目を元に戻すか、別の名前で作り直す手順を用意します。",
        )
        .because(rejected)
        .documented_in(KUBERNETES);
}

fn data_loss(context: &Context, report: &mut Report) {
    let lost: Vec<String> = context
        .changes
        .iter()
        .filter(|change| change.effect == Effect::DataDeleted)
        .map(|change| format!("{} を削除", change.id))
        .collect();
    if lost.is_empty() {
        report.pass("データを持つボリュームは消えない");
        return;
    }
    report
        .add(
            Level::Stop,
            "ボリュームの中のデータが消えます",
            "PersistentVolumeClaim が削除されます。多くの StorageClass では、ディスクも一緒に消えて戻せません。",
            "データを退避するか、消してよいことを確かめてから、helm.sh/resource-policy: keep を付けるか別の手順で行います。",
        )
        .because(lost)
        .documented_in(KUBERNETES);
}

fn shared_address(context: &Context, report: &mut Report) {
    let target = |topology: &Topology| {
        format!(
            "relay.service.shared.group: {}",
            topology
                .shared
                .as_ref()
                .map_or("共有アドレスなし", |shared| target_name(
                    shared.group.as_deref()
                ))
        )
    };
    let evidence = [
        format!("変更前 {}", target(context.before)),
        format!("変更後 {}", target(context.after)),
    ];
    match context.phase {
        Phase::SwitchOnly { from, .. } => report
            .add(
                Level::Stop,
                "共有アドレスだけが切り替わり、旧リレーが動き続けます",
                "旧リレーは GOAWAY を送りません。共有アドレスで接続中のクライアントは通信が切れ、アイドルタイムアウト（最大 30 秒）まで再接続しません。",
                format!("同じ適用で、旧グループ（{}）の replicas も 0 にします。", from.join("・")),
            )
            .because(evidence)
            .documented_in(README_UPDATE),
        Phase::Outage { from } => report
            .add(
                Level::Stop,
                "共有アドレスの先に動くリレーがなくなります",
                "新しいクライアントは接続できず、GOAWAY を受けたクライアントにも移る先がありません。",
                "relay.service.shared.group を、動いているグループに向けます。",
            )
            .because(evidence)
            .because([format!("止まるグループ: {}", from.join("・"))])
            .documented_in(README_UPDATE),
        Phase::Cutover { .. } => {
            report.pass("共有アドレスの切り替えと旧リレーの停止が同じ適用に入っている");
            if context.after.shared.is_none() {
                report
                    .add(
                        Level::Unknown,
                        "新しいクライアントの接続先を確認できません",
                        "共有アドレスがないため、クライアントは各リレーの名前へ直接つなぎます。旧リレーの名前を使う入口が残ると接続できません。",
                        "アプリや設定に旧リレーの名前が残っていないことを確かめます。",
                    )
                    .documented_in(README_RELAYS);
            }
        }
        _ if !context.after.serving().is_empty() => {
            report.pass("新しいクライアントの接続先に動くリレーがある");
        }
        _ => {}
    }
}

/// Clients and DNS know the addresses and ports of the Services.
fn addresses(context: &Context, report: &mut Report) {
    if let (Some(before), None) = (&context.before.shared, &context.after.shared)
        && context.after.running().next().is_some()
    {
        report
            .add(
                Level::Stop,
                "共有アドレスがなくなります",
                "クライアントが最初につなぐ入口が消えます。relayUrl や DNS がこのアドレスを指していると、新しい接続はすべて失敗します。",
                "relay.service.shared.enabled を true に戻します。やめる場合は、すべてのクライアントを各リレーの公開名へ移してから、別の手順で行います。",
            )
            .because([format!("Service/{} を削除", before.service)])
            .documented_in(README_RELAYS);
    }
    let serving = context.before.serving();
    let shared = context.before.shared.as_ref().map(|shared| &shared.service);
    let (mut cut, mut standby, mut rebuilt) = (Vec::new(), Vec::new(), Vec::new());
    for change in context.changes.iter().filter(|change| {
        matches!(change.id.kind.as_str(), "Service" | "Ingress")
            && matches!(change.action, Action::Update | Action::Delete)
    }) {
        let name = &change.id.name;
        // The chart gives each relay a Service with the name of its Pod.
        let group = context
            .before
            .running()
            .find(|group| group.pods().any(|pod| pod == *name));
        if shared == Some(name) || group.is_some() {
            let moved: Vec<String> = change
                .fields
                .iter()
                .filter(|field| {
                    let known: Vec<String> = context.live().map_or_else(Vec::new, |live| {
                        let ips = live.load_balancer_ips(name);
                        ips.iter().map(ToString::to_string).collect()
                    });
                    // Writing down the address it already has moves nothing.
                    let kept = field.path == "spec.loadBalancerIP"
                        && field.after.as_ref().is_some_and(|ip| known.contains(ip));
                    // `affinity`, and the rules about the phase, say what these do.
                    let elsewhere = shared == Some(name)
                        && (field.path == "spec.sessionAffinity"
                            || field.path == "spec.selector.moq-wasm.io/relay-group");
                    field.path.starts_with("spec.")
                        && is_explained("Service", &field.path)
                        && !kept
                        && !elsewhere
                })
                .map(|field| evidence(&change.id.to_string(), field))
                .collect();
            let is_used = group.is_none_or(|group| serving.contains(&*group.name));
            let kind_of_balancer = change
                .fields
                .iter()
                .filter(|field| LOAD_BALANCER_KINDS.contains(&field.path.as_str()))
                .map(|field| evidence(&change.id.to_string(), field));
            if is_used {
                rebuilt.extend(kind_of_balancer);
            } else {
                standby.extend(kind_of_balancer);
            }
            if is_used {
                cut.extend(moved);
            } else {
                standby.extend(moved);
            }
            continue;
        }
        let goes_with_it = context
            .changes
            .iter()
            .any(|other| other.effect == Effect::Stopped && other.id.name == *name);
        if change.effect == Effect::Closed && !goes_with_it {
            report
                .add(
                    Level::Caution,
                    format!("{name} の入口がなくなります"),
                    "このアドレスを使っているものは、つながらなくなります。",
                    "使っているものがないことを確かめます。",
                )
                .because([format!("{} を削除", change.id)]);
        }
        let (ranges, rest): (Vec<&FieldChange>, Vec<&FieldChange>) = change
            .fields
            .iter()
            .partition(|field| field.path.starts_with(SOURCE_RANGES));
        if !ranges.is_empty() {
            report
                .add(
                    Level::Caution,
                    format!("{name} に接続できる相手が変わります"),
                    "範囲をなくすと、インターネットのどこからでも届きます。範囲から外れた相手は、つながらなくなります。",
                    "いま使っている相手が範囲に入っていることと、公開してよい入口であることを確かめます。",
                )
                .because(
                    ranges
                        .into_iter()
                        .map(|field| evidence(&change.id.to_string(), field)),
                );
        }
        let spec: Vec<String> = rest
            .into_iter()
            .filter(|field| {
                field.path.starts_with("spec.")
                    || LOAD_BALANCER_KINDS.contains(&field.path.as_str())
            })
            .map(|field| evidence(&change.id.to_string(), field))
            .collect();
        if !spec.is_empty() {
            report
                .add(
                    Level::Caution,
                    format!("{name} のつなぎ先が変わります"),
                    "前のアドレスやポートを使っているものは、つながらなくなります。",
                    "使っている側の設定と DNS も、一緒に変わることを確かめます。",
                )
                .because(spec);
        }
    }
    if !rebuilt.is_empty() {
        report
            .add(
                Level::Stop,
                "現用のリレーのロードバランサーの種類が変わります",
                "l4-rbs がないと、GKE は 1 つのポートで UDP と TCP の両方を受けられません。Internal にすると、インターネットから届かなくなります。",
                "現用のグループでは変えません。必要なら relay.groups に足すグループに付け、BG 手順で切り替えます。",
            )
            .because(rebuilt)
            .documented_in(README_RELAYS);
    }
    if !cut.is_empty() {
        report
            .add(
                Level::Stop,
                "現用のリレーのアドレスやポートが変わります",
                "ロードバランサーが作り直され、今のアドレスとポートはすぐに使えなくなります。DNS と、GOAWAY で案内する公開名は、前のアドレスを指したままです。",
                "現用のグループでは変えません。新しいアドレスは relay.groups に足すグループに付け、BG 手順で切り替えます。",
            )
            .because(cut)
            .documented_in(README_RELAYS);
    }
    if !standby.is_empty() {
        report
            .add(
                Level::Caution,
                "待機中のリレーのアドレスやポートが変わります",
                "切り替えのとき、GOAWAY は公開名へ案内します。DNS が前のアドレスのままだと、クライアントは移れません。",
                "適用した後に、公開名の DNS を新しいアドレスへ向けます。",
            )
            .because(standby)
            .documented_in(README_RELAYS);
    }
}

fn evidence(target: &str, field: &FieldChange) -> String {
    format!(
        "{target}: {} {} → {}",
        field.path,
        field.before.as_deref().unwrap_or("なし"),
        field.after.as_deref().unwrap_or("なし")
    )
}

fn standby_gets_clients(context: &Context, report: &mut Report) {
    match context.phase {
        Phase::Prepare { .. } => report.pass("新しいリレーは切り替えまで共有アドレスの接続を受けない"),
        Phase::ExpandServing { groups } if context.before.shared.is_some() => report
            .add(
                Level::Caution,
                "新しいリレーが、確認前に新しい接続を受けます",
                "共有アドレスがグループを絞っていないため、起動したリレーにすぐ新しいクライアントがつながります。待機側での動作確認ができません。",
                "BG で更新するなら、relay.service.shared.group に今のグループ名（main など）を入れてから追加します。",
            )
            .because([
                format!("追加するグループ: {}", groups.join("・")),
                "relay.service.shared.group: 空（全グループ）".to_owned(),
            ])
            .documented_in(README_UPDATE),
        _ => {
            let narrowed = |topology: &Topology| {
                let shared = topology.shared.as_ref()?;
                Some(shared.group.clone())
            };
            if let (Some(Some(group)), Some(None)) =
                (narrowed(context.before), narrowed(context.after))
            {
                report
                    .add(
                        Level::Caution,
                        "共有アドレスが、すべてのグループへ接続を渡すようになります",
                        "いまの接続先は変わりません。次に足すグループのリレーは、確認する前に新しいクライアントを受けます。",
                        "BG で更新し続けるなら、relay.service.shared.group を空にしません。",
                    )
                    .because([format!("relay.service.shared.group: {group} → 空（全グループ）")])
                    .documented_in(README_UPDATE);
            }
        }
    }
}

fn target_ready(context: &Context, report: &mut Report) {
    for target in context.targets() {
        let name = &target.name;
        let Some(old) = context
            .before
            .groups
            .get(name)
            .filter(|group| group.replicas > 0)
        else {
            report
                .add(
                    Level::Stop,
                    format!("切り替え先の {name} がまだ動いていません"),
                    "新リレーの起動と旧リレーの停止が同時に始まり、起動するまで移る先がありません。",
                    format!("先に {name} を起動するだけの適用（手順 1/2）を行い、全台 Ready を待ちます。"),
                )
                .because([format!("変更前の {name}: 0 台")])
                .documented_in(README_UPDATE);
            continue;
        };
        if old.template != target.template {
            report
                .add(
                    Level::Stop,
                    format!("切り替えと同時に {name} 自体も変わります"),
                    format!("{name} のリレーが再起動するため、旧リレーから移ったクライアントがもう一度切られます。"),
                    format!("{name} の変更を先に単独で適用し、全台 Ready になってから切り替えます。"),
                )
                .because(template_changes(context, old))
                .documented_in(README_UPDATE);
        }
        let Some(live) = context.live() else { continue };
        let ready: Vec<_> = live
            .relay_pods(name)
            .filter(|pod| pod.ready && !pod.terminating && pod.image == old.image)
            .collect();
        if ready.len() < old.replicas as usize {
            report
                .add(
                    Level::Stop,
                    format!("切り替え先の {name} が全台 Ready ではありません"),
                    "少ないリレーに全クライアントが移るか、移る先がなくなります。",
                    "全台 Ready になるまで待ち、確認し直します。",
                )
                .because([format!("Ready {} / {} 台", ready.len(), old.replicas)])
                .because(
                    live.relay_pods(name)
                        .filter_map(|pod| Some(format!("{}: {}", pod.name, pod.problem.as_ref()?))),
                )
                .documented_in(README_UPDATE);
        } else {
            report.pass(format!(
                "切り替え先の {name} は {} 台とも Ready",
                old.replicas
            ));
        }
    }
}

fn template_changes(context: &Context, group: &RelayGroup) -> Vec<String> {
    context
        .changes
        .iter()
        .find(|change| change.id == ObjectId::new("StatefulSet", group.stateful_set.clone()))
        .into_iter()
        .flat_map(|change| &change.fields)
        .filter(|field| field.path.starts_with("spec.template"))
        .map(|field| {
            format!(
                "{}: {} → {}",
                field
                    .path
                    .trim_start_matches("spec.template.spec.")
                    .trim_start_matches("spec.template."),
                field.before.as_deref().unwrap_or("なし"),
                field.after.as_deref().unwrap_or("なし")
            )
        })
        .collect()
}

/// GOAWAY tells clients the public name, so a wrong one loses them.
fn public_host(context: &Context, report: &mut Report) {
    let running: Vec<&RelayGroup> = context.after.running().collect();
    // One relay has nowhere to send its clients anyway.
    if context.after.relays() < 2 {
        return;
    }
    let level = if context.phase.moves_clients() {
        Level::Stop
    } else {
        Level::Caution
    };
    let mut wrong = false;
    for group in &running {
        let problem = match group.public_host.as_deref() {
            None => Some("公開名が空です。リレーの既定値 localhost が使われます".to_owned()),
            Some(host) if group.replicas > 1 && !host.contains("$(POD_INDEX)") => Some(format!(
                "{} 台が同じ公開名 {host} を名乗ります",
                group.replicas
            )),
            Some(_) => None,
        };
        if let Some(problem) = problem {
            wrong = true;
            report
                .add(
                    level,
                    format!("{} の publicHost が正しくありません", group.name),
                    "GOAWAY はこの名前へクライアントを移します。別のリレーや localhost へ案内され、再接続に失敗します。",
                    "publicHost を relay-$(POD_INDEX).example.com:443 のように、リレーごとに違う名前にします。",
                )
                .because([problem])
                .documented_in(README_INSTALL);
        }
    }
    let mut owners: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for group in &running {
        for host in group.public_hosts() {
            owners.entry(host).or_default().insert(&group.name);
        }
    }
    let shared: Vec<String> = owners
        .into_iter()
        .filter(|(_, groups)| groups.len() > 1)
        .map(|(host, groups)| format!("{host}: {}", join(groups)))
        .collect();
    if !shared.is_empty() {
        wrong = true;
        report
            .add(
                level,
                "新旧のグループが同じ公開名を使っています",
                "GOAWAY で案内された先が旧リレーになり、クライアントが移れません。",
                "グループごとに違う publicHost にします（例: relay-next-$(POD_INDEX).example.com:443）。",
            )
            .because(shared)
            .documented_in(README_UPDATE);
    }
    if !wrong && !running.is_empty() {
        report.pass("GOAWAY で案内する公開名はリレーごとに違う");
    }
}

/// Names that public DNS never knows.
fn is_internal(host: &str) -> bool {
    [".cluster.local", ".internal", ".local"]
        .iter()
        .any(|suffix| host.ends_with(suffix))
}

/// Clients follow GOAWAY to the public names of these groups, so DNS and TLS
/// must work there: the ones a switch sends them to, and the ones whose relays
/// restart one after another. The relays run already, so their addresses exist.
pub(crate) fn named_in_goaway<'a>(
    before: &Topology,
    after: &'a Topology,
    phase: &Phase,
) -> Vec<&'a RelayGroup> {
    let mut named: BTreeSet<&str> = match phase {
        Phase::Cutover { to, .. } | Phase::SwitchOnly { to, .. } => {
            to.iter().map(String::as_str).collect()
        }
        _ => BTreeSet::new(),
    };
    let serving = before.serving();
    named.extend(
        before
            .running()
            .filter(|old| serving.contains(old.name.as_str()))
            .filter(|old| {
                after
                    .groups
                    .get(&old.name)
                    .is_some_and(|new| new.replicas > 0 && new.template != old.template)
            })
            .map(|old| old.name.as_str()),
    );
    named
        .into_iter()
        .filter_map(|name| after.groups.get(name))
        .collect()
}

fn endpoint(context: &Context, report: &mut Report) {
    for target in named_in_goaway(context.before, context.after, context.phase) {
        let mut wrong = Vec::new();
        let mut unknown = Vec::new();
        for (pod, host) in target.pods().zip(target.public_hosts()) {
            match context.input.endpoints.get(&host) {
                None => unknown.push(format!("{host}: 調べていません")),
                Some(Fetched::Unavailable(reason)) if is_internal(host_of(&host)) => {
                    unknown.push(format!("{host}: クラスタやネットワークの中だけの名前なので、ここからは確かめられません（{reason}）"));
                }
                Some(Fetched::Unavailable(reason)) => wrong.push(format!("{host}: {reason}")),
                Some(Fetched::Known(found)) => {
                    let expected = context
                        .live()
                        .map(|live| live.load_balancer_ips(&pod))
                        .unwrap_or_default();
                    let list = |ips: &[std::net::IpAddr]| {
                        ips.iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    if expected.is_empty() {
                        unknown.push(format!("{host}: ロードバランサの IP がまだ分かりません"));
                    } else if !found.addresses.iter().any(|ip| expected.contains(ip)) {
                        wrong.push(format!(
                            "{host}: DNS は {}、{pod} の IP は {}",
                            list(&found.addresses),
                            list(&expected)
                        ));
                    }
                    if !target.self_signed
                        && let Some(reason) = found.tls.reason()
                    {
                        wrong.push(format!("{host}: {reason}"));
                    }
                }
            }
        }
        if !wrong.is_empty() {
            report
                .add(
                    Level::Stop,
                    format!("{} の公開名に接続できません", target.name),
                    "GOAWAY を受けたクライアントはこの名前へつなぎ直すため、移動に失敗します。",
                    "DNS を各リレーの外部 IP に向け、証明書にこの名前を入れます。",
                )
                .because(wrong)
                .documented_in(README_INSTALL);
        } else if unknown.is_empty() && target.public_host.is_some() {
            report.pass(format!("{} の公開名は DNS も証明書も正しい", target.name));
        }
        if !unknown.is_empty() {
            report
                .add(
                    Level::Unknown,
                    format!("{} の公開名を確かめていません", target.name),
                    "DNS や証明書が違うと、GOAWAY を受けたクライアントが、案内された先へ移れません。",
                    "各公開名の DNS と証明書を手元で確かめます。",
                )
                .because(unknown)
                .documented_in(README_INSTALL);
        }
    }
    if let Phase::Prepare { groups } = context.phase {
        let hosts: Vec<String> = groups
            .iter()
            .filter_map(|name| context.after.groups.get(name))
            .flat_map(RelayGroup::public_hosts)
            .collect();
        if !hosts.is_empty() {
            report
                .add(
                    Level::Note,
                    "切り替えの前に、新しい公開名の DNS と証明書が必要です",
                    "手順 2/2 で GOAWAY がこの名前を案内します。",
                    "適用後に各リレーの外部 IP を DNS に登録し、証明書にこの名前を入れます。Cutover は手順 2/2 で両方を確かめます。",
                )
                .because(hosts)
                .documented_in(README_INSTALL);
        }
    }
}

fn certificate(context: &Context, report: &mut Report) {
    let self_signed: Vec<&str> = context
        .after
        .running()
        .filter(|group| group.self_signed)
        .map(|group| group.name.as_str())
        .collect();
    if self_signed.is_empty() {
        return;
    }
    let replaced: Vec<&str> = context
        .kept()
        .filter(|(old, new)| !old.self_signed && new.self_signed)
        .map(|(old, _)| old.name.as_str())
        .collect();
    if !replaced.is_empty() {
        report
            .add(
                Level::Stop,
                "リレーの証明書が、自己署名に変わります",
                "ブラウザは接続できなくなります。",
                "relay.tls.secretName を、今の証明書の Secret に戻します。",
            )
            .because([format!("対象: {}", join(replaced))])
            .documented_in(README_INSTALL);
        return;
    }
    report
        .add(
            Level::Caution,
            "リレーが自己署名証明書を使います",
            "ブラウザは接続できず、ほかのクライアントも証明書の検証を切る必要があります。",
            "本番では relay.tls.secretName に証明書の Secret を指定します。",
        )
        .because([format!("対象: {}", join(self_signed))])
        .documented_in(README_INSTALL);
}

/// Every URL in the release that names one relay, with the object that uses it.
fn relay_references<'a>(context: &'a Context) -> Vec<(&'a ObjectId, String)> {
    let mut found = Vec::new();
    for (id, value) in context.input.after.iter() {
        if !matches!(id.kind.as_str(), "Deployment" | "ConfigMap" | "StatefulSet")
            || crate::object::component(value) == Some("relay")
        {
            continue;
        }
        collect_urls(value, &mut |url| found.push((id, url.to_owned())));
    }
    found
}

fn collect_urls(value: &Value, found: &mut impl FnMut(&str)) {
    match value {
        Value::String(text) => {
            // Job manifests sit in ConfigMaps as JSON text.
            if text.starts_with(['{', '['])
                && let Ok(nested) = serde_json::from_str::<Value>(text)
            {
                return collect_urls(&nested, found);
            }
            for word in text.split([' ', '=', ',', '"', '\'']) {
                if word.contains("://") {
                    found(word);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_urls(item, found)),
        Value::Object(map) => map.values().for_each(|entry| collect_urls(entry, found)),
        _ => {}
    }
}

fn relay_url(context: &Context, report: &mut Report) {
    let mut broken: BTreeSet<String> = BTreeSet::new();
    let mut checked = false;
    for (id, url) in relay_references(context) {
        // The old topology names relays the new one may have dropped.
        let Some((group, ordinal)) = context
            .after
            .relay_named(&url)
            .or_else(|| context.before.relay_named(&url))
        else {
            continue;
        };
        checked = true;
        let runs = context
            .after
            .groups
            .get(&group.name)
            .map_or(0, |group| group.replicas);
        if ordinal >= runs {
            broken.insert(format!(
                "{id} → {}（{} は変更後 {runs} 台）",
                host_of(&url),
                group.name
            ));
        }
    }
    if broken.is_empty() {
        if checked {
            report.pass("録画や配信の取り込みが使うリレーは変更後も動く");
        }
        return;
    }
    report
        .add(
            Level::Stop,
            "relayUrl が、止まるリレーを指しています",
            "録画、ボット、配信の取り込みがリレーに接続できなくなります。",
            "同じ適用で relayUrl を新しいグループのリレーか共有アドレスに変えます。空の場合の既定値は main の 1 台目です。",
        )
        .because(broken)
        .documented_in(README_UPDATE);
}

fn redis(context: &Context, report: &mut Report) {
    if context.before.redis == context.after.redis || context.before.running().next().is_none() {
        return;
    }
    let restarted: Vec<&str> = context.kept().map(|(old, _)| old.name.as_str()).collect();
    if restarted.is_empty() {
        return;
    }
    let (title, how) = if context.after.redis {
        (
            "Redis が加わり、現用のリレーが 1 回再起動します",
            "リレーが 2 台以上になるかグループができると、チャートは経路の登録先として Redis を足し、リレーに REDIS_URL を渡します。",
        )
    } else {
        (
            "Redis がなくなり、現用のリレーが 1 回再起動します",
            "リレーが 1 台だけになると、チャートは Redis を外し、リレーから REDIS_URL を消します。",
        )
    };
    report
        .add(
            Level::Caution,
            title,
            format!("{how}接続中のクライアントは切れ、移る先もありません。"),
            "クライアントの少ない時間に適用します。",
        )
        .because([format!("再起動するグループ: {}", join(restarted))])
        .documented_in(README_UPDATE);
}

fn production_restart(context: &Context, report: &mut Report) {
    let served = context.before.serving();
    let mut restarted = false;
    for (old, new) in context.kept() {
        if !served.contains(old.name.as_str()) || old.template == new.template {
            continue;
        }
        restarted = true;
        let relays = old.replicas.min(new.replicas);
        let secs = old.stop_secs();
        let alone = served
            .iter()
            .filter_map(|name| context.before.groups.get(*name))
            .map(|group| group.replicas)
            .sum::<u32>()
            == 1;
        report
            .add(
                Level::Caution,
                format!("現用のリレー {} が再起動します", old.name),
                if alone {
                    format!("現用はこの 1 台だけです。接続中のクライアントはすべて切れ、最大約 {secs} 秒で止まった後、次が Ready になるまで新しい接続もできません。")
                } else {
                    format!("{relays} 台が 1 台ずつ止まり、接続中のクライアントがそのたびに移ります。1 台につき最大約 {secs} 秒かかります。")
                },
                "イメージの更新なら、relay.groups に新しいグループを足す BG 手順にすると、現用のリレーに触れずに確認できます。",
            )
            .because(template_changes(context, old))
            .documented_in(README_UPDATE);
    }
    if !restarted
        && !served.is_empty()
        && !matches!(context.phase, Phase::Cutover { .. } | Phase::Outage { .. })
    {
        report.pass("現用のリレーは再起動しない");
    }
}

fn affinity(context: &Context, report: &mut Report) {
    let (Some(before), Some(after)) = (&context.before.shared, &context.after.shared) else {
        return;
    };
    // The README asks for the live value, which a chart downgrade can change.
    let live = context
        .live()
        .and_then(|live| live.objects.get("Service", &before.service))
        .map(|service| service["spec"]["sessionAffinity"] == "ClientIP");
    let now = live.unwrap_or(before.client_ip_affinity);
    if now && !after.client_ip_affinity {
        report
            .add(
                Level::Stop,
                "共有アドレスの sessionAffinity がなくなります",
                "GKE のロードバランサーは UDP の接続を追わなくなり、つながっているセッションのパケットが、そのセッションを持たないリレーへ流れます。",
                "sessionAffinity: ClientIP を付けるバージョンのチャートを使います。",
            )
            .because(["sessionAffinity: ClientIP → None".to_owned()])
            .documented_in("moq-wasm chart の templates/relay.yaml");
        return;
    }
    if now || !after.client_ip_affinity {
        return;
    }
    let evidence = ["sessionAffinity: None → ClientIP".to_owned()];
    if matches!(context.phase, Phase::Cutover { .. }) {
        report
            .add(
                Level::Note,
                "共有アドレスの sessionAffinity も変わります",
                "この変更だけなら約 25 秒後に接続が切れますが、旧リレーが先に GOAWAY で移すため、切り替えと同時が正しい順序です。",
                "このまま切り替えと同じ適用で行います。",
            )
            .because(evidence)
            .documented_in(README_UPDATE);
    } else {
        report
            .add(
                Level::Stop,
                "sessionAffinity の変更で、接続中のクライアントが切れます",
                "約 25 秒後に、共有アドレスで接続したセッションの大半が切れます。",
                "この適用では今のチャートのバージョンを使い、チャートの更新は旧リレーを止める手順 2/2 で行います。",
            )
            .because(evidence)
            .documented_in(README_UPDATE);
    }
}

/// How many relays of a group fit on these nodes: one on each, and spread as
/// `minZones` asks.
/// ponytail: relays of the other groups count towards the spread too; that only
/// matters when the zones have an uneven number of nodes.
fn places(group: &RelayGroup, nodes: &[&Node]) -> usize {
    let Some(min_zones) = group.min_zones else {
        return nodes.len();
    };
    let mut zones: BTreeMap<&str, usize> = BTreeMap::new();
    for zone in nodes.iter().filter_map(|node| node.zone.as_deref()) {
        *zones.entry(zone).or_default() += 1;
    }
    let fewest = if (zones.len() as u64) < min_zones {
        0
    } else {
        zones.values().min().copied().unwrap_or(0)
    };
    zones.values().map(|count| (*count).min(fewest + 1)).sum()
}

/// What a node must have to take a relay of this group.
fn conditions(group: &RelayGroup) -> String {
    let zones = group
        .min_zones
        .map(|zones| format!("{zones} ゾーン以上に分散"));
    list_conditions(&group.node_selector, &group.requests, zones)
}

fn list_conditions(
    labels: &BTreeMap<String, String>,
    requests: &Resources,
    more: Option<String>,
) -> String {
    let mut conditions: Vec<String> = labels
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    if *requests != Resources::default() {
        conditions.push(requests.to_string());
    }
    conditions.extend(more);
    if conditions.is_empty() {
        "条件なし".to_owned()
    } else {
        conditions.join("、")
    }
}

/// Each relay needs a node of its own, the relays about to stop included. A
/// relay that restarts gives its node back first, and needs one that fits.
fn nodes(context: &Context, report: &mut Report) {
    struct Need<'a> {
        group: &'a RelayGroup,
        count: usize,
        /// The nodes of its own relays, when they restart.
        own: BTreeSet<&'a str>,
    }
    let restarted: BTreeSet<&str> = context
        .kept()
        .filter(|(old, new)| old.template != new.template)
        .map(|(_, new)| new.name.as_str())
        .collect();
    let mut needs: Vec<Need> = context
        .after
        .running()
        .filter_map(|group| {
            let old = context.before.groups.get(&group.name);
            let restarts = restarted.contains(group.name.as_str());
            let runs = if restarts {
                0
            } else {
                old.map_or(0, |old| old.replicas)
            };
            (group.replicas > runs).then(|| Need {
                group,
                count: (group.replicas - runs) as usize,
                own: if restarts {
                    context.nodes_of(&group.name)
                } else {
                    BTreeSet::new()
                },
            })
        })
        .collect();
    if needs.is_empty() {
        return;
    }
    let Some(live) = context.live() else { return };
    let nodes = match &live.nodes {
        Fetched::Known(nodes) => nodes,
        Fetched::Unavailable(reason) => {
            report
                .add(
                    Level::Unknown,
                    "ノードの空きを確かめていません",
                    "リレーは 1 ノードに 1 台なので、合うノードが足りないと、起動するリレーが Pending になります。",
                    "ノードを見られる人に、空きを確認してもらいます。",
                )
                .because([reason.clone()])
                .documented_in(README_RELAYS);
            return;
        }
    };
    let taken: BTreeSet<&str> = live
        .pods
        .iter()
        .filter(|pod| pod.component.as_deref() == Some("relay") && !pod.finished)
        .filter_map(|pod| pod.node.as_deref())
        .collect();
    let mut free: BTreeSet<&str> = nodes
        .iter()
        .map(|node| node.name.as_str())
        .filter(|name| !taken.contains(name))
        .collect();
    let (mut stranded, mut short) = (Vec::new(), Vec::new());
    let mut can_be_made = false;
    let serving = context.before.serving();
    // The group with the fewest choices picks first.
    needs.sort_by_key(|need| nodes.iter().filter(|node| node.accepts(need.group)).count());
    for Need { group, count, own } in needs {
        let mut fitting: Vec<&Node> = nodes
            .iter()
            .filter(|node| {
                let name = node.name.as_str();
                node.accepts(group) && (own.contains(name) || free.contains(name))
            })
            .collect();
        fitting.sort_by_key(|node| !own.contains(node.name.as_str()));
        let fits = places(group, &fitting);
        if fits < count {
            let line = format!(
                "{}: 必要 {count} ノード、置けるノード {fits}（条件: {}）",
                group.name,
                conditions(group)
            );
            // Fewer than run now: the change itself takes the place away.
            if fits < own.len().min(count) && serving.contains(group.name.as_str()) {
                can_be_made |= makes_nodes(group);
                stranded.push(line);
            } else {
                short.push(line);
            }
        }
        for node in fitting.into_iter().take(count) {
            free.remove(node.name.as_str());
        }
    }
    if stranded.is_empty() && short.is_empty() {
        report.pass("リレーを置けるノードの数が足りている");
    }
    if !stranded.is_empty() {
        let (level, title, action) = if can_be_made {
            (
                Level::Unknown,
                "再起動する現用のリレーを置けるノードが、いまはありません",
                "GKE が条件に合うノードを自動で作れることを確かめます。relay.groups に新しいグループを足す BG 手順なら、現用を止めずに確かめられます。",
            )
        } else {
            (
                Level::Stop,
                "再起動する現用のリレーを、置けるノードがありません",
                "合うノードを先に用意するか、relay.groups に新しいグループを足す BG 手順にします。",
            )
        };
        report
            .add(
                level,
                title,
                "リレーは番号の大きいほうから 1 台ずつ作り直されます。止まった 1 台が Pending のまま戻らず、更新はそこで止まります。現用が 1 台なら、全員がつながらなくなります。",
                action,
            )
            .because(stranded)
            .documented_in(README_RELAYS);
    }
    if !short.is_empty() {
        report
            .add(
                Level::Caution,
                "リレーを置くノードが足りません",
                "リレーは 1 ノードに 1 台です。ノードが自動で増えないと Pending のまま起動しません。",
                "ノードプールの自動スケールの上限を確かめるか、先にノードを増やします。",
            )
            .because(short)
            .documented_in(README_RELAYS);
    }
}

/// GKE makes nodes for a compute class when a Pod asks for one, and what the
/// template tolerates is more than `Node::accepts` knows.
fn makes_nodes(group: &RelayGroup) -> bool {
    group
        .node_selector
        .contains_key("cloud.google.com/compute-class")
        || group.template["spec"]["tolerations"].is_array()
}

/// What a relay needs to come back after its restart, where nobody can tell from
/// here whether it gets it.
fn new_demands(context: &Context, report: &mut Report) {
    let serving = context.before.serving();
    let used: BTreeSet<&str> = context
        .before
        .running()
        .flat_map(RelayGroup::storage_classes)
        .collect();
    let mut demands = Vec::new();
    for (old, new) in context.kept() {
        if !serving.contains(new.name.as_str()) {
            continue;
        }
        if !old.requests.holds(&new.requests) {
            demands.push(format!(
                "{}: 要求が {} → {}",
                new.name, old.requests, new.requests
            ));
        }
        let runs_somewhere = context.live().is_some_and(|live| {
            live.pods
                .iter()
                .any(|pod| pod.ready && pod.image == new.image)
        });
        if old.image != new.image && !runs_somewhere {
            demands.push(format!(
                "{}: まだ動いたことのないイメージ {}",
                new.name, new.image
            ));
        }
        for class in new.storage_classes().difference(&used) {
            demands.push(format!("{}: ディスクの StorageClass {class}", new.name));
        }
    }
    if demands.is_empty() {
        return;
    }
    report
        .add(
            Level::Unknown,
            "再起動した現用のリレーが起動できるかを、確かめきれていません",
            "起動できないと、止まった 1 台が戻らず、更新はそこで止まります。",
            "イメージがレジストリにあること、ノードの残りの容量、StorageClass の名前を確かめます。新しいグループを足す BG 手順なら、現用を止めずに確かめられます。",
        )
        .because(demands)
        .documented_in(README_RELAYS);
}

/// Whether some node takes the Pods of the other services, when what they ask
/// for changes. `nodes` says it for the relays.
fn placement(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let mut lost = Vec::new();
    for change in context.changes {
        if change.component.as_deref() == Some("relay")
            || !matches!(change.effect, Effect::Started | Effect::Restarted)
        {
            continue;
        }
        let asks = |objects: &ManifestSet| {
            let object = objects.get(&change.id.kind, &change.id.name)?;
            let pod = &object["spec"]["template"]["spec"];
            Some((node_selector(pod), requests(pod)))
        };
        let asked = asks(context.input.after);
        if asked == asks(context.input.before) {
            continue;
        }
        let Some((labels, requests)) = asked else {
            continue;
        };
        let taken = matches!(&live.nodes, Fetched::Known(nodes) if nodes.iter().any(|node| node.takes(&labels, &requests)));
        if !taken {
            let conditions = list_conditions(&labels, &requests, None);
            lost.push(format!("{}（条件: {conditions}）", change.id));
        }
    }
    if lost.is_empty() {
        return;
    }
    if let Fetched::Unavailable(reason) = &live.nodes {
        lost.push(reason.clone());
    }
    report
        .add(
            Level::Unknown,
            "置けるノードが見あたらないサービスがあります",
            "合うノードがないと、新しい Pod は Pending のまま起動しません。1 台で動くサービスは、その間止まります。",
            "nodeSelector とリソースの要求を、kubectl get nodes --show-labels と見比べます。GKE がノードを自動で作る場合は、作れる条件かを確かめます。",
        )
        .because(lost)
        .documented_in(KUBERNETES);
}

fn capacity(context: &Context, report: &mut Report) {
    let Phase::Cutover { from, to } = context.phase else {
        return;
    };
    let count = |topology: &Topology, names: &[String]| -> u32 {
        names
            .iter()
            .filter_map(|name| topology.groups.get(name))
            .map(|group| group.replicas)
            .sum()
    };
    let (old, new) = (count(context.before, from), count(context.after, to));
    if new >= old {
        report.pass(format!("切り替え先の台数は減らない（{old} → {new} 台）"));
        return;
    }
    report
        .add(
            Level::Caution,
            "切り替え先のリレーが少なくなります",
            "1 台あたりのクライアントが増えます。",
            "この台数で足りることを、CPU と帯域の実績で確かめます。",
        )
        .because([format!(
            "{} {old} 台 → {} {new} 台",
            from.join("・"),
            to.join("・")
        )]);
}

fn stop_time(context: &Context, report: &mut Report) {
    // A Pod stops by the rules it was started with.
    let stopping = context.before.running().filter(|old| {
        context
            .after
            .groups
            .get(&old.name)
            .is_none_or(|new| new.replicas < old.replicas || new.template != old.template)
    });
    let mut checked = false;
    let mut short = false;
    for group in stopping {
        checked = true;
        if group.stop_secs() > group.grace_secs {
            short = true;
            report
                .add(
                    Level::Caution,
                    format!("{} は、クライアントを移し終える前に強制終了されます", group.name),
                    "残ったクライアントは通知なしに切れ、アイドルタイムアウトまで気づきません。",
                    "RELAY_DRAIN_TIMEOUT_SECS を terminationGracePeriodSeconds より 5 秒以上短くします。",
                )
                .because([format!(
                    "停止に最大 {} 秒必要 / 猶予 {} 秒",
                    group.stop_secs(),
                    group.grace_secs
                )])
                .documented_in(RELAY_SHUTDOWN);
        }
    }
    if checked && !short {
        report.pass("停止の猶予は、クライアントを移す時間より長い");
    }
}

fn image(context: &Context, report: &mut Report) {
    let moving: Vec<String> = context
        .after
        .running()
        .filter(|group| matches!(group.tag(), "master" | "main" | "latest"))
        .map(|group| format!("{}: {}", group.name, group.image))
        .collect();
    if !moving.is_empty() {
        report
            .add(
                Level::Caution,
                "イメージのタグが、中身の変わるタグです",
                "再起動やノードの移動のたびに、違うビルドが動く可能性があります。",
                "本番では image.tag にコミット SHA を指定します。",
            )
            .because(moving)
            .documented_in(README_INSTALL);
    } else if context.after.running().next().is_some() {
        report.pass("リレーのイメージは固定されている");
    }
    if let Phase::Prepare { groups } = context.phase {
        for name in groups {
            let Some(new) = context.after.groups.get(name) else {
                continue;
            };
            if let Some(old) = context.before.running().find(|old| old.image == new.image) {
                report
                    .add(
                        Level::Caution,
                        format!("新しい {name} のイメージが、今の {} と同じです", old.name),
                        "切り替えてもリレーのバージョンは変わりません。",
                        format!(
                            "更新が目的なら、relay.groups.{name}.image.tag を新しいタグにします。"
                        ),
                    )
                    .because([new.image.clone()])
                    .documented_in(README_UPDATE);
            }
        }
    }
}

fn image_name(context: &Context, report: &mut Report) {
    let allowed = |image: &str| {
        !image.is_empty()
            && image
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._:/@-".contains(c))
            && image_tag(image).starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut wrong = Vec::new();
    for (id, object) in context.input.after.iter() {
        let pod = [
            "/spec/template/spec",
            "/spec/jobTemplate/spec/template/spec",
        ]
        .iter()
        .find_map(|path| object.pointer(path));
        let Some(pod) = pod else { continue };
        for container in ["initContainers", "containers"]
            .iter()
            .filter_map(|list| pod[list].as_array())
            .flatten()
        {
            let image = container["image"].as_str().unwrap_or_default();
            if !allowed(image) {
                wrong.push(format!("{id}: {image}"));
            }
        }
    }
    if wrong.is_empty() {
        return;
    }
    report
        .add(
            Level::Stop,
            "イメージの名前が正しくありません",
            "Pod は InvalidImageName になり、起動しません。",
            "values の tag を引用符で囲みます（例: tag: \"1234567\"）。数字だけのタグや 12e4567 のようなタグは、囲まないと数値として読まれ、別の文字に変わります。",
        )
        .because(wrong)
        .documented_in(KUBERNETES);
}

fn sessions(context: &Context, report: &mut Report) {
    if !context.phase.moves_clients() {
        return;
    }
    let Some(live) = context.live() else { return };
    let served = context.before.serving();
    let reason = match &live.sessions {
        Fetched::Unavailable(reason) => Some(reason.clone()),
        Fetched::Known(_) => None,
    };
    let counts: Option<Vec<(&str, u64)>> = served
        .iter()
        .map(|group| Some((*group, live.group_sessions(group)?)))
        .collect();
    let advice = "クライアントの少ない時間に適用します。";
    let effect = if context.targets().is_empty() {
        "リレーが止まるたびに、そのリレーのセッションが移るか、切れます。"
    } else {
        "切り替え後の約 10 秒は、共有アドレスへの新しい接続に数秒かかるか、失敗します。"
    };
    match counts {
        Some(counts) => {
            let total: u64 = counts.iter().map(|(_, count)| count).sum();
            report
                .add(
                    Level::Note,
                    format!("いま {total} セッションがつながっています"),
                    effect,
                    advice,
                )
                .because(
                    counts
                        .iter()
                        .map(|(group, count)| format!("{group}: {count} セッション")),
                )
                .documented_in(README_UPDATE);
        }
        None => {
            report
                .add(
                    Level::Unknown,
                    "接続中のセッション数が分かりません",
                    format!("影響を受けるクライアントの数を示せません。{effect}"),
                    advice,
                )
                .because([reason
                    .unwrap_or_else(|| "一部のリレーが Redis に登録されていません".to_owned())])
                .documented_in(README_UPDATE);
        }
    }
}

/// What operators notice when a service other than the relays restarts.
const SERVICES: &[(&str, Level, &str)] = &[
    (
        "vts",
        Level::Caution,
        "認証が止まる間、リレーへの新しい接続は失敗します。接続中のセッションは続きます。",
    ),
    (
        "redis",
        Level::Caution,
        "リレー間の経路情報が消え、リレーが登録し直すまで約 5 秒、別のリレーの配信を新しく視聴できません。",
    ),
    (
        "ingest-gateway",
        Level::Caution,
        "取り込み中の RTMP・RTMPS・SRT の配信がすべて切れます。配信側の再接続が必要です。",
    ),
    (
        "bot-dispatcher",
        Level::Note,
        "再起動の間、ボットと録画を開始できません。動作中のボットは続きます。",
    ),
    (
        "recorder",
        Level::Note,
        "再生中の録画が切れることがあります。録画中の Job は続きます。",
    ),
    (
        "temporary-apps",
        Level::Note,
        "再起動の間、一時アプリのトークンを発行できません。",
    ),
    (
        "observability",
        Level::Note,
        "統計の表示が一時的に止まります。",
    ),
    (
        "otel-collector",
        Level::Note,
        "再起動の間のログとトレースが欠けることがあります。",
    ),
    (
        "clickhouse",
        Level::Note,
        "統計とログの保存と表示が一時的に止まります。",
    ),
    (
        "hyperdx",
        Level::Note,
        "ログの検索画面が一時的に止まります。",
    ),
    (
        "hyperdx-mongo",
        Level::Note,
        "ログの検索画面が一時的に止まります。",
    ),
    ("qdrant", Level::Note, "録画の検索が一時的に止まります。"),
];

fn services(context: &Context, report: &mut Report) {
    for change in context.changes {
        let Some(component) = change.component.as_deref().filter(|name| *name != "relay") else {
            continue;
        };
        let stops = match change.effect {
            Effect::Stopped => true,
            Effect::Restarted => false,
            _ => continue,
        };
        let known = SERVICES.iter().find(|(name, ..)| *name == component);
        // Redis comes and goes with the number of relays; the redis rule says so.
        if stops && component == "redis" {
            continue;
        }
        let (level, impact) = known.map_or(
            (
                Level::Caution,
                "影響は登録されていません。サービスの担当者に確認します。",
            ),
            |(_, level, impact)| (*level, *impact),
        );
        let evidence = change
            .fields
            .iter()
            .filter(|field| field.path.starts_with("spec.template"))
            .map(|field| {
                format!(
                    "{}: {} → {}",
                    field
                        .path
                        .trim_start_matches("spec.template.spec.")
                        .trim_start_matches("spec.template."),
                    field.before.as_deref().unwrap_or("なし"),
                    field.after.as_deref().unwrap_or("なし")
                )
            });
        if stops {
            report
                .add(
                    Level::Caution,
                    format!("{component} がなくなります"),
                    "このサービスは変更後に動きません。",
                    "使っている人がいないことを確かめます。",
                )
                .because([change.id.to_string()]);
        } else {
            report
                .add(
                    level,
                    format!("{component} が再起動します"),
                    impact,
                    "影響を受ける人に知らせてから適用します。",
                )
                .because(evidence);
        }
    }
}

/// The Secrets the Pods cannot start without, each with who needs it.
pub(crate) fn needed_secrets(after: &ManifestSet) -> BTreeMap<String, BTreeSet<&ObjectId>> {
    let mut needed: BTreeMap<String, BTreeSet<&ObjectId>> = BTreeMap::new();
    for (id, object) in after.iter() {
        if object.pointer("/spec/replicas") == Some(&0.into()) {
            continue;
        }
        let pod = &object["spec"]["template"]["spec"];
        let list = |value: &Value, name: &str| value[name].as_array().cloned().unwrap_or_default();
        let volumes = list(pod, "volumes");
        let containers: Vec<Value> = ["initContainers", "containers"]
            .iter()
            .flat_map(|name| list(pod, name))
            .collect();
        let mounted = volumes
            .iter()
            .map(|volume| (&volume["secret"], "secretName"));
        let projected: Vec<Value> = volumes
            .iter()
            .flat_map(|volume| list(&volume["projected"], "sources"))
            .collect();
        let projected = projected.iter().map(|source| (&source["secret"], "name"));
        let variables: Vec<Value> = containers
            .iter()
            .flat_map(|container| list(container, "env"))
            .collect();
        let variables = variables
            .iter()
            .map(|variable| (&variable["valueFrom"]["secretKeyRef"], "name"));
        let whole: Vec<Value> = containers
            .iter()
            .flat_map(|container| list(container, "envFrom"))
            .collect();
        let whole = whole.iter().map(|source| (&source["secretRef"], "name"));
        for (reference, name) in mounted.chain(projected).chain(variables).chain(whole) {
            // An empty value in the chart leaves an empty name.
            let name = reference[name].as_str().unwrap_or_default();
            if reference.is_object()
                && reference["optional"] != true
                && after.get("Secret", name).is_none()
            {
                needed.entry(name.to_owned()).or_default().insert(id);
            }
        }
    }
    needed
}

fn missing_secrets(context: &Context, report: &mut Report) {
    let needed = needed_secrets(context.input.after);
    if needed.is_empty() {
        return;
    }
    let show = |(name, users): (&String, &BTreeSet<&ObjectId>)| {
        let users: Vec<String> = users.iter().map(ToString::to_string).collect();
        match name.as_str() {
            "" => format!("名前が空の Secret（使うもの: {}）", users.join("・")),
            name => format!("Secret/{name}（使うもの: {}）", users.join("・")),
        }
    };
    match context.input.secrets {
        Fetched::Known(existing) => {
            let missing: Vec<String> = needed
                .iter()
                .filter(|(name, _)| !existing.contains(*name))
                .map(show)
                .collect();
            if missing.is_empty() {
                report.pass("必要な Secret はすべてクラスタにある");
                return;
            }
            report
                .add(
                    Level::Stop,
                    "必要な Secret がクラスタにありません",
                    "Pod が起動できません。1 台ずつ入れ替わるリレーは、最初の 1 台が止まったまま進まなくなります。",
                    "先に Secret を作るか、values の名前を直します。",
                )
                .because(missing)
                .documented_in(KUBERNETES);
        }
        Fetched::Unavailable(reason) => {
            report
                .add(
                    Level::Unknown,
                    "必要な Secret があるかを確かめていません",
                    "ない場合、Pod が起動できません。",
                    "kubectl get secrets で、名前があることを確かめます。",
                )
                .because(needed.iter().map(show))
                .because([reason.clone()]);
        }
    }
}

/// What no other rule looks at must not pass as harmless.
fn unexplained(context: &Context, report: &mut Report) {
    let mut unknown = Vec::new();
    for change in context.changes {
        // Rejected as a whole, which `rejected-update` says.
        if change.effect == Effect::Rejected {
            continue;
        }
        if change.fields.is_empty() && change.effect == Effect::Unexplained {
            let verb = if change.action == Action::Delete {
                "削除"
            } else {
                "作成"
            };
            unknown.push(format!("{} を{verb}", change.id));
        }
        unknown.extend(
            change
                .fields
                .iter()
                .filter(|field| !is_explained(&change.id.kind, &field.path))
                .map(|field| evidence(&change.id.to_string(), field)),
        );
    }
    if unknown.is_empty() {
        if !context.changes.is_empty() {
            report.pass("すべての変更の影響が分かっている");
        }
        return;
    }
    report
        .add(
            Level::Unknown,
            "Cutover が影響を知らない変更があります",
            "止まるもの、つながらなくなるものがあるかどうかを判断できません。",
            "それぞれの公式ドキュメントで、動いているものへの影響を確かめます。",
        )
        .because(unknown);
}
