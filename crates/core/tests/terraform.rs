//! Reviews of a plan the real Terraform and Google provider made
//! (scripts/terraform-fixtures.sh), changed in one place per case.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use cutover_core::{
    assess::{Level, Verdict},
    collect::InputDigest,
    config::Terraform,
    diff::Effect,
    live::{Fetched, LiveState},
    record::{Acknowledged, open_point},
    review::Review,
    tf::{self, Plan, Snapshot, estate::Nodes},
};
use serde_json::{Value, json};

const PLAN: &str = include_str!("terraform/plan.json");
const STATE: &str = include_str!("terraform/state.json");

fn plan() -> Value {
    serde_json::from_str(PLAN).unwrap()
}

/// Two relays on `relay-pool` and one VTS on `service-pool`.
fn live() -> LiveState {
    let pod = |name: &str, kind: &str, workload: &str, node: &str| {
        json!({"name": name, "workload": {"kind": kind, "name": workload}, "node": node, "ready": true, "terminating": false,
               "image": "x:1", "restarts": 0, "problem": null, "uid": name, "finished": false})
    };
    let node = |name: &str, pool: &str| json!({"name": name, "pool": pool, "zone": null, "ready": true, "schedulable": true, "labels": {}});
    let apart = json!({"podAntiAffinity": {"requiredDuringSchedulingIgnoredDuringExecution": [
        {"topologyKey": "kubernetes.io/hostname", "labelSelector": {"matchLabels": {"app": "relay"}}}
    ]}});
    serde_json::from_value(json!({
        "taken_at": "2026-12-30T00:00:00Z",
        "release": {"revision": 3, "status": "deployed"},
        "objects": [
            {"kind": "Service", "metadata": {"name": "relay"}, "spec": {"type": "LoadBalancer", "selector": {"app": "relay"}},
             "status": {"loadBalancer": {"ingress": [{"ip": "203.0.113.9"}]}}},
            {"kind": "StatefulSet", "metadata": {"name": "relay"}, "spec": {"replicas": 2, "template": {
                "metadata": {"labels": {"app": "relay"}}, "spec": {"affinity": apart}}}},
            {"kind": "Deployment", "metadata": {"name": "vts"}, "spec": {"replicas": 1, "template": {"metadata": {"labels": {"app": "vts"}}}}}
        ],
        "pods": [pod("relay-0", "StatefulSet", "relay", "n1"), pod("relay-1", "StatefulSet", "relay", "n2"), pod("vts-x", "Deployment", "vts", "n3")],
        "nodes": {"known": [node("n1", "relay-pool"), node("n2", "relay-pool"), node("n3", "service-pool")]},
        "load": {"name": "接続", "counts": {"known": {"relay-0": {"value": 12}, "relay-1": {"value": 30}}}}
    }))
    .unwrap()
}

fn review_with(plan: &Value, live: Fetched<LiveState>) -> Review {
    snapshot(Plan::parse(&plan.to_string()).unwrap(), live).review()
}

fn snapshot(plan: Plan, live: Fetched<LiveState>) -> Snapshot {
    Snapshot {
        schema: 2,
        taken_at: plan.planned_at.unwrap() + jiff::SignedDuration::from_mins(5),
        environment: "test".into(),
        title: "検証".into(),
        production: false,
        settings: Terraform {
            dir: "/infra".into(),
            plan: None,
            log: Some("/infra/apply.jsonl".into()),
        },
        digest: InputDigest {
            path: "/infra/tfplan".into(),
            sha256: String::new(),
        },
        plan,
        live,
        is_latest: Fetched::Known(true),
        is_fresh: true,
    }
}

fn review(plan: &Value) -> Review {
    review_with(plan, Fetched::Known(live()))
}

/// The plan with only `address` left, after `edit`.
fn only(address: &str, edit: impl FnOnce(&mut Value)) -> Value {
    let mut plan = plan();
    let changes = plan["resource_changes"].as_array_mut().unwrap();
    changes.retain(|change| change["address"] == address);
    assert_eq!(changes.len(), 1, "{address}");
    edit(&mut changes[0]["change"]);
    plan
}

/// One change of a resource the fixture does not have.
fn made_up(kind: &str, actions: &[&str], before: Value, after: Value) -> Value {
    let mut plan = plan();
    plan["resource_changes"] = json!([{
        "address": format!("{kind}.x"), "mode": "managed", "type": kind, "name": "x",
        "change": {"actions": actions, "before": before, "after": after, "after_unknown": {}, "before_sensitive": {}, "after_sensitive": {}}
    }]);
    plan
}

