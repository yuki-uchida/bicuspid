//! What the relays of moq-wasm do that Kubernetes does not tell: they send their
//! clients to a public name before they stop. Runs only when a release has one.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{
    Level, Report,
    rules::{Context, Rule, join},
};
use crate::{
    live::Fetched,
    object::ObjectId,
    phase::Phase,
    topology::{Topology, Workload, host_of},
};

const GROUP_LABEL: &str = "moq-wasm.io/relay-group";
/// The relay's own default of `RELAY_DRAIN_TIMEOUT_SECS`.
const DEFAULT_DRAIN_SECS: u64 = 30;
/// Before GOAWAY the relay waits up to 1 s, and after the drain up to 3 s for
/// the last packets (docs/architecture/relay/architecture.md, "Shutdown").
const DRAIN_MARGIN_SECS: u64 = 4;

const README_UPDATE: &str = "moq-wasm chart README「Updating the relays without downtime」";
const README_INSTALL: &str = "moq-wasm chart README「Install」";
const RELAY_SHUTDOWN: &str = "docs/architecture/relay/architecture.md「Shutdown (Drain & GOAWAY)」";

const RULES: &[(&str, Rule)] = &[
    ("goaway", goaway),
    ("open-address", open_address),
    ("public-host", public_host),
    ("endpoint", endpoint),
    ("certificate", certificate),
    ("relay-url", relay_url),
    ("redis", redis),
    ("affinity", affinity),
    ("stop-time", stop_time),
];

pub(super) fn rules(context: &Context) -> &'static [(&'static str, Rule)] {
    let has_relay = |topology: &Topology| topology.workloads.values().any(hands_over);
    if has_relay(context.before) || has_relay(context.after) {
        RULES
    } else {
        &[]
    }
}

/// Its Pods move their clients to others before they stop.
pub(super) fn hands_over(workload: &Workload) -> bool {
    workload.labels.contains_key(GROUP_LABEL)
}

/// How long a Pod waits for its clients to move. One that stops earlier has
/// none left.
pub(crate) fn drain_secs(workload: &Workload) -> Option<u64> {
    hands_over(workload).then(|| Relay::of(workload).drain_secs)
}

/// The relays of one group.
struct Relay<'a> {
    workload: &'a Workload,
    /// `RELAY_PUBLIC_HOST`, with `$(POD_INDEX)` not expanded.
    public_host: Option<&'a str>,
    drain_secs: u64,
    self_signed: bool,
}

impl<'a> Relay<'a> {
    fn of(workload: &'a Workload) -> Self {
        let pod = &workload.template["spec"];
        let env = |name: &str| -> Option<&'a str> {
            pod["containers"][0]["env"]
                .as_array()?
                .iter()
                .rfind(|entry| entry["name"] == name)?["value"]
                .as_str()
        };
        let secret = |volume: &str| {
            pod["volumes"]
                .as_array()?
                .iter()
                .find(|entry| entry["name"] == volume)?
                .pointer("/secret/secretName")?
                .as_str()
        };
        Self {
            workload,
            public_host: env("RELAY_PUBLIC_HOST").filter(|host| !host.is_empty()),
            drain_secs: env("RELAY_DRAIN_TIMEOUT_SECS")
                .and_then(|secs| secs.parse().ok())
                .unwrap_or(DEFAULT_DRAIN_SECS),
            self_signed: secret("tls").is_some() && secret("tls") == secret("inner-tls"),
        }
    }

    fn name(&self) -> &'a str {
        self.workload.name()
    }

    /// The Pods, each with its public `host:port`.
    fn public_hosts(&self) -> impl Iterator<Item = (String, String)> {
        let host = self.public_host;
        (0..self.workload.replicas).filter_map(move |ordinal| {
            Some((
                format!("{}-{ordinal}", self.name()),
                host?.replace("$(POD_INDEX)", &ordinal.to_string()),
            ))
        })
    }

    /// The longest a relay takes to stop.
    fn stop_secs(&self) -> u64 {
        self.drain_secs + DRAIN_MARGIN_SECS
    }

    /// Whether `host` (no port) names relay `ordinal`.
    fn is_named(&self, ordinal: u32, host: &str) -> bool {
        host.strip_prefix(&format!("{}-{ordinal}", self.name()))
            .is_some_and(|rest| rest.starts_with('.'))
            || self.public_host.is_some_and(|pattern| {
                host_of(&pattern.replace("$(POD_INDEX)", &ordinal.to_string())) == host
            })
    }
}

