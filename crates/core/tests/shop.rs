//! `examples/shop` on a real cluster: an Ingress, Deployments, a database and
//! requests counted by Prometheus. Recorded with `cutover watch --save` while
//! Helm applied `values/2-api.yaml`, `3-green.yaml` and `4-switch.yaml`.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use cutover_core::{
    assess::{Assessment, Level, Verdict},
    collect::Snapshot,
    map::{Map, Role},
    object::ObjectId,
    recording::Recording,
    scene::story,
    watch::{StepState, Watch},
};
use serde_json::{Value, json};

fn open(text: &str) -> (Recording, Assessment, Watch) {
    let recording = Recording::parse(text).unwrap();
    let assessment = recording.review.as_ref().unwrap().assess();
    let watch = Recording::parse(text).unwrap().watch().unwrap();
    assert!(watch.is_finished());
    assert!(
        watch
            .steps()
            .iter()
            .all(|step| step.state == StepState::Done),
        "{:#?}",
        watch.steps()
    );
    (recording, assessment, watch)
}

fn titles(assessment: &Assessment, level: Level) -> Vec<&str> {
    let of = assessment.findings.iter().filter(|it| it.level == level);
    of.map(|finding| finding.title.as_str()).collect()
}

fn texts(watch: &Watch) -> Vec<&str> {
    watch
        .events
        .iter()
        .map(|event| event.text.as_str())
        .collect()
}

fn deployment(name: &str) -> ObjectId {
    ObjectId::new("Deployment", name)
}

#[test]
fn a_rolling_update_of_something_inside() {
    let (recording, assessment, watch) = open(include_str!("recordings/rolling.jsonl"));
    assert_eq!(assessment.verdict, Verdict::Clear);
    assert_eq!(titles(&assessment, Level::Caution), [""; 0]);
    assert_eq!(
        titles(&assessment, Level::Note),
        ["shop-api の 3 台が、順に入れ替わります"]
    );
    // A request does not stay with a Pod, so nothing is left in one that stops.
    let stopped = texts(&watch)
        .iter()
        .filter(|text| text.ends_with("が停止"))
        .count();
    assert_eq!(stopped, 3);
    assert!(!texts(&watch).iter().any(|text| text.contains("残っていた")));
    let beats = story(recording.review.as_ref().unwrap());
    assert_eq!(
        beats[2].text,
        "いま接続を受けている Pod には触れません。shop-api は、順に新しい Pod へ入れ替わっていきます。"
    );
}

#[test]
fn the_other_half_starts_and_takes_over() {
    let (recording, assessment, _) = open(include_str!("recordings/green.jsonl"));
    // The api runs the same image already, which says nothing about the pair.
    assert_eq!(assessment.verdict, Verdict::Clear);
    let after = Map::now(recording.states.last().unwrap());
    let green = after.group(&deployment("shop-web-green")).unwrap();
    assert_eq!(green.role, Role::Standby);

    let (recording, assessment, _) = open(include_str!("recordings/switch.jsonl"));
    assert_eq!(
        titles(&assessment, Level::Caution),
        ["入口の切り替えと同時に、前の側が止まります"]
    );
    let summary = |at: usize| Map::now(&recording.states[at]).summary();
    assert_eq!(
        summary(0),
        "外からの接続は shop-web-blue（3 台）が受けています。shop-web-green（3 台）は待機中です。いまは合わせて 54 リクエスト/秒です。"
    );
    assert_eq!(
        summary(recording.states.len() - 1),
        "外からの接続は shop-web-green（3 台）が受けています。いまは合わせて 50 リクエスト/秒です。"
    );
}

/// What the rules say about a rolling update of the api once `edit` has
/// changed the objects before and after it, and the cluster.
fn judged(edit: impl FnOnce(&mut Value)) -> Vec<(&'static str, Level, String)> {
    let review = Recording::parse(include_str!("recordings/rolling.jsonl"))
        .unwrap()
        .review;
    let mut review = serde_json::to_value(review).unwrap();
    edit(&mut review);
    let findings = Snapshot::parse(&review.to_string())
        .unwrap()
        .assess()
        .findings;
    findings
        .into_iter()
        .map(|it| {
            (
                it.rule,
                it.level,
                format!("{} {}", it.title, it.evidence.join(" ")),
            )
        })
        .collect()
}