#[track_caller]
fn assert_says(review: &Review, rule: &str, level: Level, title: &str) {
    assert!(
        review.findings.iter().any(|finding| finding.rule == rule
            && finding.level == level
            && finding.title.contains(title)),
        "no {level:?} {rule} with {title:?} in {:#?}",
        review.findings
    );
}

#[track_caller]
fn assert_only(review: &Review, rule: &str, level: Level, title: &str) {
    assert_says(review, rule, level, title);
    assert_eq!(review.findings.len(), 1, "{:#?}", review.findings);
}

#[test]
fn the_real_plan_is_explained_completely() {
    let review = review(&plan());
    assert_eq!(review.verdict, Verdict::Stop);
    assert!(
        !review
            .findings
            .iter()
            .any(|finding| finding.rule == "unexplained"),
        "{:#?}",
        review.findings
    );
    assert_says(&review, "refused", Level::Stop, "削除保護");
    assert_says(&review, "refused", Level::Stop, "VM を止めない");
    assert_says(&review, "data", Level::Caution, "データが入ったリソース");
    assert_says(
        &review,
        "node-pool",
        Level::Caution,
        "1 台ずつ入れ替わります",
    );
    assert_says(&review, "cloud-sql", Level::Caution, "再起動");
    assert_says(&review, "cloud-run", Level::Note, "リビジョン");
    assert_says(&review, "exposure", Level::Caution, "インターネット全体");
    assert_says(&review, "network", Level::Note, "サブネット");
    assert_says(&review, "access", Level::Caution, "パスワード");
    // The operator sees which relays an innocent looking "update" moves.
    let nodes = review
        .findings
        .iter()
        .find(|finding| finding.title.contains("1 台ずつ"))
        .unwrap();
    assert!(
        nodes
            .evidence
            .iter()
            .any(|line| line.contains("relay-1（30 接続）")),
        "{:#?}",
        nodes.evidence
    );
    let effect = |target: &str| {
        review
            .changes
            .iter()
            .find(|row| row.target == target)
            .unwrap()
            .effect
    };
    assert_eq!(
        effect("google_container_node_pool.relay"),
        Effect::Restarted
    );
    assert_eq!(
        effect("google_storage_bucket.recordings"),
        Effect::DataDeleted
    );
    assert_eq!(effect("google_bigquery_table.sessions"), Effect::Rejected);
}

#[test]
fn no_secret_of_a_plan_survives() {
    // The raw plan has it four ways: marked, unmarked, in the state and as a variable.
    assert!(PLAN.matches("hunter").count() >= 4);
    let plan = Plan::parse(PLAN).unwrap();
    assert!(!serde_json::to_string(&plan).unwrap().contains("hunter"));
    let resources = tf::parse_state(
        &STATE.replace("db-custom-2-7680", "eyJhbGciOiJI.eyJzdWIiOiIx.c2lnbmF0dXJl"),
    )
    .unwrap();
    let shown = serde_json::to_string(&resources).unwrap();
    assert!(
        !shown.contains("hunter") && !shown.contains("eyJ"),
        "{shown}"
    );
    let review = review(&self::plan());
    assert!(!format!("{review:?}").contains("hunter"));
    // Whether it changes is still visible.
    assert!(review.findings.iter().any(|finding| {
        finding
            .evidence
            .iter()
            .any(|line| line.contains("password ‹非表示:"))
    }));
}

#[test]
fn losing_the_pool_under_the_relays_is_stopped() {
    let replace_relays = |actions: Value| {
        only("google_container_node_pool.service", |change| {
            change["actions"] = actions;
            change["before"]["name"] = "relay-pool".into();
        })
    };
    let gone_first = replace_relays(json!(["delete", "create"]));
    assert_only(
        &review(&gone_first),
        "node-pool",
        Level::Stop,
        "接続を受ける Pod が動いているノードプール",
    );
    assert_only(
        &review(&replace_relays(json!(["create", "delete"]))),
        "node-pool",
        Level::Caution,
        "なくなります",
    );
    // Not being able to look is not the same as nothing being there.
    let blind = review_with(&gone_first, Fetched::Unavailable("接続できない".into()));
    assert_only(&blind, "node-pool", Level::Unknown, "なくなります");
    let service = only("google_container_node_pool.service", |_| {});
    assert_only(
        &review(&service),
        "node-pool",
        Level::Caution,
        "なくなります",
    );
}

