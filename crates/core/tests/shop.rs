//! `examples/shop` on a real cluster: an Ingress, Deployments, a database and
//! requests counted by Prometheus. Recorded with `cutover watch --save` while
//! Helm applied `values/2-api.yaml`, `3-green.yaml` and `4-switch.yaml`.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use cutover_core::{
    assess::{Assessment, Level, Verdict},
    map::{Map, Role},
    object::ObjectId,
    recording::Recording,
    scene::story,
    watch::{StepState, Watch},
};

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
