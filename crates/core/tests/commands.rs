//! The command `record::approve` hands out, and when it refuses to.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use cutover_core::{
    collect::{Change, Snapshot},
    live::Fetched,
    record::{self, Acknowledged, Record, open_point},
    recording::Recording,
    report,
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

fn approve(review: &Review) -> Result<Record, String> {
    let mut acknowledged = Acknowledged::default();
    for finding in &review.findings {
        acknowledged.toggle(finding);
    }
    record::approve(review, &acknowledged, "運用 太郎")
}

#[test]
fn an_upgrade_names_everything_that_was_reviewed() {
    assert_eq!(
        approve(&cutover(&["relay.replicas=2"], true))
            .unwrap()
            .command,
        "helm upgrade moqt '/work/chart dir' --kube-context kind-cutover-e2e --namespace moqt \
         --reset-values --values /work/values.yaml --set relay.replicas=2"
    );
}

#[test]
fn a_first_release_is_installed() {
    let command = approve(&cutover(&[], false)).unwrap().command;
    assert!(command.starts_with("helm install moqt "), "{command}");
    assert!(!command.contains("--reset-values"), "{command}");
}

#[test]
fn a_secret_that_was_not_kept_cannot_be_applied() {
    let review = cutover(&["auth.token=‹非表示›"], true);
    let reason = open_point(&review, &Acknowledged::default(), "").unwrap();
    assert!(reason.contains("--set の秘密"), "{reason}");
    assert_eq!(approve(&review).unwrap_err(), reason);
}

#[test]
fn a_record_says_who_when_and_what() {
    let review = cutover(&[], true);
    let mut record = approve(&review).unwrap();
    record.reviewed_at = "2026-07-02T12:00:00Z".parse().unwrap();
    for text in [
        report::markdown(&review, Some(&record)),
        report::html(&review, Some(&record)),
    ] {
        let section = text.split("確認の記録").nth(1).unwrap();
        for part in [
            "運用 太郎",
            "2026-07-0",
            env!("CARGO_PKG_VERSION"),
            "helm upgrade moqt",
        ] {
            assert!(section.contains(part), "{part} is not in {section}");
        }
        for finding in review
            .findings
            .iter()
            .filter(|finding| finding.level.needs_ack())
        {
            assert!(section.contains(&finding.title), "{}", finding.title);
        }
    }
}