#[test]
fn node_pool_updates() {
    let update = |field: &str, before: Value, after: Value| {
        review(&only("google_container_node_pool.relay", |change| {
            for (side, value) in [("before", before), ("after", after)] {
                change[side]["node_config"][0]["machine_type"] = "same".into();
                *change[side].pointer_mut(field).unwrap() = value;
            }
        }))
    };
    assert_only(
        &update("/node_count", json!(4), json!(2)),
        "node-pool",
        Level::Caution,
        "台数",
    );
    // Two relays run on the four nodes of the pool, in one zone.
    let sizes = |after: Value| {
        only("google_container_node_pool.relay", |change| {
            change["actions"] = json!(["update"]);
            change["before"]["node_locations"] = json!(["a"]);
            change["after"] = change["before"].clone();
            for (field, value) in after.as_object().unwrap() {
                change["after"][field] = value.clone();
            }
            change["after_unknown"] = json!({});
        })
    };
    for lost in [
        json!({"node_count": 0}),
        json!({"node_count": 1}),
        json!({"autoscaling": [{"min_node_count": 0, "max_node_count": 1}]}),
        json!({"autoscaling": [{"total_max_node_count": 1}]}),
    ] {
        let review = review(&sizes(lost));
        assert_only(
            &review,
            "node-pool",
            Level::Stop,
            "1 台だけ置かれる Pod より少なく",
        );
        assert_eq!(review.changes[0].effect, Effect::Stopped);
    }
    let elsewhere = Fetched::Unavailable("つながりません".to_owned());
    assert_only(
        &review_with(&sizes(json!({"node_count": 0})), elsewhere),
        "node-pool",
        Level::Unknown,
        "0 台",
    );
    // Without the zones in the plan, the nodes that run now tell how many.
    let mut unnamed = sizes(json!({"node_count": 1}));
    for side in ["before", "after"] {
        let change = &mut unnamed["resource_changes"][0]["change"];
        change[side]
            .as_object_mut()
            .unwrap()
            .remove("node_locations");
        change["before"]["node_count"] = 2.into();
    }
    assert_only(
        &review(&unnamed),
        "node-pool",
        Level::Stop,
        "1 台だけ置かれる Pod より少なく",
    );
    // Two zones with a node each are enough.
    let spread = json!({"node_count": 1, "node_locations": ["a", "b"]});
    assert_only(&review(&sizes(spread)), "node-pool", Level::Caution, "台数");
    assert_only(
        &update("/node_config/0/labels", json!({}), json!({"a": "b"})),
        "node-pool",
        Level::Caution,
        "ノードのラベル",
    );
    assert_only(
        &update("/version", json!("1.34"), json!("1.35")),
        "node-pool",
        Level::Caution,
        "1 台ずつ",
    );
}

#[test]
fn deletions() {
    let table = |edit: fn(&mut Value)| review(&only("google_bigquery_table.sessions", edit));
    let unprotected = table(|change| change["before"]["deletion_protection"] = false.into());
    assert_only(&unprotected, "data", Level::Stop, "作り直しのために");
    assert_only(
        &table(|change| change["before"]["deletion_protection"] = Value::Null),
        "refused",
        Level::Stop,
        "削除保護",
    );
    let bucket = |edit: fn(&mut Value)| review(&only("google_storage_bucket.recordings", edit));
    assert_only(&bucket(|_| {}), "data", Level::Caution, "データが入った");
    assert_only(
        &bucket(|change| change["before"]["force_destroy"] = false.into()),
        "data",
        Level::Caution,
        "空でなければ",
    );
    assert_only(
        &bucket(|change| change["before"]["deletion_policy"] = "PREVENT".into()),
        "refused",
        Level::Stop,
        "削除保護",
    );
    assert_only(
        &bucket(|change| change["before"]["deletion_policy"] = "ABANDON".into()),
        "data",
        Level::Note,
        "管理から外れる",
    );
    let view = made_up(
        "google_bigquery_table",
        &["delete"],
        json!({"table_id": "v", "view": [{"query": "SELECT 1"}]}),
        Value::Null,
    );
    assert_only(&review(&view), "data", Level::Caution, "ビュー");
}

#[test]
fn a_cluster_is_never_replaced_silently() {
    let gone = made_up(
        "google_container_cluster",
        &["delete", "create"],
        json!({"name": "moq", "deletion_protection": false}),
        json!({"name": "moq"}),
    );
    assert_only(
        &review(&gone),
        "cluster",
        Level::Stop,
        "GKE クラスタがなくなります",
    );
    let upgrade = |location: &str| {
        let side = |version: &str| json!({"name": "moq", "location": location, "min_master_version": version});
        let review = review(&made_up(
            "google_container_cluster",
            &["update"],
            side("1.34"),
            side("1.35"),
        ));
        assert_only(&review, "cluster", Level::Caution, "コントロールプレーン");
        review.findings[0].impact.clone()
    };
    assert!(upgrade("asia-northeast1-a").contains("止まり"));
    assert!(upgrade("asia-northeast1").contains("使えたまま"));
}

