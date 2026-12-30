//! The checks that hold for any chart. Each one is a function in `RULES` and
//! rests on something Kubernetes or Helm defines.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{Input, Level, Report, moq_wasm};
use crate::{
    diff::{
        Action, Effect, FieldChange, LOAD_BALANCER_KINDS, ObjectChange, SOURCE_RANGES, is_explained,
    },
    live::{Fetched, LiveState, Node, Pod, Resources, in_short},
    object::{ManifestSet, ObjectId},
    phase::{Phase, is_replaced, list},
    topology::{Labels, Port, Rollout, Service, Topology, Workload, image_tag, leads},
};

const KUBERNETES: &str = "Kubernetes API の仕様";
const DEPLOYMENTS: &str = "Kubernetes ドキュメント「Deployments」";

pub(super) struct Context<'a> {
    pub input: &'a Input<'a>,
    pub before: &'a Topology,
    pub after: &'a Topology,
    pub changes: &'a [ObjectChange],
    pub phase: &'a Phase,
}

pub(super) type Rule = fn(&Context, &mut Report);

const RULES: &[(&str, Rule)] = &[
    ("live", live_is_readable),
    ("stale-plan", stale_plan),
    ("release-status", release_status),
    ("drift", drift),
    ("health", health),
    ("rejected-update", rejected_update),
    ("data-loss", data_loss),
    ("entry", entry),
    ("entry-gap", entry_gap),
    ("addresses", addresses),
    ("early-connections", early_connections),
    ("target-ready", target_ready),
    ("replace", replace),
    ("stop", stop),
    ("readiness", readiness),
    ("stale-settings", stale_settings),
    ("nodes", nodes),
    ("new-demands", new_demands),
    ("placement", placement),
    ("capacity", capacity),
    ("autoscaler", autoscaler),
    ("image", image),
    ("image-name", image_name),
    ("load", load),
    ("hooks", hooks),
    ("missing-secrets", missing_secrets),
    ("unexplained", unexplained),
];

pub(super) fn run(context: &Context) -> Report {
    let mut report = Report::default();
    for (name, rule) in RULES.iter().chain(moq_wasm::rules(context)) {
        report.run(name, |report| rule(context, report));
    }
    report
}

impl Context<'_> {
    pub fn live(&self) -> Option<&LiveState> {
        self.input.live.known()
    }

    /// The workloads an address turns to.
    pub fn targets(&self) -> Vec<&Workload> {
        match self.phase {
            Phase::Cutover { to, .. } | Phase::Switch { to, .. } => to
                .iter()
                .filter_map(|id| self.after.workloads.get(id))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Workloads that run before and after.
    pub fn kept(&self) -> impl Iterator<Item = (&Workload, &Workload)> {
        self.before
            .running()
            .filter_map(|old| Some((old, self.after.workloads.get(&old.id)?)))
            .filter(|(_, new)| new.replicas > 0)
    }

    /// Those of them that get new Pods.
    pub fn replaced(&self) -> impl Iterator<Item = (&Workload, &Workload)> {
        self.kept().filter(|(old, new)| is_replaced(old, new))
    }

    fn started(&self) -> impl Iterator<Item = &Workload> {
        self.after.running().filter(|new| {
            self.before
                .workloads
                .get(&new.id)
                .is_none_or(|old| old.replicas == 0)
        })
    }

    /// The running workloads whose settings name `id`.
    fn callers(&self, id: &ObjectId) -> BTreeSet<&str> {
        self.before
            .calls
            .iter()
            .filter(|(from, service)| {
                from != id
                    && self
                        .before
                        .services
                        .get(service)
                        .is_some_and(|service| service.targets.contains(id))
                    && self
                        .after
                        .workloads
                        .get(from)
                        .is_some_and(|caller| caller.replicas > 0)
            })
            .map(|(from, _)| from.name.as_str())
            .collect()
    }
}

pub(super) fn join<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join("・")
}

