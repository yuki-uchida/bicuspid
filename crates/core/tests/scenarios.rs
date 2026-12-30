//! The incidents the moq-wasm README warns about, judged on what the real chart
//! renders (see scripts/render-scenarios.sh).

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use std::collections::{BTreeMap, BTreeSet};

use bicuspid_core::{
    assess::{Assessment, Fate, Input, Level, Verdict, assess},
    live::{Count, Endpoint, Fetched, LiveState, Load, Node, Pod, Release, Resources},
    map::{Role, State},
    object::{ManifestSet, ObjectId},
    phase::Phase,
    recording::Recording,
    scene::{Beat, Key, Mark, Scene, When, story},
    topology::Topology,
};
use serde_json::json;

fn manifests(name: &str) -> ManifestSet {
    let path = format!("{}/tests/rendered/{name}.yaml", env!("CARGO_MANIFEST_DIR"));
    ManifestSet::parse_yaml(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn set(name: &str) -> ObjectId {
    ObjectId::new("StatefulSet", name)
}

fn deployment(name: &str) -> ObjectId {
    ObjectId::new("Deployment", name)
}

fn main() -> ObjectId {
    set("moqt-relay")
}

fn next() -> ObjectId {
    set("moqt-relay-next")
}

/// A healthy cluster that runs exactly `name`, with `spare` empty nodes.
fn healthy(name: &str, spare: usize) -> LiveState {
    let objects = manifests(name);
    let topology = Topology::new(&objects, None);
    let mut pods = Vec::new();
    let mut counts = BTreeMap::new();
    let mut services = Vec::new();
    // The relays first, each on a node of its own.
    let (relays, others): (Vec<_>, Vec<_>) = topology.running().partition(|one| one.is_stateful());
    for workload in relays.iter().chain(&others) {
        for ordinal in 0..workload.replicas {
            let name = if workload.is_stateful() {
                format!("{}-{ordinal}", workload.name())
            } else {
                format!("{}-5d9c7b64f8-{ordinal}wxyz", workload.name())
            };
            let node = if workload.is_stateful() {
                pods.len()
            } else {
                0
            };
            pods.push(Pod {
                name: name.clone(),
                workload: Some(workload.id.clone()),
                is_current: None,
                node: Some(format!("node-{node}")),
                ready: true,
                terminating: false,
                image: workload.image.clone(),
                restarts: 0,
                problem: None,
                uid: name.clone(),
                finished: false,
                created_at: None,
                ready_at: None,
                stopping_at: None,
            });
            if !workload.is_stateful() {
                continue;
            }
            counts.insert(
                name.clone(),
                Count {
                    value: 10,
                    leaving: false,
                    written_at: None,
                },
            );
            let first = if workload.id == main() { 10 } else { 20 };
            services.push((name, format!("203.0.113.{}", ordinal + first)));
        }
    }
    let nodes = (0..counts.len() + spare)
        .map(|index| Node {
            name: format!("node-{index}"),
            pool: Some("relay-pool".into()),
            zone: None,
            ready: true,
            schedulable: true,
            labels: [(
                "cloud.google.com/gke-nodepool".to_owned(),
                "relay-pool".to_owned(),
            )]
            .into(),
            allocatable: Some(Resources {
                cpu_millis: 8000,
                memory: 32 << 30,
            }),
        })
        .collect();
    // The load balancers have their addresses.
    let mut list: Vec<serde_json::Value> = serde_json::from_value(json!(objects)).unwrap();
    for (service, ip) in services {
        let service = list
            .iter_mut()
            .find(|value| {
                value["kind"] == "Service" && value["metadata"]["name"] == service.as_str()
            })
            .unwrap();
        service["status"] = json!({"loadBalancer": {"ingress": [{"ip": ip}]}});
    }
    LiveState {
        taken_at: "2026-12-30T00:00:00Z".parse().unwrap(),
        release: Release {
            revision: 7,
            status: "deployed".into(),
            updated: None,
            description: None,
            content: None,
        },
        objects: serde_json::from_value(json!(list)).unwrap(),
        pods,
        nodes: Fetched::Known(nodes),
        load: Some(Load {
            name: "セッション".into(),
            is_rate: false,
            counts: Fetched::Known(counts),
        }),
    }
}

/// DNS and certificates of the `next` relays are right.
fn next_endpoints() -> BTreeMap<String, Fetched<Endpoint>> {
    (0..3)
        .map(|ordinal| {
            (
                format!("relay-next-{ordinal}.example.com:443"),
                Fetched::Known(Endpoint {
                    addresses: vec![format!("203.0.113.{}", 20 + ordinal).parse().unwrap()],
                    tls: Fetched::Known(()),
                }),
            )
        })
        .collect()
}

fn judge(before: &str, after: &str) -> Assessment {
    judge_with(before, after, |_| {}, next_endpoints())
}

fn judge_with(
    before: &str,
    after: &str,
    change: impl FnOnce(&mut LiveState),
    endpoints: BTreeMap<String, Fetched<Endpoint>>,
) -> Assessment {
    let mut live = healthy(before, 3);
    change(&mut live);
    assess(&Input {
        before: &manifests(before),
        after: &manifests(after),
        live: &Fetched::Known(live),
        endpoints: &endpoints,
        hooks: &ManifestSet::default(),
        secrets: &secrets(),
        plan_is_latest: None,
    })
}

/// The Secrets of a healthy cluster. The fixtures leave out those the chart makes.
fn secrets() -> Fetched<BTreeSet<String>> {
    Fetched::Known(
        [
            "moq-wasm-auth",
            "moqt-qdrant",
            "moqt-recorder",
            "moqt-relay-inner-tls",
            "relay-tls",
        ]
        .map(str::to_owned)
        .into(),
    )
}

#[track_caller]
fn expect(assessment: &Assessment, rule: &str, level: Level) {
    assert!(
        assessment
            .findings
            .iter()
            .any(|finding| finding.rule == rule && finding.level == level),
        "no {level:?} from {rule} in {:#?}",
        assessment.findings
    );
}

#[track_caller]
fn expect_none(assessment: &Assessment, rule: &str) {
    let found: Vec<_> = assessment
        .findings
        .iter()
        .filter(|finding| finding.rule == rule)
        .collect();
    assert!(found.is_empty(), "unexpected {found:#?}");
}

#[test]
fn the_documented_update_passes_both_steps() {
    let prepare = judge("steady", "prepared");
    assert_eq!(
        prepare.phase,
        Phase::Prepare {
            workloads: vec![next()]
        }
    );
    assert_eq!(prepare.verdict, Verdict::Clear, "{:#?}", prepare.findings);
    assert_eq!(
        prepare
            .pods
            .iter()
            .filter(|pod| pod.fate == Fate::Starts)
            .count(),
        3
    );
    assert_eq!(
        prepare
            .pods
            .iter()
            .filter(|pod| pod.fate == Fate::Keeps && pod.workload == main())
            .count(),
        3
    );

    let cutover = judge("prepared", "cutover");
    assert_eq!(
        cutover.phase,
        Phase::Cutover {
            from: vec![main()],
            to: vec![next()]
        }
    );
    assert_eq!(cutover.verdict, Verdict::Clear, "{:#?}", cutover.findings);
    assert_eq!(
        cutover
            .pods
            .iter()
            .filter(|pod| pod.fate == Fate::Stops)
            .count(),
        3
    );
    expect(&cutover, "load", Level::Note);
}

#[test]
fn nothing_to_apply() {
    assert_eq!(judge("steady", "steady").verdict, Verdict::NoChange);
}

#[test]
fn moving_only_the_shared_address_is_stopped() {
    let assessment = judge("prepared", "switch-only");
    assert_eq!(assessment.verdict, Verdict::Stop);
    expect(&assessment, "goaway", Level::Stop);
}

/// What `helm rollback` does right after a cutover. The way back is a new
/// update in the other direction, as the review says.
#[test]
fn going_straight_back_is_stopped() {
    let cutover = judge("prepared", "cutover");
    assert!(
        cutover
            .phase
            .way_back()
            .is_some_and(|text| text.contains("helm rollback は使いません"))
    );
    assert_eq!(judge("cutover", "prepared").verdict, Verdict::Stop);
}

#[test]
fn stopping_the_group_clients_reach_is_stopped() {
    let assessment = judge("prepared", "outage");
    assert_eq!(assessment.phase, Phase::Outage { from: vec![main()] });
    expect(&assessment, "entry", Level::Stop);
}

#[test]
fn skipping_step_one_is_stopped() {
    expect(&judge("steady", "cutover"), "target-ready", Level::Stop);
}

#[test]
fn changing_the_target_during_the_switch_is_stopped() {
    expect(
        &judge("prepared", "cutover-changes-next"),
        "target-ready",
        Level::Stop,
    );
}

#[test]
fn a_target_that_is_not_ready_is_stopped_with_the_reason() {
    let assessment = judge_with(
        "prepared",
        "cutover",
        |live| {
            let pod = live
                .pods
                .iter_mut()
                .find(|pod| pod.name == "moqt-relay-next-1")
                .unwrap();
            pod.ready = false;
            pod.problem = Some("ImagePullBackOff".into());
        },
        next_endpoints(),
    );
    expect(&assessment, "target-ready", Level::Stop);
    assert!(format!("{:?}", assessment.findings).contains("ImagePullBackOff"));
}

#[test]
fn a_target_still_on_the_old_image_is_not_ready() {
    let assessment = judge_with(
        "prepared",
        "cutover",
        |live| {
            live.pods
                .iter_mut()
                .filter(|pod| pod.workload == Some(next()))
                .for_each(|pod| pod.image = "old".into());
        },
        next_endpoints(),
    );
    expect(&assessment, "target-ready", Level::Stop);
}

#[test]
fn a_new_group_behind_an_open_shared_address_takes_clients() {
    let assessment = judge("steady-open", "prepared-open");
    assert_eq!(
        assessment.phase,
        Phase::Expand {
            workloads: vec![next()]
        }
    );
    expect(&assessment, "early-connections", Level::Caution);
    // Opening the address moves nobody, and spoils the next update.
    expect(
        &judge("steady", "steady-open"),
        "open-address",
        Level::Caution,
    );
    expect_none(&judge("steady-open", "steady"), "open-address");
}

#[test]
fn the_first_group_of_a_single_relay_restarts_it() {
    let assessment = judge("single", "single-prepared");
    expect(&assessment, "redis", Level::Caution);
    expect(&judge("single-prepared", "single"), "redis", Level::Caution);
    expect_none(&judge("steady", "prepared"), "redis");
}

#[test]
fn a_relay_url_left_on_the_old_group_is_stopped() {
    let default = judge("prepared-default-url", "cutover-default-url");
    expect(&default, "relay-url", Level::Stop);
    let evidence = format!("{:?}", default.findings);
    assert!(
        evidence.contains("moqt-recorder") && evidence.contains("moqt-ingest-gateway"),
        "{evidence}"
    );
    // A bot type of the operator's own is found inside the ConfigMap's JSON.
    let bot = judge("prepared", "cutover-old-bot-url");
    expect(&bot, "relay-url", Level::Stop);
    expect_none(&judge("prepared", "cutover"), "relay-url");
}

#[test]
fn changing_the_production_image_in_place_is_pointed_out() {
    let assessment = judge("steady", "in-place-image");
    assert_eq!(
        assessment.phase,
        Phase::Replace {
            workloads: vec![main()],
            at_once: false
        }
    );
    expect(&assessment, "replace", Level::Caution);
    assert!(
        assessment
            .pods
            .iter()
            .all(|pod| (pod.fate == Fate::Replaced) == (pod.workload == main()))
    );
}

#[test]
fn an_affinity_change_is_only_right_with_the_drain() {
    let unset = |live: &mut LiveState| {
        let text = serde_json::to_string(&live.objects)
            .unwrap()
            .replace("\"ClientIP\"", "\"None\"");
        live.objects = serde_json::from_str(&text).unwrap();
    };
    expect(
        &judge_with("steady", "prepared", unset, next_endpoints()),
        "affinity",
        Level::Stop,
    );
    expect(
        &judge_with("prepared", "cutover", unset, next_endpoints()),
        "affinity",
        Level::Note,
    );
}

#[test]
fn public_names() {
    expect(
        &judge("steady", "prepared-same-host"),
        "public-host",
        Level::Caution,
    );
    expect(
        &judge("prepared-same-host", "cutover-no-host"),
        "public-host",
        Level::Stop,
    );
}

#[test]
fn dns_and_certificates_of_the_target() {
    let mut wrong_ip = next_endpoints();
    wrong_ip.insert(
        "relay-next-0.example.com:443".into(),
        Fetched::Known(Endpoint {
            addresses: vec!["198.51.100.1".parse().unwrap()],
            tls: Fetched::Known(()),
        }),
    );
    expect(
        &judge_with("prepared", "cutover", |_| {}, wrong_ip),
        "endpoint",
        Level::Stop,
    );

    let mut bad_certificate = next_endpoints();
    bad_certificate.insert(
        "relay-next-2.example.com:443".into(),
        Fetched::Known(Endpoint {
            addresses: vec!["203.0.113.22".parse().unwrap()],
            tls: Fetched::Unavailable("証明書にこの名前がありません".into()),
        }),
    );
    expect(
        &judge_with("prepared", "cutover", |_| {}, bad_certificate),
        "endpoint",
        Level::Stop,
    );
    expect(
        &judge_with("prepared", "cutover", |_| {}, BTreeMap::new()),
        "endpoint",
        Level::Unknown,
    );
}

#[test]
fn nodes_for_the_new_relays() {
    let few = |live: &mut LiveState| {
        if let Fetched::Known(nodes) = &mut live.nodes {
            nodes.truncate(5);
        }
    };
    expect(
        &judge_with("steady", "prepared", few, next_endpoints()),
        "nodes",
        Level::Caution,
    );
    // Six nodes are free, none of them in the pool the group asks for.
    expect(&judge("steady", "node-selector"), "nodes", Level::Caution);
    expect_none(&judge("steady", "prepared"), "nodes");
}

/// A restart puts every relay through the scheduler again.
#[test]
fn a_restart_needs_nodes_that_take_the_relays() {
    let level = |after: &str, change: fn(&mut LiveState)| {
        let assessment = judge_with("steady", after, change, BTreeMap::new());
        let found = assessment
            .findings
            .into_iter()
            .find(|finding| finding.rule == "nodes");
        found.map(|finding| (finding.level, finding.evidence.join("")))
    };
    // No node has the label, the CPU, or a zone.
    for (after, condition) in [
        ("serving-node-selector", "relay-pool-v2"),
        ("serving-more-cpu", "64000m"),
        ("serving-zones", "3 ゾーン"),
    ] {
        let (level, evidence) = level(after, |_| {}).unwrap();
        assert_eq!(level, Level::Stop, "{after}");
        assert!(evidence.contains(condition), "{evidence}");
    }
    let in_zones = |live: &mut LiveState| {
        if let Fetched::Known(nodes) = &mut live.nodes {
            for (index, node) in nodes.iter_mut().enumerate() {
                node.zone = Some(format!("zone-{}", index % 3));
            }
        }
    };
    assert_eq!(level("serving-zones", in_zones), None);
    // GKE may make the nodes of a compute class.
    let (found, _) = level("serving-compute-class", |_| {}).unwrap();
    assert_eq!(found, Level::Unknown);
    // Three nodes for three relays: each one gets its own back.
    let full = |live: &mut LiveState| {
        if let Fetched::Known(nodes) = &mut live.nodes {
            nodes.truncate(3);
        }
    };
    assert_eq!(level("in-place-image", full), None);
    // A relay that waits already is not lost by the change.
    let waiting = |live: &mut LiveState| {
        if let Fetched::Known(nodes) = &mut live.nodes {
            nodes.truncate(2);
        }
        live.pods[2].node = None;
    };
    let (found, _) = level("in-place-image", waiting).unwrap();
    assert_eq!(found, Level::Caution);
}

#[test]
fn a_restart_that_asks_for_more_is_unknown() {
    expect(
        &judge("steady", "serving-disk"),
        "new-demands",
        Level::Unknown,
    );
    expect(
        &judge("steady", "serving-more-cpu"),
        "new-demands",
        Level::Unknown,
    );
    expect(
        &judge("steady", "in-place-image"),
        "new-demands",
        Level::Unknown,
    );
    // The new image runs already, in a group of its own.
    let runs = |live: &mut LiveState| {
        let image = &mut live.pods[2].image;
        *image = image.replace('1', "2");
    };
    expect_none(
        &judge_with("steady", "in-place-image", runs, BTreeMap::new()),
        "new-demands",
    );
    expect_none(&judge("steady", "prepared"), "new-demands");
    expect_none(&judge("steady", "serving-new-name"), "new-demands");
}

/// Relays that restart one after another send their clients to these names.
#[test]
fn the_names_of_restarting_relays_are_checked() {
    let named = |domain: &str| -> BTreeMap<String, Fetched<Endpoint>> {
        (0..3)
            .map(|ordinal| {
                let found = Endpoint {
                    addresses: vec![format!("203.0.113.{}", 10 + ordinal).parse().unwrap()],
                    tls: Fetched::Known(()),
                };
                (
                    format!("relay-{ordinal}.{domain}:443"),
                    Fetched::Known(found),
                )
            })
            .collect()
    };
    let judge = |after, endpoints| judge_with("steady", after, |_| {}, endpoints);
    let unchecked = judge("serving-new-name", named("example.com"));
    expect(&unchecked, "endpoint", Level::Unknown);
    let missing = ["relay-0", "relay-1", "relay-2"]
        .map(|relay| {
            (
                format!("{relay}.new.example.net:443"),
                Fetched::Unavailable("DNS に登録がありません".to_owned()),
            )
        })
        .into();
    expect(&judge("serving-new-name", missing), "endpoint", Level::Stop);
    expect_none(
        &judge("serving-new-name", named("new.example.net")),
        "endpoint",
    );
    expect_none(&judge("in-place-image", named("example.com")), "endpoint");
}

#[test]
fn the_only_relay_has_nowhere_to_send_its_clients() {
    let restart = |before: &str| {
        let after = serde_json::to_string(&manifests(before))
            .unwrap()
            .replace("relay:1111111", "relay:2222222");
        let assessment = assess(&Input {
            before: &manifests(before),
            after: &serde_json::from_str(&after).unwrap(),
            live: &Fetched::Known(healthy(before, 3)),
            endpoints: &BTreeMap::new(),
            hooks: &ManifestSet::default(),
            secrets: &secrets(),
            plan_is_latest: None,
        });
        let mut findings = assessment.findings.into_iter();
        findings
            .find(|finding| finding.rule == "replace")
            .unwrap()
            .impact
    };
    assert!(restart("single").contains("すべて切れ"));
    assert!(restart("steady").contains("1 台ずつ"));
}

#[test]
fn smaller_findings() {
    expect(
        &judge("prepared-fewer", "cutover-fewer"),
        "capacity",
        Level::Caution,
    );
    expect(
        &judge("slow-drain", "slow-drain-cutover"),
        "stop-time",
        Level::Caution,
    );
    expect(&judge("steady", "mutable-tag"), "image", Level::Caution);
    expect(
        &judge("steady", "prepared-same-image"),
        "image",
        Level::Caution,
    );
    expect(
        &judge("steady", "prepared-numeric-tag"),
        "image-name",
        Level::Stop,
    );
    expect(&judge("steady", "self-signed"), "certificate", Level::Stop);
    expect(
        &judge("self-signed", "self-signed"),
        "certificate",
        Level::Caution,
    );
    expect(&judge("steady", "ingest-image"), "replace", Level::Caution);
    expect(
        &judge("steady", "dispatcher-store"),
        "data-loss",
        Level::Stop,
    );
}

#[test]
fn an_update_the_api_server_refuses_is_stopped() {
    let text = serde_json::to_string(&manifests("prepared")).unwrap();
    let renamed = text.replace(
        "\"serviceName\":\"moqt-relay-headless\"",
        "\"serviceName\":\"moqt-relays\"",
    );
    assert_ne!(text, renamed);
    let assessment = judge_edited(&renamed);
    expect(&assessment, "rejected-update", Level::Stop);
}

#[test]
fn release_state_and_drift() {
    let pending = |live: &mut LiveState| live.release.status = "pending-upgrade".into();
    expect(
        &judge_with("steady", "prepared", pending, next_endpoints()),
        "release-status",
        Level::Stop,
    );
    let scaled = |live: &mut LiveState| live.objects = manifests("scaled");
    let assessment = judge_with("steady", "steady", scaled, next_endpoints());
    expect(&assessment, "drift", Level::Caution);
    assert_eq!(assessment.verdict, Verdict::Review);
}

#[test]
fn what_could_not_be_read_is_never_reported_as_fine() {
    for (before, after) in [("steady", "prepared"), ("prepared", "cutover")] {
        let offline = assess(&Input {
            before: &manifests(before),
            after: &manifests(after),
            live: &Fetched::Unavailable("接続できません".into()),
            endpoints: &BTreeMap::new(),
            hooks: &ManifestSet::default(),
            secrets: &Fetched::Unavailable("接続できません".into()),
            plan_is_latest: None,
        });
        assert_eq!(offline.verdict, Verdict::Review, "{after}");
        expect(&offline, "live", Level::Unknown);
        for claim in ["Ready", "ノード", "Helm の記録どおり", "DNS"] {
            assert!(
                offline
                    .passed
                    .iter()
                    .all(|check| !check.title.contains(claim)),
                "claims {claim}"
            );
        }
    }
    let hidden = |live: &mut LiveState| {
        live.nodes = Fetched::Unavailable("forbidden".into());
        if let Some(load) = &mut live.load {
            load.counts = Fetched::Unavailable("forbidden".into());
        }
    };
    expect(
        &judge_with("steady", "prepared", hidden, next_endpoints()),
        "nodes",
        Level::Unknown,
    );
    expect(
        &judge_with("prepared", "cutover", hidden, next_endpoints()),
        "load",
        Level::Unknown,
    );
}

#[test]
fn the_addresses_clients_use_do_not_move() {
    for (after, evidence) in [
        ("new-addresses", "loadBalancerIP"),
        ("new-port", "8443"),
        ("no-shared-address", "Service/moqt-relay を削除"),
        ("no-l4-annotation", "cloud.google.com/l4-rbs enabled → なし"),
        ("internal-balancer", "なし → Internal"),
    ] {
        let assessment = judge("steady", after);
        let finding = assessment
            .findings
            .iter()
            .find(|finding| finding.rule == "addresses" && finding.level == Level::Stop)
            .unwrap_or_else(|| panic!("{after} passes: {:#?}", assessment.findings));
        assert!(
            finding.evidence.iter().any(|line| line.contains(evidence)),
            "{after}: {:?}",
            finding.evidence
        );
    }
    // Writing down the addresses the load balancers already have.
    let assessment = judge("steady", "same-addresses");
    assert!(
        !assessment
            .findings
            .iter()
            .any(|finding| finding.rule == "addresses"),
        "{:#?}",
        assessment.findings
    );
    expect(
        &judge("prepared", "prepared-new-address"),
        "addresses",
        Level::Caution,
    );
    expect(
        &judge("steady", "ingest-address"),
        "addresses",
        Level::Caution,
    );
}

/// `steady` against manifests the chart of today does not make.
fn judge_edited(after: &str) -> Assessment {
    assess(&Input {
        before: &manifests("steady"),
        after: &serde_json::from_str(after).unwrap(),
        live: &Fetched::Known(healthy("steady", 3)),
        endpoints: &BTreeMap::new(),
        hooks: &ManifestSet::default(),
        secrets: &secrets(),
        plan_is_latest: None,
    })
}

#[test]
fn a_chart_that_drops_the_affinity_or_a_selector_is_stopped() {
    let steady = json!(manifests("steady")).to_string();
    let without = steady.replace("\"ClientIP\"", "\"None\"");
    expect(&judge_edited(&without), "affinity", Level::Stop);
    let elsewhere = steady.replace(
        "\"statefulset.kubernetes.io/pod-name\":\"moqt-relay-0\"",
        "\"statefulset.kubernetes.io/pod-name\":\"moqt-relay-9\"",
    );
    assert_ne!(steady, elsewhere);
    expect(&judge_edited(&elsewhere), "addresses", Level::Stop);
}

#[test]
fn the_services_need_a_node_too() {
    let mut after: Vec<serde_json::Value> =
        serde_json::from_value(json!(manifests("steady"))).unwrap();
    let recorder = after
        .iter_mut()
        .find(|object| {
            object["metadata"]["name"] == "moqt-recorder" && object["kind"] == "Deployment"
        })
        .unwrap();
    recorder["spec"]["template"]["spec"]["nodeSelector"] = json!({"disk": "fast"});
    let assessment = judge_edited(&json!(after).to_string());
    expect(&assessment, "placement", Level::Unknown);
    // A new image asks for the same node as before.
    expect_none(&judge("steady", "ingest-image"), "placement");
}

/// Everything about the way in, for a Service that no relay stands behind.
#[test]
fn the_way_in_to_the_other_services_is_looked_at() {
    let with = |ranges: serde_json::Value, annotation: &str| {
        let mut objects: Vec<serde_json::Value> =
            serde_json::from_value(json!(manifests("steady"))).unwrap();
        objects.push(json!({
            "kind": "Service",
            "metadata": {"name": "moqt-otel-collector", "annotations": {"cloud.google.com/l4-rbs": annotation}},
            "spec": {"type": "LoadBalancer", "loadBalancerSourceRanges": ranges},
        }));
        serde_json::from_value::<ManifestSet>(json!(objects)).unwrap()
    };
    let titles = |after: &ManifestSet| -> Vec<String> {
        let assessment = assess(&Input {
            before: &with(json!(["203.0.113.0/24"]), "enabled"),
            after,
            live: &Fetched::Known(healthy("steady", 3)),
            endpoints: &BTreeMap::new(),
            hooks: &ManifestSet::default(),
            secrets: &secrets(),
            plan_is_latest: None,
        });
        assessment
            .findings
            .iter()
            .filter(|finding| finding.rule == "addresses")
            .map(|finding| finding.title.clone())
            .collect()
    };
    assert_eq!(
        titles(&with(json!([]), "enabled")),
        ["moqt-otel-collector に接続できる相手が変わります"]
    );
    assert_eq!(
        titles(&with(json!(["203.0.113.0/24"]), "")),
        ["moqt-otel-collector のつなぎ先が変わります"]
    );
}

#[test]
fn what_no_rule_looks_at_is_unknown() {
    // A kind the chart does not have.
    let mut after: Vec<serde_json::Value> =
        serde_json::from_value(json!(manifests("steady"))).unwrap();
    after.push(json!({"kind": "NetworkPolicy", "metadata": {"name": "deny"}, "spec": {"podSelector": {}, "policyTypes": ["Ingress"]}}));
    let assessment = judge_edited(&json!(after).to_string());
    expect(&assessment, "unexplained", Level::Unknown);
    assert_eq!(assessment.verdict, Verdict::Review);
}

#[test]
fn a_secret_that_is_not_there_is_stopped() {
    let assessment = judge("steady", "renamed-certificate");
    expect(&assessment, "missing-secrets", Level::Stop);
    assert!(assessment.findings.iter().any(|finding| {
        finding.rule == "missing-secrets"
            && finding.evidence.iter().any(|line| {
                line.starts_with("Secret/relay-tls-2026")
                    && line.contains("StatefulSet/moqt-relay")
                    && line.contains("Deployment/moqt-ingest-gateway")
            })
    }));
    expect(
        &judge("steady", "no-auth-secret"),
        "missing-secrets",
        Level::Stop,
    );
}

/// The pictures of `before` → `after` on a healthy cluster.
fn pictures(before: &str, after: &str) -> (Scene, Vec<Beat>) {
    let recording = Recording::parse(include_str!("recordings/moved.jsonl")).unwrap();
    let mut review = recording.review.unwrap();
    review.before = manifests(before);
    review.after = manifests(after);
    review.live = Fetched::Known(healthy(before, 3));
    (Scene::planned(&review), story(&review))
}

fn loads(beat: &Beat) -> Vec<(String, State, Option<u64>)> {
    beat.scene
        .map
        .pods()
        .map(|pod| (pod.name.clone(), pod.state, pod.load))
        .collect()
}

#[test]
fn the_picture_knows_who_calls_whom() {
    let (scene, _) = pictures("prepared", "cutover");
    for (from, to) in [
        (Key::Group(main()), Key::Group(deployment("moqt-redis"))),
        (Key::Group(main()), Key::Group(deployment("moqt-vts"))),
        (Key::Group(next()), Key::Group(deployment("moqt-vts"))),
        (
            Key::Group(deployment("moqt-bot-dispatcher")),
            Key::Group(deployment("moqt-vts")),
        ),
        // In the ConfigMap it reads.
        (
            Key::Group(deployment("moqt-bot-dispatcher")),
            Key::Group(deployment("moqt-recorder")),
        ),
    ] {
        assert!(
            scene.links.contains(&(from.clone(), to.clone())),
            "{from:?} → {to:?} in {:?}",
            scene.links
        );
    }
    assert!(scene.links.iter().all(|(from, to)| from != to));
}

#[test]
fn the_picture_marks_what_a_change_touches() {
    let (prepare, _) = pictures("steady", "prepared");
    assert_eq!(prepare.mark(&Key::Group(next())), Some(Mark::Adds));
    assert_eq!(
        prepare.mark(&Key::Pod("moqt-relay-next-0".into())),
        Some(Mark::Adds)
    );
    assert_eq!(prepare.mark(&Key::Pod("moqt-relay-0".into())), None);

    let (cutover, _) = pictures("prepared", "cutover");
    assert_eq!(
        cutover.mark(&Key::Entry(ObjectId::new("Service", "moqt-relay"))),
        Some(Mark::Redirects)
    );
    assert_eq!(
        cutover.mark(&Key::Pod("moqt-relay-0".into())),
        Some(Mark::Removes)
    );
    assert_eq!(cutover.mark(&Key::Pod("moqt-relay-next-0".into())), None);

    let (ingest, _) = pictures("steady", "ingest-image");
    assert_eq!(
        ingest.mark(&Key::Group(deployment("moqt-ingest-gateway"))),
        Some(Mark::Replaces)
    );
    assert_eq!(ingest.mark(&Key::Group(deployment("moqt-vts"))), None);
}

/// A change the picture has no place for must not get lost.
#[test]
fn every_change_is_in_the_picture_or_counted() {
    for (before, after) in [
        ("single", "prepared"),
        ("prepared", "cutover"),
        ("cutover", "single"),
        ("single", "scaled"),
        ("cutover", "no-shared-address"),
        ("cutover", "dispatcher-store"),
    ] {
        let (scene, _) = pictures(before, after);
        let mut shown: BTreeSet<String> = scene
            .marks
            .values()
            .flatten()
            .map(|(_, target)| target.clone())
            .collect();
        shown.extend(scene.elsewhere.iter().cloned());
        for change in judge(before, after).changes {
            assert!(
                shown.contains(&change.id.to_string()),
                "{before} → {after}: {} is missing",
                change.id
            );
        }
    }
}

#[test]
fn the_story_of_a_cutover_moves_every_session() {
    let (_, story) = pictures("prepared", "cutover");
    let moments: Vec<When> = story.iter().map(|beat| beat.when).collect();
    assert_eq!(
        moments,
        [When::Now, When::Difference, When::Applied, When::Settled]
    );
    let total = |beat: &Beat| -> Option<u64> {
        let loads = loads(beat);
        let relays = loads.iter().filter(|(name, ..)| name.contains("relay"));
        relays.map(|(_, _, load)| *load).sum()
    };
    let before = total(&story[0]);
    assert!(before > Some(0));
    assert_eq!(total(&story[3]), before);
    assert!(
        loads(&story[2])
            .iter()
            .any(|(name, state, load)| name == "moqt-relay-0"
                && *state == State::Draining
                && *load == Some(10))
    );
    // The old relays are gone, and their group is still in the picture.
    let main = story[3].scene.map.group(&main()).unwrap();
    assert_eq!((main.role, main.pods.len()), (Role::Stopped, 0));
}

#[test]
fn the_story_says_when_nobody_can_take_new_clients() {
    let (_, story) = pictures("steady", "cutover");
    assert!(
        story[2].text.contains("受けられる Pod がありません"),
        "{}",
        story[2].text
    );
    let (_, story) = pictures("prepared", "outage");
    assert!(story[3].text.contains("切れたまま"), "{}", story[3].text);
    let (_, story) = pictures("steady", "prepared");
    assert!(
        story[2].text.starts_with(
            "いま接続を受けている Pod には触れません。moqt-relay-next の 3 台が起動し始めます。"
        ),
        "{}",
        story[2].text
    );
}

/// What nobody could count is not made up afterwards.
#[test]
fn the_story_does_not_invent_a_count() {
    let recording = Recording::parse(include_str!("recordings/moved.jsonl")).unwrap();
    let mut review = recording.review.unwrap();
    let Fetched::Known(live) = &mut review.live else {
        panic!("the cluster is in the recording")
    };
    live.load.as_mut().unwrap().counts = Fetched::Unavailable("no".into());
    let story = story(&review);
    let last = story.last().unwrap();
    assert!(
        last.scene
            .map
            .groups
            .iter()
            .filter(|group| group.role == Role::Serving)
            .flat_map(|group| &group.pods)
            .all(|pod| pod.load.is_none())
    );
    assert!(last.text.contains("分かりません"), "{}", last.text);
}

/// The recorded review with another change, on a cluster somebody edited.
fn story_with(before: &str, after: &str, edit: impl FnOnce(&mut LiveState)) -> Vec<Beat> {
    let recording = Recording::parse(include_str!("recordings/moved.jsonl")).unwrap();
    let mut review = recording.review.unwrap();
    let mut live = healthy(before, 3);
    edit(&mut live);
    review.before = manifests(before);
    review.after = manifests(after);
    review.live = Fetched::Known(live);
    story(&review)
}

/// A change that does not touch a broken relay does not repair it.
#[test]
fn what_is_broken_now_is_still_broken_afterwards() {
    let story = story_with("steady", "ingest-image", |live| {
        let pod = live
            .pods
            .iter_mut()
            .find(|pod| pod.name == "moqt-relay-0")
            .unwrap();
        pod.ready = false;
        pod.problem = Some("CrashLoopBackOff".into());
    });
    for beat in &story {
        let relays = &beat.scene.map.group(&main()).unwrap().pods;
        assert_eq!(relays[0].state, State::Problem, "{:?}", beat.when);
        assert_eq!(relays[0].problem.as_deref(), Some("CrashLoopBackOff"));
        assert_ne!(relays[1].state, State::Problem);
    }
    for beat in &story[2..] {
        assert!(beat.text.contains("動いていない 1 台"), "{}", beat.text);
    }
}

/// Only who is told to go goes. Who stays keeps its clients.
#[test]
fn clients_nobody_moves_stay_where_they_are() {
    for (before, after) in [("prepared", "prepared-fewer"), ("prepared", "cutover")] {
        let story = story_with(before, after, |_| {});
        let count = |beat: &Beat, name: &str| {
            let mut loads = loads(beat).into_iter();
            loads.find(|(pod, ..)| pod == name)?.2
        };
        for (name, state, _) in loads(&story[1]) {
            if state == State::Planned(Fate::Keeps) {
                let (was, will) = (count(&story[0], &name), count(&story[3], &name));
                assert!(will >= was, "{after}: {name} goes from {was:?} to {will:?}");
            }
        }
    }
}

#[test]
fn an_address_that_goes_is_in_the_picture_until_then() {
    let (scene, story) = pictures("cutover", "no-shared-address");
    assert_eq!(
        scene.mark(&Key::Entry(ObjectId::new("Service", "moqt-relay"))),
        Some(Mark::Removes)
    );
    let has = |beat: &Beat| {
        let mut entries = beat.scene.map.entries.iter();
        entries.any(|entry| entry.id.name == "moqt-relay")
    };
    assert_eq!(
        story.iter().map(has).collect::<Vec<_>>(),
        [true, true, false, false]
    );
}

/// Until it stops, a relay takes up the node it is on.
#[test]
fn a_restarting_relay_is_on_its_node() {
    let (scene, story) = pictures("steady", "in-place-image");
    let relays = |scene: &Scene| scene.map.group(&main()).unwrap().pods.clone();
    assert!(
        relays(&scene)
            .iter()
            .all(|relay| relay.state == State::Planned(Fate::Replaced) && relay.node.is_some())
    );
    assert!(
        relays(&story[2].scene)
            .iter()
            .all(|relay| relay.node.is_some())
    );
    // Kubernetes decides where it comes back.
    assert!(
        relays(&story[3].scene)
            .iter()
            .all(|relay| relay.node.is_none())
    );
}

#[test]
fn a_finding_points_at_what_it_is_about() {
    let (before, after) = ("prepared", "cutover");
    let (scene, _) = pictures(before, after);
    let mut pointed = 0;
    for finding in judge_with(before, after, |_| {}, BTreeMap::new()).findings {
        let keys = scene.about(&finding);
        pointed += usize::from(!keys.is_empty());
        if finding
            .evidence
            .iter()
            .any(|line| line.contains("relay-next-1.example.com"))
        {
            assert!(keys.contains(&Key::Pod("moqt-relay-next-1".into())));
        }
    }
    assert!(pointed > 0);
}