#[test]
fn a_vm_that_may_stop_is_a_caution() {
    let allowed = only("google_compute_instance.bastion", |change| {
        change["after"]["allow_stopping_for_update"] = true.into()
    });
    assert_only(
        &review(&allowed),
        "instance",
        Level::Caution,
        "起動し直します",
    );
    let metadata = |keys: &str| json!({"name": "bastion", "metadata": {"ssh-keys": keys}});
    assert_only(
        &review(&made_up(
            "google_compute_instance",
            &["update"],
            metadata("a:ssh-ed25519 A"),
            metadata("b:ssh-ed25519 B"),
        )),
        "instance",
        Level::Caution,
        "メタデータ",
    );
}

/// Nothing moves when it is applied, and the relays move some night later.
#[test]
fn what_starts_automatic_upgrades_is_a_note() {
    let upgrades = |on: bool| json!({"name": "relay-pool", "management": [{"auto_upgrade": on}]});
    let window = |start: &str| json!({"name": "moq", "maintenance_policy": [{"daily_maintenance_window": [{"start_time": start}]}]});
    for (kind, before, after) in [
        (
            "google_container_node_pool",
            upgrades(false),
            upgrades(true),
        ),
        ("google_container_cluster", window("18:00"), window("03:00")),
    ] {
        assert_only(
            &review(&made_up(kind, &["update"], before, after)),
            "node-pool",
            Level::Note,
            "自動で更新する条件",
        );
    }
}

#[test]
fn an_address_in_use_is_stopped() {
    let release = |ip: &str| {
        made_up(
            "google_compute_address",
            &["delete"],
            json!({"name": "a", "address": ip}),
            Value::Null,
        )
    };
    assert_only(
        &review(&release("203.0.113.9")),
        "address",
        Level::Stop,
        "このリリースが使っている",
    );
    assert_only(
        &review(&release("203.0.113.10")),
        "address",
        Level::Caution,
        "手放します",
    );
    let blind = review_with(
        &release("203.0.113.9"),
        Fetched::Unavailable("接続できない".into()),
    );
    assert_only(&blind, "address", Level::Unknown, "手放します");
}

#[test]
fn access_and_exposure() {
    let binding = made_up(
        "google_project_iam_binding",
        &["create"],
        Value::Null,
        json!({"role": "roles/viewer", "members": ["user:a@example.com"]}),
    );
    assert_only(
        &review(&binding),
        "access",
        Level::Caution,
        "丸ごと置き換え",
    );
    let member = made_up(
        "google_project_iam_member",
        &["delete"],
        json!({"role": "roles/viewer", "member": "user:a@example.com"}),
        Value::Null,
    );
    assert_only(
        &review(&member),
        "access",
        Level::Caution,
        "権限がなくなります",
    );
    // The role stays, and somebody else gets it.
    let policy = |members: Value| {
        let bindings = json!([{"role": "roles/owner", "members": members}]);
        json!({"policy_data": json!({"bindings": bindings}).to_string()})
    };
    for (kind, before, after) in [
        (
            "google_project_iam_binding",
            json!({"role": "roles/owner", "members": ["user:a@example.com"]}),
            json!({"role": "roles/owner", "members": ["user:a@example.com", "user:new@example.org"]}),
        ),
        (
            "google_project_iam_member",
            json!({"role": "roles/editor", "member": "user:a@example.com"}),
            json!({"role": "roles/editor", "member": "user:new@example.org"}),
        ),
        (
            "google_project_iam_policy",
            policy(json!(["user:a@example.com"])),
            policy(json!(["user:a@example.com", "user:new@example.org"])),
        ),
    ] {
        let review = review(&made_up(kind, &["update"], before, after));
        let strong = review
            .findings
            .iter()
            .find(|finding| finding.title.contains("強い権限"))
            .unwrap();
        let evidence = strong.evidence.join("\n");
        assert!(evidence.contains("user:new@example.org"), "{evidence}");
        assert!(!evidence.contains("user:a@example.com"), "{evidence}");
    }
    let granted = |role: &str| {
        let after = json!({"role": role, "member": "user:someone@example.org"});
        review(&made_up(
            "google_project_iam_member",
            &["create"],
            Value::Null,
            after,
        ))
    };
    for (role, level, title) in [
        ("roles/owner", Level::Caution, "強い権限"),
        ("roles/iam.securityAdmin", Level::Caution, "強い権限"),
        ("roles/cloudsql.admin", Level::Note, "管理者の権限"),
        ("roles/storage.objectAdmin", Level::Note, "管理者の権限"),
    ] {
        assert_only(&granted(role), "access", level, title);
    }
    assert_eq!(granted("roles/viewer").verdict, Verdict::Clear);
    let open = |direction: &str| {
        let after = json!({"name": "f", "direction": direction, "allow": [{"protocol": "udp"}], "source_ranges": ["0.0.0.0/0"]});
        review(&made_up(
            "google_compute_firewall",
            &["create"],
            Value::Null,
            after,
        ))
    };
    assert_only(
        &open("INGRESS"),
        "exposure",
        Level::Caution,
        "インターネット全体",
    );
    assert!(
        !open("EGRESS")
            .findings
            .iter()
            .any(|finding| finding.rule == "exposure")
    );
    let closing = only("google_compute_firewall.relay", |change| {
        change["after"]["source_ranges"] = json!(["10.1.0.0/16"])
    });
    assert_only(
        &review(&closing),
        "network",
        Level::Caution,
        "ファイアウォール",
    );
}