fn object<'a>(review: &'a mut Value, side: &str, name: &str) -> &'a mut Value {
    let mut all = review[side].as_array_mut().unwrap().iter_mut();
    all.find(|object| object["metadata"]["name"] == name && object["spec"]["template"].is_object())
        .unwrap()
}

fn add(review: &mut Value, side: &str, object: Value) {
    review[side].as_array_mut().unwrap().push(object);
}

#[track_caller]
fn finds(found: &[(&str, Level, String)], rule: &str, level: Level, words: &str) {
    assert!(
        found
            .iter()
            .any(|it| it.0 == rule && it.1 == level && it.2.contains(words)),
        "{rule} {level:?} {words}: {found:#?}"
    );
}

#[test]
fn rules_that_any_release_needs() {
    let plain = judged(|_| {});
    assert_eq!(plain.len(), 1, "{plain:#?}");

    let found = judged(|review| {
        let pods = &mut review["live"]["known"]["pods"];
        let mut pods = pods.as_array_mut().unwrap().iter_mut();
        let pod = pods
            .find(|pod| pod["workload"]["name"] == "shop-api")
            .unwrap();
        pod["ready"] = false.into();
        pod["problem"] = "CrashLoopBackOff".into();
    });
    finds(
        &found,
        "health",
        Level::Caution,
        "shop-api: 3 台のうち 2 台が Ready（",
    );

    let found = judged(|review| {
        for (side, flag) in [("before", "off"), ("after", "on")] {
            add(
                review,
                side,
                json!({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "flags"}, "data": {"LOG_LEVEL": flag}}),
            );
            object(review, side, "shop-worker")["spec"]["template"]["spec"]["containers"][0]["envFrom"] =
                json!([{"configMapRef": {"name": "flags"}}]);
        }
    });
    finds(
        &found,
        "stale-settings",
        Level::Caution,
        "ConfigMap/flags を読む shop-worker",
    );

    let found = judged(|review| {
        let web = object(review, "after", "shop-web-blue");
        web["spec"]["template"]["spec"]["containers"][0]["readinessProbe"] = Value::Null;
    });
    finds(&found, "readiness", Level::Caution, "shop-web-blue");

    let found = judged(|review| {
        object(review, "after", "shop-api")["spec"]["template"]["spec"]["nodeSelector"] =
            json!({"cloud.google.com/gke-nodepool": "gpu"});
    });
    finds(&found, "placement", Level::Unknown, "gke-nodepool=gpu");

    let scaler = |most: u32| {
        json!({"apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler", "metadata": {"name": "web"},
        "spec": {"scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "shop-web-blue"}, "minReplicas": 2, "maxReplicas": most}})
    };
    let found = judged(|review| {
        add(review, "before", scaler(9));
        add(review, "after", scaler(6));
        let objects = &mut review["live"]["known"];
        object(objects, "objects", "shop-web-blue")["spec"]["replicas"] = 5.into();
    });
    finds(&found, "autoscaler", Level::Caution, "いま 5 台 → 3 台");
    finds(&found, "autoscaler", Level::Caution, "maxReplicas");

    let found = judged(|review| {
        add(
            review,
            "hooks",
            json!({"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": "migrate", "annotations": {"helm.sh/hook": "pre-upgrade"}}}),
        );
    });
    finds(&found, "hooks", Level::Note, "適用の前: Job/migrate");

    let found = judged(|review| {
        object(review, "after", "shop-worker")["spec"]["replicas"] = 0.into();
    });
    finds(&found, "stop", Level::Caution, "shop-worker が止まります");

    let found = judged(|review| {
        let api = object(review, "after", "shop-api");
        api["spec"]["template"]["spec"]["containers"][0]["image"] = "example.com/api:latest".into();
    });
    finds(&found, "image", Level::Caution, "example.com/api:latest");
}