fn running(topology: &Topology) -> impl Iterator<Item = Relay<'_>> {
    topology
        .running()
        .filter(|workload| hands_over(workload))
        .map(Relay::of)
}

/// The relay a URL or `host:port` names, whether or not it runs.
fn relay_named<'a>(topology: &'a Topology, url: &str) -> Option<(&'a Workload, u32)> {
    let host = host_of(url);
    let relays = topology.workloads.values().filter(|one| hands_over(one));
    relays.map(Relay::of).find_map(|relay| {
        // Far past the highest count, so that a relay scaled away still matches.
        (0..64)
            .find(|ordinal| relay.is_named(*ordinal, host))
            .map(|ordinal| (relay.workload, ordinal))
    })
}

/// What people notice when a service around the relays restarts.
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

pub(super) fn impact(workload: &Workload) -> Option<(Level, &'static str)> {
    // The chart puts its name into the image of every service of its own.
    let is_ours = workload.image.contains("moq-wasm/") || hands_over(workload);
    let name = workload.labels.get("app.kubernetes.io/name")?;
    SERVICES
        .iter()
        .find(|(service, ..)| is_ours && service == name)
        .map(|(_, level, text)| (*level, *text))
}

/// Clients leave a relay when it tells them to, and only a relay that stops
/// does.
fn goaway(context: &Context, report: &mut Report) {
    match context.phase {
        Phase::Switch { from, .. } if from.iter().any(|id| is_relay(context.before, id)) => report
            .add(
                Level::Stop,
                "入口だけが切り替わり、旧リレーが動き続けます",
                "旧リレーは GOAWAY を送りません。共有アドレスで接続中のクライアントは通信が切れ、アイドルタイムアウト（最大 30 秒）まで再接続しません。",
                format!("同じ適用で、旧グループ（{}）の replicas も 0 にします。", crate::phase::list(from)),
            )
            .documented_in(README_UPDATE),
        Phase::Cutover { from, .. } if from.iter().any(|id| is_relay(context.before, id)) => {
            report.pass("旧リレーは、止まる前に GOAWAY でクライアントを移す");
        }
        _ => {}
    }
}

fn is_relay(topology: &Topology, id: &ObjectId) -> bool {
    topology.workloads.get(id).is_some_and(hands_over)
}

/// The Service over the relays, and the group it is narrowed to.
fn shared(topology: &Topology) -> Option<(&str, Option<&str>)> {
    let service = topology.services.values().find(|service| {
        service.pod.is_none()
            && !service.is_headless
            && service.is_outside()
            && service.targets.iter().any(|id| is_relay(topology, id))
    })?;
    let group = service.selector.get(GROUP_LABEL).map(String::as_str);
    Some((&service.name, group))
}