#[test]
fn shorter_retention_deletes_data() {
    let side = |ms: &str| json!({"table_id": "t", "time_partitioning": [{"expiration_ms": ms}]});
    let review = review(&made_up(
        "google_bigquery_table",
        &["update"],
        side("8640000000"),
        side("86400000"),
    ));
    assert_only(&review, "bigquery", Level::Caution, "保存期間");
    assert_eq!(review.changes[0].effect, Effect::DataDeleted);
}

#[test]
fn what_nobody_knows_is_unknown_and_never_fine() {
    let strange = made_up(
        "google_new_thing",
        &["delete"],
        json!({"name": "x"}),
        Value::Null,
    );
    let review_strange = review(&strange);
    assert_only(
        &review_strange,
        "unexplained",
        Level::Unknown,
        "影響を知らない",
    );
    assert_eq!(review_strange.verdict, Verdict::Review);
    // Next to it, "nothing with data goes" would be a guess.
    assert!(
        !review_strange
            .passed
            .iter()
            .any(|check| check.rule == "data")
    );

    // One unknown field next to a known one.
    let field = only("google_container_node_pool.relay", |change| {
        change["after"]["brand_new"] = "x".into()
    });
    let review_field = review(&field);
    assert_says(&review_field, "node-pool", Level::Caution, "1 台ずつ");
    assert_says(
        &review_field,
        "unexplained",
        Level::Unknown,
        "影響を知らない",
    );

    let script = made_up("null_resource", &["create"], Value::Null, json!({}));
    assert_only(
        &review(&script),
        "unexplained",
        Level::Unknown,
        "影響を知らない",
    );
    // An update without a visible difference.
    let blank = made_up(
        "google_sql_user",
        &["update"],
        json!({"name": "a"}),
        json!({"name": "a"}),
    );
    assert_only(
        &review(&blank),
        "unexplained",
        Level::Unknown,
        "影響を知らない",
    );
}

#[test]
fn harmless_changes_are_clear() {
    let side = |label: &str| json!({"name": "x", "labels": {"team": label}, "etag": "1"});
    let mut labels = made_up("google_pubsub_topic", &["update"], side("a"), side("b"));
    labels["resource_changes"][0]["change"]["after"]
        .as_object_mut()
        .unwrap()
        .remove("etag");
    labels["resource_changes"][0]["change"]["after_unknown"] = json!({"etag": true});
    labels["configuration"] = json!({"root_module": {"resources": [{"address": "google_pubsub_topic.x", "expressions": {"name": {}, "labels": {}}}]}});
    let review = review(&labels);
    assert_eq!(review.verdict, Verdict::Clear, "{:#?}", review.findings);
    // A value that only the apply decides matters when the configuration sets it.
    labels["configuration"]["root_module"]["resources"][0]["expressions"]["etag"] = json!({});
    assert_only(
        &self::review(&labels),
        "unexplained",
        Level::Unknown,
        "影響を知らない",
    );
}