fn live_is_readable(context: &Context, report: &mut Report) {
    match context.input.live {
        Fetched::Known(_) => {}
        Fetched::Unavailable(reason) => {
            report
                .add(
                    Level::Unknown,
                    "クラスタの現状を読めていません",
                    "Pod が動いているか、ノードに空きがあるかを確かめていません。",
                    "クラスタに接続して確認し直します。つながらない場合は bicuspid doctor で原因を調べます。",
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

/// The workloads whose number of Pods an autoscaler decides, with its limits.
pub(crate) fn autoscaled(objects: &ManifestSet) -> BTreeMap<ObjectId, (u64, u64)> {
    objects
        .of_kind("HorizontalPodAutoscaler")
        .filter_map(|(_, scaler)| {
            let spec = &scaler["spec"];
            let target = &spec["scaleTargetRef"];
            Some((
                ObjectId::new(target["kind"].as_str()?, target["name"].as_str()?),
                (
                    spec["minReplicas"].as_u64().unwrap_or(1),
                    spec["maxReplicas"].as_u64()?,
                ),
            ))
        })
        .collect()
}

/// Someone changed the cluster without Helm, and the upgrade may undo it.
fn drift(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let scaled = autoscaled(context.input.before);
    let mut differences = Vec::new();
    for (id, recorded) in context.input.before.iter() {
        let pointers: &[(&str, &str)] = match id.kind.as_str() {
            "StatefulSet" | "Deployment" => &[("台数", "/spec/replicas")],
            "DaemonSet" => &[],
            "Service" => &[
                ("行き先", "/spec/selector"),
                ("sessionAffinity", "/spec/sessionAffinity"),
            ],
            _ => continue,
        };
        let Some(actual) = live.objects.get(&id.kind, &id.name) else {
            differences.push(format!("{id}: クラスタにありません"));
            continue;
        };
        let images = |object: &Value| -> BTreeMap<String, String> {
            ["initContainers", "containers"]
                .iter()
                .filter_map(|list| object["spec"]["template"]["spec"][list].as_array())
                .flatten()
                .filter_map(|one| {
                    Some((
                        one["name"].as_str()?.to_owned(),
                        one["image"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        };
        let runs = images(actual);
        for (name, image) in images(recorded) {
            // One that the cluster adds by itself, such as a proxy, is not in the record.
            let now = runs.get(&name).map_or("なし", String::as_str);
            if now != image {
                differences.push(format!(
                    "{id} のイメージ（{name}）: Helm の記録 {image} / 実際 {now}"
                ));
            }
        }
        for (label, pointer) in pointers {
            let (old, new) = (recorded.pointer(pointer), actual.pointer(pointer));
            // The API server fills in what the chart leaves out.
            let defaulted = old.is_none() && matches!(new.and_then(Value::as_str), Some("None"));
            let counted = *label == "台数" && (old.is_none() || scaled.contains_key(id));
            if old != new && !defaulted && !counted {
                differences.push(format!(
                    "{id} の{label}: Helm の記録 {} / 実際 {}",
                    show(old),
                    show(new)
                ));
            }
        }
    }
    if differences.is_empty() {
        report.pass("台数、イメージ、Service の行き先は Helm の記録どおり");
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
        Some(Value::Object(map)) => map
            .iter()
            .map(|(key, value)| format!("{key}={}", show(Some(value))))
            .collect::<Vec<_>>()
            .join(","),
        Some(other) => other.to_string(),
    }
}

/// What is broken before the change starts looks like its fault afterwards.
fn health(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let mut wrong = Vec::new();
    for workload in context.before.running() {
        let pods: Vec<&Pod> = live
            .pods_of(&workload.id)
            .filter(|pod| !pod.terminating)
            .collect();
        let ready = pods.iter().filter(|pod| pod.ready).count();
        let wanted = workload.replicas as usize;
        if ready < wanted {
            let reason = pods
                .iter()
                .find_map(|pod| Some(format!("（{}）", in_short(pod.problem.as_ref()?))));
            wrong.push(format!(
                "{}: {wanted} 台のうち {ready} 台が Ready{}",
                workload.name(),
                reason.unwrap_or_default()
            ));
        } else if pods.iter().any(|pod| pod.is_current == Some(false)) {
            wrong.push(format!(
                "{}: 前の変更での入れ替えが終わっていない",
                workload.name()
            ));
        }
    }
    if wrong.is_empty() {
        report.pass("いま動いているはずの Pod は、すべて Ready");
        return;
    }
    report
        .add(
            Level::Caution,
            "変更の前から、そろっていない Pod があります",
            "このまま適用すると、この変更で起きたことと見分けがつかなくなります。",
            "先に原因を調べて直すか、この変更で直るものだと確かめてから適用します。",
        )
        .because(wrong);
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
            "その項目を元に戻すか、別の名前で作ってから切り替えます。",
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

/// Where the addresses lead afterwards.
fn entry(context: &Context, report: &mut Report) {
    let show = |ids: &BTreeSet<&ObjectId>| match list(ids.iter().copied()) {
        none if none.is_empty() => "なし".to_owned(),
        names => names,
    };
    let mut moved = Vec::new();
    let mut broken = singles(context);
    for (door, old, new) in leads(context.before, context.after) {
        let line = format!("{door}: {} → {}", show(&old), show(&new));
        if old.is_empty() || old == new {
            continue;
        }
        if new.is_empty() {
            // One behind an Ingress may have an address of its own as well.
            let service = context.before.services.get(&door.id.name);
            let is_entry = context.before.entry(&door.id).is_some()
                || door.id.kind == "Service"
                    && service.is_some_and(|service| service.kind == "LoadBalancer");
            broken.push((is_entry, door.id, line));
        } else {
            moved.push(line);
        }
    }
    // What an entry leads through breaks with it, and is no second problem.
    let through: BTreeSet<ObjectId> = broken
        .iter()
        .filter(|(is_entry, ..)| *is_entry)
        .filter_map(|(_, id, _)| context.before.entry(id))
        .flat_map(|entry| &entry.services)
        .map(|name| ObjectId::new("Service", name.as_str()))
        .collect();
    let (cut, lost): (Vec<_>, Vec<_>) = broken
        .into_iter()
        .map(|(is_entry, id, line)| (is_entry || through.contains(&id), id, line))
        .partition(|(is_cut, ..)| *is_cut);
    let split = |broken: Vec<(bool, ObjectId, String)>| -> (BTreeSet<ObjectId>, Vec<String>) {
        broken.into_iter().map(|(_, id, line)| (id, line)).unzip()
    };
    let ((cut_ids, cut), (lost_ids, lost)) = (split(cut), split(lost));
    if !cut.is_empty() || matches!(context.phase, Phase::Outage { .. }) {
        report
            .add(
                Level::Stop,
                "入口の先に、動く Pod がなくなります",
                "その入口への新しい接続は、すべて失敗します。",
                "入口の行き先を、動いているものとその Pod にあるポートに向けるか、止めるものの台数を戻します。",
            )
            .because(cut)
            .because(unnamed(context, &cut_ids))
            .documented_in(KUBERNETES);
    } else if !context.after.serving().is_empty() {
        report.pass("外からの接続を受ける Pod がある");
    }
    if !lost.is_empty() {
        report
            .add(
                Level::Caution,
                "内側の呼び出し先に、動く Pod がなくなります",
                "この Service を呼び出しているものは、つながらなくなります。",
                "呼び出しているものがないことを確かめます。",
            )
            .because(lost)
            .because(unnamed(context, &lost_ids))
            .documented_in(KUBERNETES);
    }
    let known = context.before.doors();
    let mut dead = context.after.dead_ends();
    dead.retain(|door| {
        !known.contains_key(door) && !cut_ids.contains(&door.id) && !lost_ids.contains(&door.id)
    });
    if !dead.is_empty() {
        report
            .add(
                Level::Caution,
                "新しい入口の先が、この変更の中に見当たりません",
                "別に作られる Pod や Service がなければ、接続はすべて失敗します。",
                "selector、ポートの名前、Service の名前が、行き先と合っていることを確かめます。",
            )
            .because(dead.iter().map(ToString::to_string))
            .because(unnamed(
                context,
                &dead.into_iter().map(|door| door.id).collect(),
            ))
            .documented_in(KUBERNETES);
    }
    match context.phase {
        Phase::Cutover { from, .. } => {
            let hands_over = from.iter().all(|id| {
                let workload = context.before.workloads.get(id);
                workload.is_some_and(moq_wasm::hands_over)
            });
            if hands_over {
                report.pass("入口の切り替えと前の側の停止が、同じ適用に入っている");
            } else {
                report
                    .add(
                        Level::Caution,
                        "入口の切り替えと同時に、前の側が止まります",
                        "前の側につながっている接続は切れます。切り替えが行き渡る前に Pod が止まると、新しい接続も一時的に失敗します。すぐには戻せません。",
                        "先に入口だけを切り替え、前の側の接続が減ってから、別の適用で止めます。",
                    )
                    .because(moved);
            }
        }
        Phase::Switch { from, .. } => report.pass(format!(
            "前の側の {} は動いたままなので、入口を戻せる",
            list(from)
        )),
        _ => {}
    }
}

/// The Services that are no way to several Pods at once, and lead nowhere
/// afterwards although their Pods run: whether that cuts off clients outside,
/// and what to say about it.
fn singles(context: &Context) -> Vec<(bool, ObjectId, String)> {
    let services = context.after.services.values();
    let singles = services.filter(|service| service.pod.is_some() || service.is_headless);
    singles
        .filter_map(|new| {
            let old = context.before.services.get(&new.name)?;
            let led = context.kept().any(|(before, _)| old.selects(before));
            let leads = context.kept().any(|(_, after)| new.selects(after));
            // The names of a headless Service need no port.
            let was_dead = !old.is_headless && old.has_dead_port();
            let is_dead = !leads || !new.is_headless && new.has_dead_port();
            (led && !was_dead && is_dead).then(|| {
                let id = ObjectId::new("Service", new.name.as_str());
                let line = format!("{id}: 合う Pod がなくなります");
                (new.is_outside(), id, line)
            })
        })
        .collect()
}

/// The ports of the Services among `ids`, or behind them, that ask for a name
/// their Pods do not have.
fn unnamed(context: &Context, ids: &BTreeSet<ObjectId>) -> Vec<String> {
    let is_meant = |name: &String| {
        ids.iter().any(|id| match context.after.entry(id) {
            Some(entry) => entry.services.contains(name),
            None => id.name == *name,
        })
    };
    let missing = ids
        .iter()
        .filter_map(|id| context.after.entry(id))
        .flat_map(|entry| &entry.services)
        .filter(|name| !context.after.services.contains_key(*name))
        .map(|name| format!("Service/{name} は、この変更の中にありません"));
    let services = context.after.services.values();
    let services = services.filter(|service| is_meant(&service.name));
    let asked = services.flat_map(|service| {
        let ports = service.ports.iter();
        ports.map(move |port| (service, port))
    });
    let unnamed = asked
        .filter(|(_, port)| port.to.parse::<u64>().is_err())
        .filter_map(|(service, port)| {
            let behind = context.after.running();
            let lacking: Vec<&str> = behind
                .filter(|workload| service.selects(workload) && workload.port(port).is_none())
                .map(Workload::name)
                .collect();
            (!lacking.is_empty()).then(|| {
                format!(
                    "Service/{} の targetPort {}: {} に、この名前のポートがありません",
                    service.name,
                    port.to,
                    join(lacking)
                )
            })
        });
    missing.chain(unnamed).collect()
}

/// A Service turns at once, and the Pods that fit it only come one by one.
fn entry_gap(context: &Context, report: &mut Report) {
    let outside: BTreeSet<&String> = context
        .before
        .entries
        .iter()
        .flat_map(|entry| &entry.services)
        .collect();
    let (mut cut, mut lost, mut doubtful) = (Vec::new(), Vec::new(), Vec::new());
    for (name, new) in &context.after.services {
        let Some(old) = context.before.services.get(name) else {
            continue;
        };
        // Nobody uses a port that is new.
        let is_used = |port: &&Port| {
            old.ports.iter().any(|before| before.is_same(port))
                || old.ports.len() == 1 && new.ports.len() == 1
        };
        for port in new
            .ports
            .iter()
            .filter(is_used)
            .filter(|_| !new.is_headless)
        {
            let kept: Vec<(&Workload, &Workload)> = context
                .kept()
                .filter(|(before, _)| old.leads_to(&before.id) && port.leads_to(&before.id))
                .collect();
            let listens = |workload: &Workload| listens(old, port, workload);
            let fits = |before: &Workload| new.selects(before) && listens(before);
            if kept.is_empty() || kept.iter().any(|(before, _)| fits(before)) {
                continue;
            }
            let pods = list(kept.iter().map(|(before, _)| &before.id));
            let line = |what: &str| format!("Service/{name}:{} → {pods}: {what}", port.number);
            if !kept.iter().any(|(_, after)| listens(after)) {
                doubtful.push(line(&format!("Pod のポートに {} がありません", port.to)));
                continue;
            }
            let line = line(if kept.iter().any(|(before, _)| new.selects(before)) {
                "いまの Pod に、このポートがありません"
            } else {
                "いまの Pod に、このラベルがありません"
            });
            if outside.contains(name) || new.is_outside() {
                cut.push(line);
            } else {
                lost.push(line);
            }
        }
    }
    let advice = "先に Pod だけを変え、全台が Ready になってから、別の適用で Service を変えます。";
    if !cut.is_empty() {
        report
            .add(
                Level::Stop,
                "入口が、いまの Pod をすぐに外します",
                "Service は適用した時点で変わり、合う Pod はまだ起動していません。新しい Pod が Ready になるまで、新しい接続はすべて失敗します。",
                advice,
            )
            .because(cut)
            .documented_in(KUBERNETES);
    }
    if !lost.is_empty() {
        report
            .add(
                Level::Caution,
                "内側の呼び出し先が、いまの Pod をすぐに外します",
                "Service は適用した時点で変わり、合う Pod はまだ起動していません。新しい Pod が Ready になるまで、呼び出しは失敗します。",
                advice,
            )
            .because(lost)
            .documented_in(KUBERNETES);
    }
    if !doubtful.is_empty() {
        report
            .add(
                Level::Caution,
                "Service の先のポートが、Pod の設定に見当たりません",
                "Pod がこのポートで待ち受けていなければ、接続はすべて失敗します。",
                "プログラムが待ち受けるポートを確かめ、containerPort にも書きます。",
            )
            .because(doubtful)
            .documented_in(KUBERNETES);
    }
}

/// Whether a Pod has the port, as far as its settings tell. One asked for by
/// number may be there without being listed.
fn listens(old: &Service, port: &Port, workload: &Workload) -> bool {
    let is_new = old.ports.iter().all(|before| before.to != port.to);
    workload
        .port(port)
        .is_some_and(|number| !is_new || workload.lists_port(number))
}

/// Clients and DNS know the addresses and ports of the entries.
fn addresses(context: &Context, report: &mut Report) {
    let serving = context.before.serving();
    let entries: BTreeSet<&str> = context
        .before
        .entries
        .iter()
        .flat_map(|entry| std::iter::once(&entry.id.name).chain(&entry.services))
        .map(String::as_str)
        .collect();
    let (mut used, mut rebuilt) = (Vec::new(), Vec::new());
    // With another way to do it, there is no reason to cut anybody off.
    let mut can_wait = false;
    for change in context.changes.iter().filter(|change| {
        matches!(change.id.kind.as_str(), "Service" | "Ingress")
            && matches!(change.action, Action::Update | Action::Delete)
    }) {
        let name = &change.id.name;
        let service = context
            .before
            .services
            .get(name)
            .filter(|_| change.id.kind == "Service");
        let is_own = service.is_some_and(|service| service.pod.is_some() && service.is_outside());
        let is_entry = entries.contains(name.as_str())
            || is_own
                && service
                    .is_some_and(|service| service.targets.iter().any(|id| serving.contains(id)));
        let hands_over = service.is_some_and(|service| {
            service.targets.iter().any(|id| {
                let workload = context.before.workloads.get(id);
                workload.is_some_and(moq_wasm::hands_over)
            })
        });
        if change.effect == Effect::Closed {
            // What stood behind it goes as well, and `stop` says that.
            let goes_too = service.is_some_and(|service| {
                !service.targets.is_empty()
                    && service.targets.iter().all(|id| {
                        let workload = context.after.workloads.get(id);
                        workload.is_none_or(|workload| workload.replicas == 0)
                    })
            });
            let line = format!("{} を削除", change.id);
            if is_entry && !goes_too {
                can_wait |= hands_over;
                used.push(line);
            } else if !goes_too && !is_own {
                report
                    .add(
                        Level::Caution,
                        format!("{name} の入口がなくなります"),
                        "このアドレスを使っているものは、つながらなくなります。",
                        "使っているものがないことを確かめます。",
                    )
                    .because([line]);
            }
            continue;
        }
        let known: Vec<String> = context.live().map_or_else(Vec::new, |live| {
            let ips = live.addresses(&change.id);
            ips.iter().map(ToString::to_string).collect()
        });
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
        let line = |field: &FieldChange| evidence(&change.id.to_string(), field);
        let moved: Vec<String> = rest
            .iter()
            .filter(|field| {
                // Writing down the address it already has moves nothing.
                let kept = field.path == "spec.loadBalancerIP"
                    && field.after.as_ref().is_some_and(|ip| known.contains(ip));
                // `entry` and `affinity` say what these do.
                let is_way = field.path.starts_with("spec.ports")
                    && [".targetPort", ".name"]
                        .iter()
                        .any(|end| field.path.ends_with(end));
                let elsewhere = !is_own
                    && (field.path.starts_with("spec.selector")
                        || field.path == "spec.sessionAffinity"
                        || is_way
                        || field.path.contains(".backend.")
                        || field.path.starts_with("spec.defaultBackend"));
                // One more port takes nothing away.
                let is_more = field.path.starts_with("spec.ports") && field.before.is_none();
                field.path.starts_with("spec.")
                    && is_explained(&change.id.kind, &field.path)
                    && !kept
                    && !elsewhere
                    && !is_more
            })
            .map(|field| line(field))
            .collect();
        let kinds: Vec<String> = rest
            .iter()
            .filter(|field| LOAD_BALANCER_KINDS.contains(&field.path.as_str()))
            .map(|field| line(field))
            .collect();
        if is_entry {
            can_wait |= hands_over && !(moved.is_empty() && kinds.is_empty());
            used.extend(moved);
            rebuilt.extend(kinds);
        } else if !(moved.is_empty() && kinds.is_empty()) {
            report
                .add(
                    Level::Caution,
                    format!("{name} のつなぎ先が変わります"),
                    "前のアドレスやポートを使っているものは、つながらなくなります。",
                    "使っている側の設定と DNS も、一緒に変わることを確かめます。",
                )
                .because(moved)
                .because(kinds);
        }
    }
    let level = if can_wait {
        Level::Stop
    } else {
        Level::Caution
    };
    if !rebuilt.is_empty() {
        report
            .add(
                level,
                "接続を受けている入口の、ロードバランサーの種類が変わります",
                "作り直しになり、いまのアドレスは使えなくなることがあります。Internal にすると、インターネットから届かなくなります。",
                "新しい種類の入口を別に足し、つなぐ側を移してから、前の入口を消します。",
            )
            .because(rebuilt)
            .documented_in(KUBERNETES);
    }
    if !used.is_empty() {
        report
            .add(
                level,
                "接続を受けている入口のアドレスやポートが変わります",
                "いまのアドレスとポートを使っている相手は、つながらなくなります。DNS は前のアドレスを指したままです。",
                "新しいアドレスの入口を別に足し、つなぐ側と DNS を移してから、前の入口を消します。",
            )
            .because(used)
            .documented_in(KUBERNETES);
    }
}

pub(super) fn evidence(target: &str, field: &FieldChange) -> String {
    format!(
        "{target}: {} {} → {}",
        field.path,
        field.before.as_deref().unwrap_or("なし"),
        field.after.as_deref().unwrap_or("なし")
    )
}

/// Whether what is new can be looked at before anybody uses it.
fn early_connections(context: &Context, report: &mut Report) {
    match context.phase {
        Phase::Prepare { workloads } => report.pass(format!(
            "{} は、入口を切り替えるまで接続を受けない",
            list(workloads)
        )),
        Phase::Expand { workloads } => {
            // A program of its own is not another version of one that runs.
            let joins: Vec<String> = context
                .after
                .doors()
                .into_iter()
                .filter(|(_, targets)| targets.len() > 1)
                .filter(|(door, targets)| {
                    door.id.kind == "Service" && workloads.iter().any(|id| targets.contains(id))
                })
                .map(|(door, targets)| format!("{door} → {}", list(targets)))
                .collect();
            if joins.is_empty() {
                return;
            }
            report
                .add(
                    Level::Caution,
                    "新しい Pod が、確かめる前に接続を受けます",
                    "入口が両方を指しているため、Ready になるとすぐに新しい接続が届きます。",
                    "先に確かめたいなら、入口の selector を今の側だけに絞ってから追加します。",
                )
                .because(joins);
        }
        _ => {}
    }
}

fn target_ready(context: &Context, report: &mut Report) {
    for target in context.targets() {
        let name = target.name();
        let old = context.before.workloads.get(&target.id);
        let Some(old) = old.filter(|old| old.replicas > 0) else {
            report
                .add(
                    Level::Stop,
                    format!("切り替え先の {name} がまだ動いていません"),
                    "Pod の起動と入口の切り替えが同時に始まり、起動するまで新しい接続の行き先がありません。",
                    format!("先に {name} を起動するだけの適用を行い、全台が Ready になるのを待ちます。"),
                )
                .because([format!("変更前の {name}: 0 台")]);
            continue;
        };
        if old.template != target.template {
            report
                .add(
                    Level::Stop,
                    format!("切り替えと同時に {name} 自体も変わります"),
                    format!("{name} の Pod が入れ替わるので、確かめたものとは違うものに切り替わります。移った接続も、もう一度切れます。"),
                    format!("{name} の変更を先に単独で適用し、全台が Ready になってから切り替えます。"),
                )
                .because(template_changes(context, &old.id));
        }
        let Some(live) = context.live() else { continue };
        let ready = live
            .pods_of(&old.id)
            .filter(|pod| pod.ready && !pod.terminating && pod.is_up_to_date(old))
            .count();
        if ready < old.replicas as usize {
            report
                .add(
                    Level::Stop,
                    format!("切り替え先の {name} が全台 Ready ではありません"),
                    "少ない Pod にすべての接続が集まるか、行き先がなくなります。",
                    "全台が Ready になるまで待ち、確認し直します。",
                )
                .because([format!("Ready {ready} / {} 台", old.replicas)])
                .because(
                    live.pods_of(&old.id)
                        .filter_map(|pod| Some(format!("{}: {}", pod.name, pod.problem.as_ref()?))),
                );
        } else {
            report.pass(format!(
                "切り替え先の {name} は {} 台とも Ready",
                old.replicas
            ));
        }
    }
}

pub(super) fn template_changes(context: &Context, id: &ObjectId) -> Vec<String> {
    context
        .changes
        .iter()
        .find(|change| change.id == *id)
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

/// How many Pods are left while new ones take over.
fn left_over(new: &Workload) -> u32 {
    match new.rollout {
        Rollout::Recreate => 0,
        Rollout::Rolling { unavailable, .. } => new.replicas.saturating_sub(unavailable),
        Rollout::OnDelete => new.replicas,
    }
}

fn replace(context: &Context, report: &mut Report) {
    let served = context.before.serving();
    let mut has_gap = false;
    for (old, new) in context.replaced() {
        let name = new.name();
        let is_served = served.contains(&old.id);
        let left = left_over(new);
        let callers = context.callers(&old.id);
        has_gap |= is_served && left == 0;
        let used_by = if is_served {
            "外からの接続".to_owned()
        } else if callers.is_empty() {
            "このサービス".to_owned()
        } else {
            format!("{} からの呼び出し", join(callers.iter().copied()))
        };
        let (mut level, title, mut impact, action) = if left == 0 {
            (
                Level::Caution,
                format!("{name} は、入れ替わる間は 1 台も動きません"),
                format!(
                    "{}新しい Pod が Ready になるまで、{used_by}は{}。",
                    if old.replicas > 1 {
                        "前の Pod をすべて止めてから、新しい Pod を起動します。いまの接続はすべて切れ、"
                    } else {
                        "動いているのは 1 台だけです。いまの接続はすべて切れ、"
                    },
                    if is_served || !callers.is_empty() {
                        "失敗します"
                    } else {
                        "止まります"
                    }
                ),
                "使われていない時間に適用するか、台数を増やして 1 台ずつ入れ替わるようにします。",
            )
        } else {
            let steps = match new.rollout {
                Rollout::Rolling {
                    surge: 0,
                    unavailable: 1,
                } => "1 台ずつ止めては起動するので、終わるまで 1 台少ないままです。".to_owned(),
                Rollout::Rolling {
                    surge,
                    unavailable: 0,
                } => format!(
                    "新しい Pod を先に最大 {surge} 台ずつ足し、Ready になった分だけ前の Pod を止めます。"
                ),
                Rollout::Rolling { surge, unavailable } => format!(
                    "最大 {surge} 台を足し、最大 {unavailable} 台を止めながら進むので、途中で最低 {left} 台になります。"
                ),
                Rollout::Recreate | Rollout::OnDelete => String::new(),
            };
            (
                // One of a StatefulSet is always missing meanwhile.
                if is_served && new.is_stateful() {
                    Level::Caution
                } else {
                    Level::Note
                },
                format!("{name} の {} 台が、順に入れ替わります", old.replicas),
                format!("{steps}止まる Pod の接続は切れ、つなぎ直すとほかの Pod が受けます。"),
                "適用したら「ライブ」で、全台が新しくなるまで見届けます。",
            )
        };
        if let Some((known, text)) = moq_wasm::impact(new) {
            level = level.min(known);
            impact += text;
        }
        report
            .add(level, title, impact, action)
            .because(template_changes(context, &old.id))
            .documented_in(DEPLOYMENTS);
    }
    let quiet = context.replaced().all(|(old, _)| !served.contains(&old.id));
    if quiet && !served.is_empty() && !context.phase.cuts_connections() {
        report.pass("外からの接続を受けている Pod は止まらない");
    } else if !has_gap && matches!(context.phase, Phase::Replace { .. }) {
        report.pass("入れ替わる間も、接続を受ける Pod が残る");
    }
    for (old, new) in context.kept() {
        if old.template != new.template && new.rollout == Rollout::OnDelete {
            report
                .add(
                    Level::Caution,
                    format!("{} は、適用しても入れ替わりません", new.name()),
                    "updateStrategy が OnDelete なので、だれかが Pod を消すまで前の内容で動き続けます。",
                    "適用した後に、Pod を 1 台ずつ消して入れ替えます。",
                )
                .because(template_changes(context, &old.id))
                .documented_in(KUBERNETES);
        }
    }
}

fn stop(context: &Context, report: &mut Report) {
    let told: BTreeSet<&ObjectId> = match context.phase {
        Phase::Cutover { from, .. } => from.iter().collect(),
        _ => BTreeSet::new(),
    };
    for old in context.before.running() {
        let runs = context
            .after
            .workloads
            .get(&old.id)
            .is_some_and(|new| new.replicas > 0);
        if runs || told.contains(&old.id) {
            continue;
        }
        let callers = context.callers(&old.id);
        report
            .add(
                Level::Caution,
                format!("{} が止まります", old.name()),
                if callers.is_empty() {
                    "変更後は動きません。".to_owned()
                } else {
                    format!(
                        "変更後は動きません。呼び出す設定が {} に残っています。",
                        join(callers.iter().copied())
                    )
                },
                "使っているものがないことを確かめます。",
            )
            .because([format!("{}: {} 台 → 0 台", old.id, old.replicas)]);
    }
}

/// Without a probe, a Pod counts as Ready as soon as its program starts.
fn readiness(context: &Context, report: &mut Report) {
    let serves = context.after.serving();
    let services = &context.after.services;
    let fresh: Vec<&Workload> = context
        .replaced()
        .map(|(_, new)| new)
        .chain(context.started())
        .filter(|new| services.values().any(|service| service.leads_to(&new.id)))
        .collect();
    let blind: Vec<&Workload> = fresh
        .iter()
        .filter(|new| !new.has_readiness_probe())
        .copied()
        .collect();
    let had_one = |new: &&Workload| {
        let old = context.before.workloads.get(&new.id);
        old.is_some_and(Workload::has_readiness_probe)
    };
    let is_serious = blind
        .iter()
        .any(|new| serves.contains(&new.id) || had_one(new));
    if fresh.is_empty() {
        return;
    }
    if blind.is_empty() {
        report.pass("新しい Pod は、準備ができてから接続を受ける（readinessProbe がある）");
        return;
    }
    report
        .add(
            if is_serious {
                Level::Caution
            } else {
                Level::Note
            },
            "準備ができる前の Pod に、接続が届きます",
            "readinessProbe がないので、プログラムが始まった時点で Ready とみなされます。壊れた版でも、入れ替えは最後まで進みます。",
            "readinessProbe を付けて、準備ができたことを Kubernetes に伝えます。",
        )
        .because([format!(
            "対象: {}",
            join(blind.iter().map(|new| new.name()))
        )])
        .because(
            blind
                .iter()
                .filter(|new| had_one(new))
                .map(|new| format!("{}: いまある readinessProbe がなくなります", new.name())),
        )
        .documented_in(KUBERNETES);
}

/// Kubernetes does not restart a Pod because something it read has changed.
fn stale_settings(context: &Context, report: &mut Report) {
    let kept: Vec<(&Workload, BTreeSet<ObjectId>)> = context
        .kept()
        .filter(|(old, new)| old.template == new.template)
        .map(|(_, new)| (new, new.uses()))
        .collect();
    let stale: Vec<String> = context
        .changes
        .iter()
        .filter(|change| {
            matches!(change.id.kind.as_str(), "ConfigMap" | "Secret")
                && change.action == Action::Update
                && change.fields.iter().any(|field| {
                    field.path.starts_with("data") || field.path.starts_with("stringData")
                })
        })
        .filter_map(|change| {
            let readers: Vec<&str> = kept
                .iter()
                .filter(|(_, uses)| uses.contains(&change.id))
                .map(|(workload, _)| workload.name())
                .collect();
            (!readers.is_empty()).then(|| format!("{} を読む {}", change.id, join(readers)))
        })
        .collect();
    if stale.is_empty() {
        return;
    }
    report
        .add(
            Level::Caution,
            "設定が変わっても、読んでいる Pod は入れ替わりません",
            "環境変数で読む Pod は、次に再起動するまで前の設定で動きます。ファイルで読む Pod には、しばらくして新しい内容が届きます。",
            "すぐに効かせるなら、Pod の template に設定のチェックサムを入れるか、適用した後に kubectl rollout restart を行います。",
        )
        .because(stale)
        .documented_in("Kubernetes ドキュメント「ConfigMaps」");
}

/// How many Pods of a workload fit on these nodes: one on each, and spread as
/// `minDomains` asks.
/// ponytail: Pods of other workloads count towards the spread too; that only
/// matters when the zones have an uneven number of nodes.
fn places(workload: &Workload, nodes: &[&Node]) -> usize {
    let Some(min_zones) = workload.min_zones else {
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

/// What a node must have to take a Pod of this workload.
fn conditions(workload: &Workload) -> String {
    let zones = workload
        .min_zones
        .map(|zones| format!("{zones} ゾーン以上に分散"));
    list_conditions(&workload.node_selector, &workload.requests, zones)
}

fn list_conditions(labels: &Labels, requests: &Resources, more: Option<String>) -> String {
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

/// A workload whose Pods keep apart needs a node for each, those about to stop
/// included. One that restarts Pod by Pod gives its node back first.
fn nodes(context: &Context, report: &mut Report) {
    struct Need<'a> {
        workload: &'a Workload,
        count: usize,
        /// The nodes of its own Pods, when they come back one by one.
        own: BTreeSet<&'a str>,
        /// The first new Pod has to come before an old one goes.
        needs_room: bool,
    }
    let replaced: BTreeSet<&ObjectId> = context.replaced().map(|(_, new)| &new.id).collect();
    let on = |id: &ObjectId| -> BTreeSet<&str> {
        context
            .live()
            .into_iter()
            .flat_map(|live| live.pods.iter())
            .filter(|pod| pod.workload.as_ref() == Some(id) && !pod.finished)
            .filter_map(|pod| pod.node.as_deref())
            .collect()
    };
    let mut needs: Vec<Need> = context
        .after
        .running()
        .filter(|new| new.is_one_per_node() && new.id.kind != "DaemonSet")
        .filter_map(|new| {
            let restarts = replaced.contains(&new.id);
            let runs = if restarts {
                0
            } else {
                let old = context.before.workloads.get(&new.id);
                old.map_or(0, |old| old.replicas)
            };
            (new.replicas > runs).then(|| Need {
                workload: new,
                count: (new.replicas - runs) as usize,
                own: if restarts {
                    on(&new.id)
                } else {
                    BTreeSet::new()
                },
                needs_room: restarts
                    && matches!(new.rollout, Rollout::Rolling { unavailable: 0, .. }),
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
                    "1 ノードに 1 台だけ置くものは、合うノードが足りないと Pending になります。",
                    "ノードを見られる人に、空きを確認してもらいます。",
                )
                .because(needs.iter().map(|need| need.workload.name().to_owned()))
                .because([reason.clone()])
                .documented_in(KUBERNETES);
            return;
        }
    };
    let all = || context.before.running().chain(context.after.running());
    let mut taken: Vec<(&Workload, &str)> = all()
        .flat_map(|workload| {
            on(&workload.id)
                .into_iter()
                .map(move |node| (workload, node))
        })
        .collect();
    let (mut stranded, mut short) = (Vec::new(), Vec::new());
    let mut can_be_made = false;
    let serving = context.before.serving();
    let accepts =
        |node: &Node, workload: &Workload| node.takes(&workload.node_selector, &workload.requests);
    // The one with the fewest choices picks first.
    needs.sort_by_key(|need| {
        nodes
            .iter()
            .filter(|node| accepts(node, need.workload))
            .count()
    });
    for need in needs {
        let Need {
            workload,
            count,
            own,
            needs_room,
        } = need;
        let is_free = |name: &str| {
            !taken
                .iter()
                .any(|(other, node)| *node == name && workload.avoids(other))
        };
        let mut fitting: Vec<&Node> = nodes
            .iter()
            .filter(|node| {
                let name = node.name.as_str();
                accepts(node, workload) && (own.contains(name) || is_free(name))
            })
            .collect();
        fitting.sort_by_key(|node| !own.contains(node.name.as_str()));
        let has_room = fitting.iter().any(|node| !own.contains(node.name.as_str()));
        let fits = if needs_room && !has_room {
            0
        } else {
            places(workload, &fitting)
        };
        if fits < count {
            let line = format!(
                "{}: 必要 {count} ノード、置けるノード {fits}（条件: {}）",
                workload.name(),
                conditions(workload)
            );
            // Fewer than run now: the change itself takes the place away.
            let is_lost = fits < own.len().min(count) && serving.contains(&workload.id);
            if is_lost && !needs_room {
                can_be_made |= makes_nodes(workload);
                stranded.push(line);
            } else {
                short.push(line);
            }
        }
        let used: Vec<&str> = fitting
            .into_iter()
            .take(count)
            .map(|node| node.name.as_str())
            .collect();
        taken.extend(used.into_iter().map(|node| (workload, node)));
    }
    if stranded.is_empty() && short.is_empty() {
        report.pass("1 ノードに 1 台だけ置くものにも、ノードの数が足りている");
    }
    if !stranded.is_empty() {
        let (level, title, action) = if can_be_made {
            (
                Level::Unknown,
                "入れ替わる Pod を置けるノードが、いまはありません",
                "条件に合うノードが自動で作られることを確かめます。別の Workload を立ててから入口を切り替えると、いまの Pod を止めずに確かめられます。",
            )
        } else {
            (
                Level::Stop,
                "入れ替わる Pod を、置けるノードがありません",
                "合うノードを先に用意するか、別の Workload を立ててから入口を切り替えます。",
            )
        };
        report
            .add(
                level,
                title,
                "Pod は 1 台ずつ作り直されます。止まった 1 台が Pending のまま戻らず、入れ替えはそこで止まります。1 台だけで動いているものは、つながらなくなります。",
                action,
            )
            .because(stranded)
            .documented_in(KUBERNETES);
    }
    if !short.is_empty() {
        report
            .add(
                Level::Caution,
                "Pod を置くノードが足りません",
                "1 ノードに 1 台だけ置く決まりがあります。ノードが自動で増えないと Pending のまま起動せず、入れ替えは進みません。",
                "ノードプールの自動スケールの上限を確かめるか、先にノードを増やします。",
            )
            .because(short)
            .documented_in(KUBERNETES);
    }
}

/// GKE makes nodes for a compute class when a Pod asks for one, and what the
/// template tolerates is more than `Node::takes` knows.
fn makes_nodes(workload: &Workload) -> bool {
    workload
        .node_selector
        .contains_key("cloud.google.com/compute-class")
        || workload.template["spec"]["tolerations"].is_array()
}

/// What a Pod needs to come back, where nobody can tell from here whether it
/// gets it.
fn new_demands(context: &Context, report: &mut Report) {
    let serving = context.before.serving();
    let used: BTreeSet<&str> = context
        .before
        .running()
        .flat_map(Workload::storage_classes)
        .collect();
    let mut demands = Vec::new();
    let mut safe = Vec::new();
    for (old, new) in context.replaced() {
        if !serving.contains(&new.id) {
            continue;
        }
        // The old Pods stay until a new one is Ready.
        let is_safe = !new.is_stateful()
            && matches!(new.rollout, Rollout::Rolling { surge: 1.., .. })
            && left_over(new) > 0
            && new.has_readiness_probe();
        let name = new.name();
        if is_safe {
            safe.push(name);
            continue;
        }
        if !old.requests.holds(&new.requests) {
            demands.push(format!(
                "{name}: 要求が {} → {}",
                old.requests, new.requests
            ));
        }
        let known: BTreeSet<&str> = context
            .before
            .running()
            .flat_map(Workload::images)
            .collect();
        for image in new.images().filter(|image| !known.contains(image)) {
            let runs_somewhere = context
                .live()
                .is_some_and(|live| live.pods.iter().any(|pod| pod.ready && pod.image == image));
            if !runs_somewhere {
                demands.push(format!("{name}: まだ動いたことのないイメージ {image}"));
            }
        }
        for class in new.storage_classes().difference(&used) {
            demands.push(format!("{name}: ディスクの StorageClass {class}"));
        }
    }
    if !safe.is_empty() {
        report.pass(format!(
            "新しい Pod が起動しなくても、{} の前の Pod が残る",
            join(safe)
        ));
    }
    if demands.is_empty() {
        return;
    }
    report
        .add(
            Level::Unknown,
            "入れ替わった Pod が起動できるかを、確かめきれていません",
            "起動できないと、止めた Pod の分が戻らず、入れ替えはそこで止まります。",
            "イメージがレジストリにあること、ノードの残りの容量、StorageClass の名前を確かめます。別の Workload を立ててから入口を切り替えると、いまの Pod を止めずに確かめられます。",
        )
        .because(demands)
        .documented_in(KUBERNETES);
}

/// Whether some node takes the new Pods, when what they ask for changes.
/// `nodes` says it for those that keep apart.
fn placement(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let mut lost: Vec<String> = Vec::new();
    for new in context
        .replaced()
        .filter(|(old, new)| {
            (&old.node_selector, old.requests) != (&new.node_selector, new.requests)
        })
        .map(|(_, new)| new)
        .chain(context.started())
        .filter(|new| !new.is_one_per_node())
    {
        let taken = matches!(&live.nodes, Fetched::Known(nodes) if nodes.iter().any(|node| node.takes(&new.node_selector, &new.requests)));
        if !taken {
            lost.push(format!("{}（条件: {}）", new.id, conditions(new)));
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
            "置けるノードが見あたらない Pod があります",
            "合うノードがないと、新しい Pod は Pending のまま起動しません。1 台で動くものは、その間止まります。",
            "nodeSelector とリソースの要求を、kubectl get nodes --show-labels と見比べます。ノードが自動で作られる場合は、作れる条件かを確かめます。",
        )
        .because(lost)
        .documented_in(KUBERNETES);
}

fn capacity(context: &Context, report: &mut Report) {
    let (Phase::Cutover { from, to } | Phase::Switch { from, to }) = context.phase else {
        return;
    };
    let count = |topology: &Topology, ids: &[ObjectId]| -> u32 {
        ids.iter()
            .filter_map(|id| topology.workloads.get(id))
            .map(|workload| workload.replicas)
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
            "切り替え先の Pod が少なくなります",
            "1 台あたりの接続が増えます。",
            "この台数で足りることを、CPU やメモリの実績で確かめます。",
        )
        .because([format!("{} {old} 台 → {} {new} 台", list(from), list(to))]);
}

fn autoscaler(context: &Context, report: &mut Report) {
    let mut reset = Vec::new();
    for id in autoscaled(context.input.after).keys() {
        let written =
            |objects: &ManifestSet| objects.get(&id.kind, &id.name)?["spec"]["replicas"].as_u64();
        let Some(count) = written(context.input.after) else {
            continue;
        };
        let now = context.live().and_then(|live| written(&live.objects));
        if now.is_some_and(|now| now != count) {
            reset.push(format!(
                "{}: いま {} 台 → {count} 台",
                id.name,
                now.unwrap_or_default()
            ));
        }
    }
    if !reset.is_empty() {
        report
            .add(
                Level::Caution,
                "自動で増えた台数が、適用で values の台数に戻ります",
                "HorizontalPodAutoscaler が台数を決めていますが、チャートも replicas を書いています。適用した直後は Pod が減り、また増えるまで足りないことがあります。",
                "自動で台数を決めるときは、チャートに replicas を書かないようにします。",
            )
            .because(reset)
            .documented_in("Kubernetes ドキュメント「Horizontal Pod Autoscaling」");
    }
    let limits: Vec<String> = context
        .changes
        .iter()
        .filter(|change| change.id.kind == "HorizontalPodAutoscaler")
        .flat_map(|change| {
            let fields = change.fields.iter();
            let target = change.id.to_string();
            fields
                .filter(|field| field.path.starts_with("spec."))
                .map(move |field| evidence(&target, field))
        })
        .collect();
    if !limits.is_empty() {
        report
            .add(
                Level::Caution,
                "自動で台数を決める条件が変わります",
                "上限を下げると、混んだときに足りなくなります。下限を下げると、空いている時間に Pod が減ります。",
                "いまの台数と、混む時間の台数が、新しい範囲に入ることを確かめます。",
            )
            .because(limits);
    }
}

/// Tags that a registry points at another build from time to time.
fn is_moving(tag: &str) -> bool {
    matches!(
        tag,
        "latest" | "main" | "master" | "stable" | "edge" | "nightly" | "dev" | "develop"
    )
}

fn image(context: &Context, report: &mut Report) {
    let fresh = || {
        context
            .replaced()
            .map(|(_, new)| new)
            .chain(context.started())
    };
    let moving: Vec<String> = fresh()
        .flat_map(|new| new.images().map(move |image| (new, image)))
        .filter(|(_, image)| is_moving(image_tag(image)))
        .map(|(new, image)| format!("{}: {image}", new.name()))
        .collect();
    if !moving.is_empty() {
        report
            .add(
                Level::Caution,
                "イメージのタグが、中身の変わるタグです",
                "再起動やノードの移動のたびに、違うビルドが動く可能性があります。",
                "values のタグに、コミットの SHA かバージョンを指定します。",
            )
            .because(moving);
    } else if fresh().next().is_some() {
        report.pass("新しく動く Pod のイメージは固定されている");
    }
    if let Phase::Prepare { workloads } = context.phase {
        let serving = context.before.serving();
        for new in workloads
            .iter()
            .filter_map(|id| context.after.workloads.get(id))
        {
            // Others in the release may well run the same image.
            let mut old = context.before.running();
            if let Some(old) = old.find(|old| serving.contains(&old.id) && old.image == new.image) {
                report
                    .add(
                        Level::Caution,
                        format!(
                            "新しい {} のイメージが、今の {} と同じです",
                            new.name(),
                            old.name()
                        ),
                        "切り替えても、動く版は変わりません。",
                        format!(
                            "更新が目的なら、{} のタグを新しいものにします。",
                            new.name()
                        ),
                    )
                    .because([new.image.clone()]);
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

/// How much is cut off, when the team measures it.
fn load(context: &Context, report: &mut Report) {
    let Some(live) = context.live() else { return };
    let Some(measure) = &live.load else { return };
    let name = &measure.name;
    let serving = context.before.serving();
    let stopping: Vec<&ObjectId> = serving
        .into_iter()
        .filter(|id| {
            let of = |topology: &Topology| topology.workloads.get(id).cloned();
            of(context.before).is_some_and(|old| {
                of(context.after)
                    .is_none_or(|new| new.replicas < old.replicas || is_replaced(&old, &new))
            })
        })
        .collect();
    if stopping.is_empty() {
        return;
    }
    // It may count only some of the programs.
    let (counted, uncounted): (Vec<&ObjectId>, Vec<&ObjectId>) =
        stopping.iter().partition(|id| live.is_measured(id));
    let counts: Option<Vec<(&ObjectId, u64)>> = counted
        .into_iter()
        .map(|id| Some((id, live.total_load(id)?)))
        .collect::<Option<Vec<_>>>()
        .filter(|_| uncounted.is_empty());
    let effect = if measure.is_rate {
        "Pod が止まるときに、処理の途中だった分は切れることがあります。"
    } else {
        "Pod が止まるたびに、その Pod の分が切れます。"
    };
    let advice = "少ない時間に適用します。";
    match counts {
        Some(counts) => {
            let total: u64 = counts.iter().map(|(_, count)| count).sum();
            report
                .add(
                    Level::Note,
                    format!("いま {total} {name}あります"),
                    effect,
                    advice,
                )
                .because(
                    counts
                        .iter()
                        .map(|(id, count)| format!("{}: {count} {name}", id.name)),
                );
        }
        None => {
            let reason = measure.counts.reason().map(str::to_owned);
            report
                .add(
                    Level::Unknown,
                    format!("いまの{name}が分かりません"),
                    format!("影響を受ける数を示せません。{effect}"),
                    advice,
                )
                .because([reason.unwrap_or_else(|| {
                    if uncounted.is_empty() {
                        "数を読めない Pod があります".to_owned()
                    } else {
                        format!("数がない: {}", list(uncounted))
                    }
                })]);
        }
    }
}

/// Helm runs these around the change, and undoing the change does not undo
/// what they did.
fn hooks(context: &Context, report: &mut Report) {
    let is_first = context.input.before.is_empty();
    let runs: Vec<String> = context
        .input
        .hooks
        .iter()
        .filter_map(|(id, value)| {
            let hook = value["metadata"]["annotations"]["helm.sh/hook"].as_str()?;
            let when = hook.split(',').map(str::trim).find_map(|hook| match hook {
                "pre-install" if is_first => Some("適用の前"),
                "pre-upgrade" if !is_first => Some("適用の前"),
                "post-install" if is_first => Some("適用の後"),
                "post-upgrade" if !is_first => Some("適用の後"),
                _ => None,
            })?;
            matches!(id.kind.as_str(), "Job" | "Pod").then(|| format!("{when}: {id}"))
        })
        .collect();
    if runs.is_empty() {
        return;
    }
    report
        .add(
            Level::Note,
            "適用のときに、Helm のフックが動きます",
            "失敗すると適用も失敗します。データベースの移行などは、前の版に戻しても元には戻りません。",
            "何をするフックかを確かめ、データを変えるものなら控えを取ってから適用します。",
        )
        .because(runs)
        .documented_in("Helm ドキュメント「Chart Hooks」");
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
                    "Pod が起動できません。1 台ずつ入れ替わるものは、最初の 1 台が止まったまま進まなくなります。",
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
            "Bicuspid が影響を知らない変更があります",
            "止まるもの、つながらなくなるものがあるかどうかを判断できません。",
            "それぞれの公式ドキュメントで、動いているものへの影響を確かめます。",
        )
        .because(unknown);
}