fn open_address(context: &Context, report: &mut Report) {
    if let (Some((_, Some(group))), Some((_, None))) =
        (shared(context.before), shared(context.after))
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

/// GOAWAY tells clients the public name, so a wrong one loses them.
fn public_host(context: &Context, report: &mut Report) {
    let relays: Vec<Relay> = running(context.after).collect();
    let count: u32 = relays.iter().map(|relay| relay.workload.replicas).sum();
    // One relay has nowhere to send its clients anyway.
    if count < 2 {
        return;
    }
    let level = if context.phase.cuts_connections() {
        Level::Stop
    } else {
        Level::Caution
    };
    let mut wrong = false;
    for relay in &relays {
        let problem = match relay.public_host {
            None => Some("公開名が空です。リレーの既定値 localhost が使われます".to_owned()),
            Some(host) if relay.workload.replicas > 1 && !host.contains("$(POD_INDEX)") => {
                Some(format!(
                    "{} 台が同じ公開名 {host} を名乗ります",
                    relay.workload.replicas
                ))
            }
            Some(_) => None,
        };
        if let Some(problem) = problem {
            wrong = true;
            report
                .add(
                    level,
                    format!("{} の publicHost が正しくありません", relay.name()),
                    "GOAWAY はこの名前へクライアントを移します。別のリレーや localhost へ案内され、再接続に失敗します。",
                    "publicHost を relay-$(POD_INDEX).example.com:443 のように、リレーごとに違う名前にします。",
                )
                .because([problem])
                .documented_in(README_INSTALL);
        }
    }
    let mut owners: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for relay in &relays {
        for (_, host) in relay.public_hosts() {
            owners.entry(host).or_default().insert(relay.name());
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
    if !wrong {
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
fn named_in_goaway<'a>(before: &Topology, after: &'a Topology, phase: &Phase) -> Vec<Relay<'a>> {
    let mut named: BTreeSet<&ObjectId> = match phase {
        Phase::Cutover { to, .. } | Phase::Switch { to, .. } => to.iter().collect(),
        _ => BTreeSet::new(),
    };
    let serving = before.serving();
    named.extend(
        before
            .running()
            .filter(|old| serving.contains(&old.id))
            .filter(|old| {
                after
                    .workloads
                    .get(&old.id)
                    .is_some_and(|new| new.replicas > 0 && new.template != old.template)
            })
            .map(|old| &old.id),
    );
    named
        .into_iter()
        .filter_map(|id| after.workloads.get(id))
        .filter(|workload| hands_over(workload))
        .map(Relay::of)
        .collect()
}

/// The names `probe` has to look at for `endpoint`.
pub(crate) fn hosts_to_probe(before: &Topology, after: &Topology) -> Vec<String> {
    named_in_goaway(before, after, &Phase::classify(before, after))
        .iter()
        .flat_map(|relay| {
            relay
                .public_hosts()
                .map(|(_, host)| host)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn endpoint(context: &Context, report: &mut Report) {
    for target in named_in_goaway(context.before, context.after, context.phase) {
        let mut wrong = Vec::new();
        let mut unknown = Vec::new();
        for (pod, host) in target.public_hosts() {
            match context.input.endpoints.get(&host) {
                None => unknown.push(format!("{pod}（{host}）: 調べていません")),
                Some(Fetched::Unavailable(reason)) if is_internal(host_of(&host)) => {
                    unknown.push(format!("{pod}（{host}）: クラスタやネットワークの中だけの名前なので、ここからは確かめられません（{reason}）"));
                }
                Some(Fetched::Unavailable(reason)) => {
                    wrong.push(format!("{pod}（{host}）: {reason}"))
                }
                Some(Fetched::Known(found)) => {
                    let expected = context
                        .live()
                        .map(|live| live.addresses(&ObjectId::new("Service", pod.as_str())))
                        .unwrap_or_default();
                    let list = |ips: &[std::net::IpAddr]| {
                        ips.iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    if expected.is_empty() {
                        unknown.push(format!(
                            "{pod}（{host}）: ロードバランサーの IP がまだ分かりません"
                        ));
                    } else if !found.addresses.iter().any(|ip| expected.contains(ip)) {
                        wrong.push(format!(
                            "{pod}（{host}）: DNS は {}、ロードバランサーの IP は {}",
                            list(&found.addresses),
                            list(&expected)
                        ));
                    }
                    if !target.self_signed
                        && let Some(reason) = found.tls.reason()
                    {
                        wrong.push(format!("{pod}（{host}）: {reason}"));
                    }
                }
            }
        }
        if !wrong.is_empty() {
            report
                .add(
                    Level::Stop,
                    format!("{} の公開名に接続できません", target.name()),
                    "GOAWAY を受けたクライアントはこの名前へつなぎ直すため、移動に失敗します。",
                    "DNS を各リレーの外部 IP に向け、証明書にこの名前を入れます。",
                )
                .because(wrong)
                .documented_in(README_INSTALL);
        } else if unknown.is_empty() && target.public_host.is_some() {
            report.pass(format!("{} の公開名は DNS も証明書も正しい", target.name()));
        }
        if !unknown.is_empty() {
            report
                .add(
                    Level::Unknown,
                    format!("{} の公開名を確かめていません", target.name()),
                    "DNS や証明書が違うと、GOAWAY を受けたクライアントが、案内された先へ移れません。",
                    "各公開名の DNS と証明書を手元で確かめます。",
                )
                .because(unknown)
                .documented_in(README_INSTALL);
        }
    }
    if let Phase::Prepare { workloads } = context.phase {
        let hosts: Vec<String> = running(context.after)
            .filter(|relay| workloads.contains(&relay.workload.id))
            .flat_map(|relay| {
                relay
                    .public_hosts()
                    .map(|(_, host)| host)
                    .collect::<Vec<_>>()
            })
            .collect();
        if !hosts.is_empty() {
            report
                .add(
                    Level::Note,
                    "切り替えの前に、新しい公開名の DNS と証明書が必要です",
                    "切り替えのとき、GOAWAY がこの名前を案内します。",
                    "適用後に各リレーの外部 IP を DNS に登録し、証明書にこの名前を入れます。Cutover は切り替えの確認で両方を確かめます。",
                )
                .because(hosts)
                .documented_in(README_INSTALL);
        }
    }
}

fn certificate(context: &Context, report: &mut Report) {
    let self_signed: Vec<&str> = running(context.after)
        .filter(|relay| relay.self_signed)
        .map(|relay| relay.name())
        .collect();
    if self_signed.is_empty() {
        return;
    }
    let replaced: Vec<&str> = context
        .kept()
        .filter(|(old, new)| hands_over(old) && hands_over(new))
        .filter(|(old, new)| !Relay::of(old).self_signed && Relay::of(new).self_signed)
        .map(|(old, _)| old.name())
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
            || is_relay(context.after, id)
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
        let named = relay_named(context.after, &url);
        let Some((relay, ordinal)) = named.or_else(|| relay_named(context.before, &url)) else {
            continue;
        };
        checked = true;
        let runs = context
            .after
            .workloads
            .get(&relay.id)
            .map_or(0, |relay| relay.replicas);
        if ordinal >= runs {
            broken.insert(format!(
                "{id} → {}（{} は変更後 {runs} 台）",
                host_of(&url),
                relay.name()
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
    let has_redis = |topology: &Topology| {
        topology.running().any(|workload| {
            let name = workload.labels.get("app.kubernetes.io/name");
            name.is_some_and(|name| name == "redis")
        })
    };
    let (was, is) = (has_redis(context.before), has_redis(context.after));
    if was == is {
        return;
    }
    let restarted: Vec<&str> = context
        .kept()
        .filter(|(old, _)| hands_over(old))
        .map(|(old, _)| old.name())
        .collect();
    if restarted.is_empty() {
        return;
    }
    let (title, how) = if is {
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

fn affinity(context: &Context, report: &mut Report) {
    let service = |topology: &'_ Topology| {
        let (name, _) = shared(topology)?;
        let service = topology.services.get(name)?;
        Some((name.to_owned(), service.client_ip_affinity))
    };
    let (Some((name, was)), Some((_, will))) = (service(context.before), service(context.after))
    else {
        return;
    };
    // The README asks for the live value, which a chart downgrade can change.
    let live = context
        .live()
        .and_then(|live| live.objects.get("Service", &name))
        .map(|service| service["spec"]["sessionAffinity"] == "ClientIP");
    let now = live.unwrap_or(was);
    if now && !will {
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
    if now || !will {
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

fn stop_time(context: &Context, report: &mut Report) {
    // A Pod stops by the rules it was started with.
    let stopping = running(context.before).filter(|relay| {
        let old = relay.workload;
        context
            .after
            .workloads
            .get(&old.id)
            .is_none_or(|new| new.replicas < old.replicas || new.template != old.template)
    });
    let mut checked = false;
    let mut short = false;
    for group in stopping {
        checked = true;
        if group.stop_secs() > group.workload.grace_secs {
            short = true;
            report
                .add(
                    Level::Caution,
                    format!("{} は、クライアントを移し終える前に強制終了されます", group.name()),
                    "残ったクライアントは通知なしに切れ、アイドルタイムアウトまで気づきません。",
                    "RELAY_DRAIN_TIMEOUT_SECS を terminationGracePeriodSeconds より 5 秒以上短くします。",
                )
                .because([format!(
                    "停止に最大 {} 秒必要 / 猶予 {} 秒",
                    group.stop_secs(),
                    group.workload.grace_secs
                )])
                .documented_in(RELAY_SHUTDOWN);
        }
    }
    if checked && !short {
        report.pass("停止の猶予は、クライアントを移す時間より長い");
    }
}
