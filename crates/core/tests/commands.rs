//! The command `record::approve` hands out, and when it refuses to.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use cutover_core::{
    collect::{Change, Snapshot},
    live::Fetched,
    record::{self, Acknowledged, open_point},
    recording::Recording,
    review::Review,
};

fn cutover(set: &[&str], installed: bool) -> Review {
    let recording = Recording::parse(include_str!("recordings/moved.jsonl")).unwrap();
    let mut snapshot: Snapshot = recording.review.unwrap();
    // The chart and the values are not on this machine.
    snapshot.digests.clear();
    snapshot.change = Change::Upgrade {
        chart: "/work/chart dir".into(),
        values: vec!["/work/values.yaml".into()],
        set: set.iter().map(ToString::to_string).collect(),
    };
    if !installed {
        let Fetched::Known(live) = &mut snapshot.live else {
            panic!("the cluster is in the recording")
        };
        live.release.revision = 0;
    }
    snapshot.review()
}

fn approve(review: &Review) -> Result<String, String> {
    let mut acknowledged = Acknowledged::default();
    for finding in &review.findings {
        acknowledged.toggle(finding);
    }
    record::approve(review, &acknowledged, "運用 太郎").map(|record| record.command)
}

#[test]
fn an_upgrade_names_everything_that_was_reviewed() {
    assert_eq!(
        approve(&cutover(&["relay.replicas=2"], true)).unwrap(),
        "helm upgrade moqt '/work/chart dir' --kube-context kind-cutover-e2e --namespace moqt \
         --reset-values --values /work/values.yaml --set relay.replicas=2"
    );
}

#[test]
fn a_first_release_is_installed() {
    let command = approve(&cutover(&[], false)).unwrap();
    assert!(command.starts_with("helm install moqt "), "{command}");
    assert!(!command.contains("--reset-values"), "{command}");
}

#[test]
fn a_secret_that_was_not_kept_cannot_be_applied() {
    let review = cutover(&["auth.token=‹非表示›"], true);
    let reason = open_point(&review, &Acknowledged::default(), "").unwrap();
    assert!(reason.contains("--set の秘密"), "{reason}");
    assert_eq!(approve(&review), Err(reason));
}