#[test]
fn the_plan_itself() {
    let quiet = || {
        only("google_cloud_run_v2_service.console", |change| {
            change["after"]["ingress"] = change["before"]["ingress"].clone()
        })
    };
    let with = |field: &str, value: Value| {
        let mut plan = quiet();
        plan[field] = value;
        review(&plan)
    };
    assert_eq!(review(&quiet()).verdict, Verdict::Clear);
    assert_says(
        &with("errored", json!(true)),
        "plan-complete",
        Level::Stop,
        "エラー",
    );
    assert_says(
        &with("complete", json!(false)),
        "plan-complete",
        Level::Unknown,
        "一部だけ",
    );
    let drift = json!([{"address": "google_compute_firewall.a", "mode": "managed", "type": "google_compute_firewall",
        "change": {"actions": ["update"], "before": {"disabled": true}, "after": {"disabled": false}}}]);
    let drifted = with("resource_drift", drift);
    assert_says(
        &drifted,
        "outside-changes",
        Level::Caution,
        "Terraform の外で",
    );
    assert!(drifted.findings[0].evidence[0].contains("disabled true → false"));
    let helm = made_up(
        "helm_release",
        &["update"],
        json!({"name": "moqt", "values": ["a: 1"]}),
        json!({"name": "moqt", "values": ["a: 2"]}),
    );
    let helm = review(&helm);
    assert_only(&helm, "helm-release", Level::Unknown, "Helm リリース");
    assert!(
        !helm
            .passed
            .iter()
            .any(|check| matches!(check.rule, "unexplained" | "data"))
    );
    assert_eq!(
        review(&{
            let mut empty = plan();
            empty["resource_changes"] = json!([]);
            empty
        })
        .verdict,
        Verdict::NoChange
    );
}

#[test]
fn an_old_plan_is_not_trusted() {
    let plan =
        Plan::parse(&only("google_cloud_run_v2_service.console", |_| {}).to_string()).unwrap();
    let planned_at = plan.planned_at.unwrap();
    let mut snapshot = snapshot(plan, Fetched::Known(live()));
    snapshot.taken_at = planned_at + jiff::SignedDuration::from_hours(30);
    assert_says(&snapshot.review(), "plan-age", Level::Caution, "30 時間前");
    // A saved review gives the same verdict when it is opened again, but
    // hands out no command.
    snapshot.is_fresh = false;
    let saved = serde_json::to_string(&snapshot).unwrap();
    let opened = Snapshot::parse(&saved).unwrap().review();
    assert_eq!(opened, snapshot.review());
    let reason = open_point(&opened, &Acknowledged::default(), "").unwrap();
    assert!(reason.contains("保存した確認"), "{reason}");
    snapshot.plan.planned_at = None;
    assert_says(
        &snapshot.review(),
        "plan-age",
        Level::Unknown,
        "いつ作ったか",
    );
}

#[test]
fn the_state_knows_what_sits_in_what() {
    let resources = tf::parse_state(STATE).unwrap();
    let parent = |address: &str| {
        let resource = resources
            .iter()
            .find(|resource| resource.address == address)
            .unwrap();
        tf::parent(resource, &resources).map(|parent| parent.address.as_str())
    };
    assert_eq!(
        parent("google_container_node_pool.relay"),
        Some("google_container_cluster.moq")
    );
    assert_eq!(
        parent("google_container_cluster.moq"),
        Some("google_compute_subnetwork.relay")
    );
    assert_eq!(
        parent("google_bigquery_table.sessions"),
        Some("google_bigquery_dataset.stats")
    );
    assert_eq!(
        parent("google_compute_instance.bastion"),
        Some("google_compute_subnetwork.relay")
    );
    assert_eq!(parent("google_storage_bucket.recordings"), None);
}

#[test]
fn the_estate_has_every_resource_once() {
    let plan = Plan::parse(PLAN).unwrap();
    let sites = tf::estate::estate(&plan.resources, &plan.changes);
    let all: Vec<_> = sites.iter().flat_map(|site| site.all()).collect();
    let mut addresses: Vec<&str> = all
        .iter()
        .map(|site| site.resource.address.as_str())
        .collect();
    addresses.sort_unstable();
    let mut expected: Vec<&str> = plan
        .resources
        .iter()
        .map(|resource| resource.address.as_str())
        .chain(plan.changes.iter().map(|change| change.address.as_str()))
        .collect();
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(addresses, expected);
    // Every change is on its resource.
    assert_eq!(
        all.iter().filter(|site| site.change.is_some()).count(),
        plan.changes.len()
    );
    let vpc = sites
        .iter()
        .find(|site| site.resource.kind == "google_compute_network")
        .unwrap();
    let pool = vpc
        .all()
        .into_iter()
        .find(|site| site.resource.address == "google_container_node_pool.relay")
        .expect("the node pool is in the cluster, in the subnet, in the network");
    let nodes = |each| Some(Nodes { each, zones: None });
    assert_eq!(pool.nodes(), [nodes(4), nodes(4)]);
    // Nothing that stops the apply is without a place in the picture.
    let review = snapshot(plan, Fetched::Known(live())).review();
    for finding in &review.findings {
        if finding.level == Level::Stop {
            assert!(all.iter().any(|site| site.is_in(finding)), "{finding:?}");
        }
    }
}

