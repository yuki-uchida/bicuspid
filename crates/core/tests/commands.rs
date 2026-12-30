//! The command `record::approve` hands out, and when it refuses to.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use std::path::PathBuf;

use bicuspid_core::{
    assess::Level,
    collect::{Change, InputDigest, Snapshot, checksums, guarded},
    config::Terraform,
    live::Fetched,
    record::{self, Acknowledged, Record, open_point},
    recording::Recording,
    report,
    review::Review,
};

/// A cutover whose chart and values are files of this machine.
struct Desk(tempfile::TempDir);

impl Desk {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("a desk").tempdir().unwrap();
        std::fs::create_dir(dir.path().join("chart")).unwrap();
        std::fs::write(dir.path().join("chart/Chart.yaml"), "name: x").unwrap();
        // These two sort differently as text and as paths.
        std::fs::create_dir(dir.path().join("chart/a")).unwrap();
        std::fs::write(dir.path().join("chart/a/b.yaml"), "a: 1").unwrap();
        std::fs::write(dir.path().join("chart/a.yaml"), "a: 1").unwrap();
        std::fs::write(dir.path().join("values.yaml"), "a: 1").unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn snapshot(&self, set: &[&str]) -> Snapshot {
        let recording = Recording::parse(include_str!("recordings/moved.jsonl")).unwrap();
        let mut snapshot = recording.review.unwrap();
        snapshot.is_fresh = true;
        let (chart, values) = (self.path("chart"), self.path("values.yaml"));
        snapshot.digests = [&chart, &values]
            .map(|path| InputDigest::of(path).unwrap())
            .into();
        snapshot.change = Change::Upgrade {
            chart,
            values: vec![values],
            set: set.iter().map(ToString::to_string).collect(),
        };
        snapshot
    }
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
    let desk = Desk::new();
    let command = approve(&desk.snapshot(&["relay.replicas=2"]).review())
        .unwrap()
        .command;
    let dir = desk.0.path().display();
    assert_eq!(
        command,
        format!(
            "helm upgrade moqt '{dir}/chart' --kube-context kind-bicuspid-e2e --kube-apiserver https://127.0.0.1:56112 --namespace moqt \
             --reset-values --values '{dir}/values.yaml' --set relay.replicas=2"
        )
    );
}

#[test]
fn a_first_release_is_installed() {
    let desk = Desk::new();
    let mut snapshot = desk.snapshot(&[]);
    let Fetched::Known(live) = &mut snapshot.live else {
        panic!("the cluster is in the recording")
    };
    live.release.revision = 0;
    let command = approve(&snapshot.review()).unwrap().command;
    assert!(command.starts_with("helm install moqt "), "{command}");
    assert!(!command.contains("--reset-values"), "{command}");
}

#[test]
fn a_secret_that_was_not_kept_cannot_be_applied() {
    let desk = Desk::new();
    let review = desk.snapshot(&["auth.token=‹非表示›"]).review();
    let reason = open_point(&review, &Acknowledged::default(), "").unwrap();
    assert!(reason.contains("--set の秘密"), "{reason}");
    assert_eq!(approve(&review).unwrap_err(), reason);
}

/// Anyone may have edited the file, and its digests with it.
#[test]
fn a_saved_review_is_not_applied() {
    let saved = serde_json::to_string(&Desk::new().snapshot(&[])).unwrap();
    let reason = approve(&Snapshot::parse(&saved).unwrap().review()).unwrap_err();
    assert!(reason.contains("保存した確認"), "{reason}");
}

#[test]
fn a_file_that_changed_since_is_not_applied() {
    let desk = Desk::new();
    let review = desk.snapshot(&[]).review();
    std::fs::write(desk.path("values.yaml"), "a: 2").unwrap();
    let reason = approve(&review).unwrap_err();
    assert!(reason.contains("values.yaml が変わりました"), "{reason}");
}

/// The operator may wait an hour before they run it.
#[test]
fn the_command_refuses_a_file_that_changed_since() {
    let desk = Desk::new();
    let sums = desk.path("it's.sha256");
    let inputs = desk.snapshot(&[]).digests;
    std::fs::write(&sums, checksums(&inputs).unwrap()).unwrap();
    let run = || {
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &guarded("echo applied", &sums, &inputs)])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(run(), "applied\n");
    // Somebody only looked at the chart.
    std::fs::write(desk.path("chart/.DS_Store"), "x").unwrap();
    assert_eq!(run(), "applied\n");
    std::fs::write(desk.path("values.yaml"), "a: 2").unwrap();
    let said = run();
    assert!(said.contains("values.yaml: FAILED") && !said.contains("applied"));
    std::fs::write(desk.path("values.yaml"), "a: 1").unwrap();
    assert_eq!(run(), "applied\n");
    // A pull can add a file and change none.
    std::fs::write(desk.path("chart/new.yaml"), "a: 1").unwrap();
    let said = run();
    assert!(said.contains("FAILED") && !said.contains("applied"));
}

/// The plan would also apply what this review does not show.
#[test]
fn the_release_of_a_larger_plan_is_not_applied_alone() {
    let desk = Desk::new();
    let plan = desk.path("tfplan");
    std::fs::write(&plan, "plan").unwrap();
    let mut snapshot = desk.snapshot(&[]);
    snapshot.digests.push(InputDigest::of(&plan).unwrap());
    snapshot.change = Change::Terraform {
        settings: Terraform {
            dir: "/infra".into(),
            plan: None,
            log: None,
        },
        plan: plan.clone(),
    };
    assert_eq!(
        approve(&snapshot.review()).unwrap().command,
        format!("terraform -chdir=/infra apply '{}'", plan.display())
    );
    // The plan is only as good as the state it was made on.
    let stale = |snapshot: &Snapshot| {
        let findings = snapshot.review().findings;
        let finding = findings.iter().find(|one| one.rule == "stale-plan");
        finding.map(|finding| finding.level)
    };
    assert_eq!(stale(&snapshot), Some(Level::Unknown));
    snapshot.plan_is_latest = Some(Fetched::Known(true));
    assert_eq!(stale(&snapshot), None);
    snapshot.plan_has_more = true;
    let reason = approve(&snapshot.review()).unwrap_err();
    assert!(reason.contains("リリースのほかも変えます"), "{reason}");
    snapshot.plan_is_latest = Some(Fetched::Known(false));
    let reason = approve(&snapshot.review()).unwrap_err();
    assert!(reason.contains("停止"), "{reason}");
}

#[test]
fn a_record_says_who_when_and_what() {
    let desk = Desk::new();
    let review = desk.snapshot(&[]).review();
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
