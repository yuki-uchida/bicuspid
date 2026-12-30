//! `bicuspid` as a terminal or a CI job runs it, against programs that answer
//! what a real cluster answered after step 1 of an update.

#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// The content of every Secret in the recorded answers, plain and in base64.
const SECRETS: [&str; 2] = ["PLANTED-SECRET", "UExBTlRFRC1TRUNSRVQ"];

struct Team {
    folder: tempfile::TempDir,
}

impl Team {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path();
        std::fs::create_dir(at.join("chart")).unwrap();
        std::fs::write(at.join("chart/Chart.yaml"), "name: moq-wasm\n").unwrap();
        // The recorded rendering that `helm template` answers with.
        std::fs::write(at.join("next.yaml"), "# after\n").unwrap();
        std::fs::write(at.join("same.yaml"), "# before\n").unwrap();
        let team = Self { folder };
        team.configure("server = \"https://127.0.0.1:6443\"\n");
        team
    }

    fn configure(&self, more: &str) {
        std::fs::write(
            self.path("bicuspid.toml"),
            format!(
                "schema = 1\n[[environment]]\nname = \"production\"\nlabel = \"東京本番\"\n\
                 production = true\ncontext = \"gke\"\nnamespace = \"moqt\"\nrelease = \"moqt\"\n\
                 chart = \"chart\"\nvalues = [\"next.yaml\"]\n{more}\
                 [environment.load]\nsource = \"moq-wasm\"\n"
            ),
        )
        .unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn run_with(&self, programs: &Path, arguments: &[&str]) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_bicuspid"))
            .args(arguments)
            .current_dir(self.folder.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", programs.to_str().unwrap()),
            )
            .env("HOME", self.folder.path())
            .env("SHELL", "/bin/sh")
            .env_remove("BICUSPID_CONFIG")
            .output()
            .unwrap();
        for secret in SECRETS {
            assert!(!text(&output).contains(secret), "{arguments:?}");
        }
        output
    }

    fn run(&self, arguments: &[&str]) -> Output {
        let programs = concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/cluster/bin");
        self.run_with(Path::new(programs), arguments)
    }
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

#[track_caller]
fn expect(output: &Output, code: i32, words: &[&str]) {
    let text = text(output);
    assert_eq!(output.status.code(), Some(code), "{text}");
    for word in words {
        assert!(text.contains(word), "no {word} in\n{text}");
    }
}

#[test]
fn status_shows_who_serves_whom() {
    expect(
        &Team::new().run(&["status"]),
        0,
        &[
            "東京本番",
            "入口 moqt-relay → moqt-relay",
            "moqt-relay（接続を受ける）",
            "moqt-relay-next（待機）",
            "11 セッション",
        ],
    );
}

#[test]
fn check_tells_ci_what_a_person_has_to_look_at() {
    let team = Team::new();
    let output = team.run(&["check", "--save", "review.json"]);
    // The public names of the recorded cluster cannot be resolved from here.
    expect(
        &output,
        3,
        &[
            "moqt-relay から moqt-relay-next へ切り替え",
            "未確認",
            "戻すとき",
        ],
    );
    // Only a person who has accepted the open points gets the command.
    assert!(!text(&output).contains("--kube-context"));

    let saved = std::fs::read_to_string(team.path("review.json")).unwrap();
    for secret in SECRETS {
        assert!(!saved.contains(secret));
    }
    // It opens without a cluster, in every format.
    let nothing = team.path("no-programs");
    for format in ["text", "json", "markdown", "html"] {
        let arguments = ["check", "--snapshot", "review.json", "--format", format];
        expect(
            &team.run_with(&nothing, &arguments),
            3,
            &["moqt-relay から moqt-relay-next へ切り替え"],
        );
    }
}

#[test]
fn check_without_a_change_is_fine() {
    expect(
        &Team::new().run(&["check", "-f", "same.yaml"]),
        0,
        &[
            "変更はありません",
            "動いている Pod は変わらない",
            "適用するものはありません",
        ],
    );
}

#[test]
fn what_cannot_be_read_is_an_error() {
    let team = Team::new();
    let nothing = team.path("no-programs");
    for command in ["status", "check"] {
        let output = team.run_with(&nothing, &[command]);
        expect(&output, 1, &["エラー"]);
    }
    expect(
        &team.run(&["check", "-f", "missing.yaml"]),
        1,
        &["missing.yaml"],
    );
}

#[test]
fn another_cluster_behind_the_same_context_is_refused() {
    let team = Team::new();
    team.configure("server = \"https://203.0.113.1\"\n");
    expect(&team.run(&["status"]), 1, &["接続先が設定と違います"]);
}

#[test]
fn doctor_checks_everything_a_change_needs() {
    expect(
        &Team::new().run(&["doctor"]),
        0,
        &["kubectl", "helm", "東京本番", "revision"],
    );
}

/// A kubeconfig may point the same name at another cluster one day.
#[test]
fn doctor_wants_production_pinned_to_its_server() {
    let team = Team::new();
    team.configure("");
    expect(
        &team.run(&["doctor"]),
        1,
        &["設定に server がありません", "https://127.0.0.1:6443"],
    );
}

#[test]
fn watch_records_what_it_saw_and_does_not_claim_an_end() {
    let team = Team::new();
    team.run(&["check", "--save", "review.json"]);
    let output = team.run(&[
        "watch",
        "--review",
        "review.json",
        "--save",
        "seen.jsonl",
        "--timeout",
        "1",
    ]);
    expect(&output, 1, &[]);
    let seen = std::fs::read_to_string(team.path("seen.jsonl")).unwrap();
    assert!(seen.lines().count() >= 2);
    for secret in SECRETS {
        assert!(!seen.contains(secret));
    }
    // It never writes over a recording.
    expect(
        &team.run(&["watch", "--save", "seen.jsonl", "--timeout", "1"]),
        1,
        &["すでにあるファイル"],
    );
}