/// A pool that grows is drawn with the nodes it will have, too.
#[test]
fn the_estate_knows_the_nodes_after_the_plan() {
    let address = "google_container_node_pool.relay";
    let pool = |edit: fn(&mut Value)| {
        let plan = Plan::parse(&only(address, edit).to_string()).unwrap();
        tf::estate::estate(&plan.resources, &plan.changes)
            .iter()
            .flat_map(tf::estate::Site::all)
            .find(|site| site.resource.address == address)
            .unwrap()
            .nodes()
            .map(|nodes| nodes.map(Nodes::all))
    };
    assert_eq!(
        pool(|change| change["after"]["node_count"] = json!(6)),
        [Some(4), Some(6)]
    );
    assert_eq!(
        pool(|change| {
            change["after"]["node_locations"] = json!(["a", "b", "c"]);
        }),
        [Some(4), Some(12)]
    );
    assert_eq!(
        pool(|change| change["actions"] = json!(["delete"])),
        [Some(4), None]
    );
}

/// A firewall policy rule as the provider plans it.
fn policy_rule(action: &str, ranges: Value) -> Value {
    made_up(
        "google_compute_network_firewall_policy_rule",
        &["create"],
        Value::Null,
        json!({"action": action, "direction": "INGRESS", "priority": 10, "match": [{"src_ip_ranges": ranges, "layer4_configs": [{"ip_protocol": "udp"}]}]}),
    )
}

#[test]
fn a_new_rule_or_route_may_cut_what_runs() {
    let route = made_up(
        "google_compute_route",
        &["create"],
        Value::Null,
        json!({"dest_range": "0.0.0.0/0", "priority": 1, "next_hop_ip": "10.0.0.250"}),
    );
    for plan in [
        policy_rule("deny", json!(["10.0.0.0/8", "35.191.0.0/16"])),
        policy_rule("deny", json!(["0.0.0.0/0"])),
        route,
        made_up(
            "google_compute_security_policy_rule",
            &["create"],
            Value::Null,
            json!({"action": "deny(403)", "priority": 1}),
        ),
    ] {
        let review = review(&plan);
        assert_only(&review, "network", Level::Unknown, "通信の許可や経路");
        assert!(review.passed.iter().all(|check| check.rule != "exposure"));
    }
}

#[test]
fn a_new_kind_of_resource_is_not_harmless_by_itself() {
    for kind in [
        // It can run a DELETE.
        "google_bigquery_job",
        "google_org_policy_policy",
        "google_compute_project_metadata",
        "google_secret_manager_secret_version",
    ] {
        let review = review(&made_up(kind, &["create"], Value::Null, json!({"a": 1})));
        assert_only(&review, "unexplained", Level::Unknown, "影響を知らない");
    }
    let review = review(&made_up(
        "google_compute_address",
        &["create"],
        Value::Null,
        json!({"name": "x"}),
    ));
    assert_eq!(review.verdict, Verdict::Clear, "{:#?}", review.findings);
}

#[test]
fn a_taint_that_evicts_is_not_one_that_only_blocks() {
    let tainted = |pool: &str, effect: &str| {
        only(&format!("google_container_node_pool.{pool}"), |change| {
            change["actions"] = json!(["update"]);
            change["before"]["node_config"][0]["taint"] = json!([]);
            change["after"] = change["before"].clone();
            change["after"]["node_config"][0]["taint"] =
                json!([{"key": "maintenance", "value": "true", "effect": effect}]);
            change["after_unknown"] = json!({});
        })
    };
    let relays = tainted("relay", "NO_EXECUTE");
    assert_only(
        &review(&relays),
        "node-pool",
        Level::Stop,
        "一斉に追い出されます",
    );
    assert_only(
        &review_with(&relays, Fetched::Unavailable("つながりません".into())),
        "node-pool",
        Level::Stop,
        "一斉に追い出されます",
    );
    assert_only(
        &review(&tainted("service", "NO_EXECUTE")),
        "node-pool",
        Level::Caution,
        "Pod が追い出されます",
    );
    assert_only(
        &review(&tainted("relay", "NO_SCHEDULE")),
        "node-pool",
        Level::Caution,
        "taint が変わります",
    );

    // Relays that tolerate the taint stay.
    let mut state = live();
    let mut objects = json!(state.objects);
    let mut relay = objects.as_array_mut().unwrap().iter_mut();
    let relay = relay
        .find(|object| object["kind"] == "StatefulSet")
        .unwrap();
    relay["spec"]["template"]["spec"]["tolerations"] =
        json!([{"key": "maintenance", "operator": "Exists"}]);
    state.objects = serde_json::from_value(objects).unwrap();
    assert_only(
        &review_with(&relays, Fetched::Known(state)),
        "node-pool",
        Level::Caution,
        "Pod が追い出されます",
    );
}

#[test]
fn cloud_run_without_instances_is_stopped() {
    let scaled = |scaling: Value| {
        only("google_cloud_run_v2_service.console", |change| {
            change["after"] = change["before"].clone();
            change["after"]["scaling"] = json!([scaling]);
            change["after_unknown"] = json!({});
        })
    };
    assert_only(
        &review(&scaled(
            json!({"scaling_mode": "MANUAL", "manual_instance_count": 0}),
        )),
        "cloud-run",
        Level::Stop,
        "0 台に固定",
    );
    assert_only(
        &review(&scaled(json!({"max_instance_count": 1}))),
        "cloud-run",
        Level::Caution,
        "インスタンス数",
    );
}

#[test]
fn every_way_to_open_a_resource_is_seen() {
    for (kind, after) in [
        (
            "google_storage_bucket_iam_policy",
            json!({"policy_data": "{\"bindings\":[{\"members\":[\"allUsers\"],\"role\":\"roles/storage.objectViewer\"}]}"}),
        ),
        (
            "google_storage_bucket_acl",
            json!({"role_entity": ["READER:allUsers"]}),
        ),
        (
            "google_bigquery_dataset",
            json!({"access": [{"special_group": "allAuthenticatedUsers"}]}),
        ),
        (
            "google_cloud_run_v2_service",
            json!({"ingress": "INGRESS_TRAFFIC_INTERNAL_ONLY", "invoker_iam_disabled": true}),
        ),
        (
            "google_sql_database_instance",
            json!({"settings": [{"ip_configuration": [{"authorized_networks": [{"value": "0.0.0.0/0"}]}]}]}),
        ),
    ] {
        let review = review(&made_up(kind, &["create"], Value::Null, after));
        assert_says(&review, "exposure", Level::Caution, "インターネット全体");
    }
}

#[test]
fn quiet_updates_that_matter_later_are_mentioned() {
    let update = |kind: &str, before: Value, after: Value| {
        review(&made_up(kind, &["update"], before, after))
    };
    assert_only(
        &update(
            "google_sql_database_instance",
            json!({"deletion_protection": true}),
            json!({"deletion_protection": false}),
        ),
        "harmless",
        Level::Note,
        "保護が外れます",
    );
    let back_on = update(
        "google_sql_database_instance",
        json!({"deletion_protection": false}),
        json!({"deletion_protection": true}),
    );
    assert!(back_on.findings.is_empty(), "{:#?}", back_on.findings);
    // The firewall lets clients in by this tag.
    assert_only(
        &update(
            "google_container_node_pool",
            json!({"name": "relay-pool", "node_config": [{"tags": ["relay"]}]}),
            json!({"name": "relay-pool", "node_config": [{"tags": []}]}),
        ),
        "node-pool",
        Level::Caution,
        "ネットワークタグ",
    );
}

#[test]
fn a_plan_made_before_another_apply_is_stopped() {
    let reviewed = |is_latest| {
        let mut snapshot = snapshot(Plan::parse(PLAN).unwrap(), Fetched::Known(live()));
        snapshot.is_latest = is_latest;
        snapshot.review()
    };
    let level = |review: &Review| {
        let finding = review.findings.iter().find(|one| one.rule == "stale-plan");
        finding.map(|finding| finding.level)
    };
    assert_eq!(level(&reviewed(Fetched::Known(true))), None);
    let old = reviewed(Fetched::Known(false));
    assert_eq!(level(&old), Some(Level::Stop));
    assert_eq!(old.verdict, Verdict::Stop);
    let unknown = reviewed(Fetched::Unavailable("権限がありません".into()));
    assert_eq!(level(&unknown), Some(Level::Unknown));
}
