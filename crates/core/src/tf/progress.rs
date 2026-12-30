//! Follows `terraform apply -json` through the log it writes.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;

use crate::{
    object::hide_text,
    watch::{Event, EventKind, Step, StepKind, StepState},
};

/// Terraform reports on whatever is in progress every 10 s, so a longer
/// silence means that nobody writes the log any more.
const SILENCE_SECS: i64 = 35;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Progress {
    /// In the order Terraform names them, by address.
    pub steps: Vec<(String, Step)>,
    pub events: Vec<Event>,
    pub last_at: Option<Timestamp>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    #[default]
    Waiting,
    Running,
    Done,
    /// What was done before the failure stays.
    Failed,
}

struct Resource {
    planned: String,
    completed: BTreeSet<String>,
    state: StepState,
    detail: String,
}

fn action(name: &str) -> &'static str {
    match name {
        "create" => "作成",
        "update" => "変更",
        "delete" => "削除",
        "replace" => "作り直し",
        "import" => "取り込み",
        "read" => "読み取り",
        _ => "処理",
    }
}

fn seconds(value: &Value) -> String {
    match value.as_u64().unwrap_or(0) {
        short @ 0..60 => format!("{short} 秒"),
        long => format!("{} 分 {} 秒", long / 60, long % 60),
    }
}

impl Progress {
    /// `text` is the log so far; its last line may still be half written.
    pub fn parse(text: &str) -> Self {
        let mut order: Vec<String> = Vec::new();
        let mut resources: BTreeMap<String, Resource> = BTreeMap::new();
        let mut progress = Self::default();
        let mut failed = false;
        for message in text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            let kind = message["type"].as_str().unwrap_or_default();
            if kind == "version" {
                // A second run in the same file starts over.
                order.clear();
                resources.clear();
                progress = Self {
                    outcome: Outcome::Running,
                    ..Self::default()
                };
                failed = false;
            }
            let at: Option<Timestamp> = message["@timestamp"]
                .as_str()
                .and_then(|text| text.parse().ok());
            progress.last_at = at.or(progress.last_at);
            let mut event = |kind, text: String| {
                if let Some(at) = at {
                    progress.events.push(Event { at, kind, text });
                }
            };
            let about = if kind == "planned_change" {
                &message["change"]
            } else {
                &message["hook"]
            };
            let doing = about["action"].as_str().unwrap_or_default();
            if let Some(address) = about["resource"]["addr"].as_str() {
                let resource = resources.entry(address.to_owned()).or_insert_with(|| {
                    order.push(address.to_owned());
                    Resource {
                        planned: doing.to_owned(),
                        completed: BTreeSet::new(),
                        state: StepState::Waiting,
                        detail: format!("{}を待っています", action(doing)),
                    }
                });
                match kind {
                    "apply_start" => {
                        resource.state = StepState::Doing;
                        resource.detail = format!("{}中", action(doing));
                        event(
                            EventKind::Progress,
                            format!("{address} の{}を開始", action(doing)),
                        );
                    }
                    "apply_progress" => {
                        resource.detail = format!(
                            "{}中（{}）",
                            action(doing),
                            seconds(&about["elapsed_seconds"])
                        );
                    }
                    "apply_complete" => {
                        resource.completed.insert(doing.to_owned());
                        let half = resource.planned == "replace" && resource.completed.len() < 2;
                        resource.state = if half {
                            StepState::Doing
                        } else {
                            StepState::Done
                        };
                        resource.detail = format!(
                            "{}が完了（{}）",
                            action(doing),
                            seconds(&about["elapsed_seconds"])
                        );
                        event(
                            EventKind::Done,
                            format!("{address} の{}が完了", action(doing)),
                        );
                    }
                    "apply_errored" => {
                        resource.state = StepState::Problem;
                        resource.detail = format!("{}に失敗", action(doing));
                        failed = true;
                        event(
                            EventKind::Problem,
                            format!("{address} の{}に失敗", action(doing)),
                        );
                    }
                    _ => {}
                }
            }
            match kind {
                "diagnostic" if message["diagnostic"]["severity"] == "error" => {
                    failed = true;
                    let part = |name: &str| {
                        message["diagnostic"][name]
                            .as_str()
                            .unwrap_or_default()
                            .trim()
                            .to_owned()
                    };
                    let text = hide_text(&format!("{} {}", part("summary"), part("detail")));
                    event(EventKind::Problem, format!("エラー: {}", text.trim()));
                }
                "change_summary" if message["changes"]["operation"] == "apply" => {
                    progress.outcome = Outcome::Done;
                    event(EventKind::Done, "Terraform の適用が完了".to_owned());
                }
                _ => {}
            }
        }
        // A failed apply has no summary: it ends once nothing is in progress.
        if failed
            && resources
                .values()
                .all(|resource| resource.state != StepState::Doing)
        {
            progress.outcome = Outcome::Failed;
        }
        progress.steps = order
            .into_iter()
            .filter_map(|address| {
                let resource = resources.remove(&address)?;
                let step = Step {
                    kind: StepKind::Resource,
                    title: format!("{address} を{}", action(&resource.planned)),
                    state: resource.state,
                    detail: resource.detail,
                };
                Some((address, step))
            })
            .collect();
        progress
    }

    pub fn state_of(&self, address: &str) -> Option<&Step> {
        self.steps
            .iter()
            .find(|(candidate, _)| candidate == address)
            .map(|(_, step)| step)
    }

    /// The log stopped in the middle, so how far the apply came is not known.
    pub fn is_silent(&self, now: Timestamp) -> bool {
        self.outcome == Outcome::Running
            && self
                .last_at
                .is_some_and(|last| now.duration_since(last).as_secs() > SILENCE_SECS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by Terraform 1.17.3 while one resource failed.
    const LOG: &str = include_str!("../../tests/terraform/apply-failed.jsonl");

    fn until(wanted: &str) -> Progress {
        let end = LOG.find(wanted).unwrap();
        Progress::parse(&LOG[..end])
    }

    #[test]
    fn a_replacement_is_done_only_after_both_halves() {
        let halfway = until("terraform_data.slow: Creating...");
        assert_eq!(
            halfway.state_of("terraform_data.slow").unwrap().state,
            StepState::Doing
        );
        assert_eq!(halfway.outcome, Outcome::Running);
        assert_eq!(
            Progress::parse(LOG)
                .state_of("terraform_data.slow")
                .unwrap()
                .state,
            StepState::Done
        );
    }

    #[test]
    fn a_failure_is_shown_with_its_reason() {
        // While something else is still being created, the apply goes on.
        assert_eq!(
            until("terraform_data.slow: (local-exec) Provisioning complete").outcome,
            Outcome::Running
        );
        let end = Progress::parse(LOG);
        assert_eq!(end.outcome, Outcome::Failed);
        assert_eq!(
            end.state_of("terraform_data.refused[0]").unwrap().state,
            StepState::Problem
        );
        assert!(
            end.events
                .iter()
                .any(|event| event.text.contains("quota exceeded"))
        );
    }

    #[test]
    fn a_log_that_stops_is_not_taken_for_a_running_apply() {
        let stopped = until("terraform_data.slow: (local-exec) Provisioning complete");
        let last = stopped.last_at.unwrap();
        assert!(!stopped.is_silent(last + jiff::SignedDuration::from_secs(12)));
        assert!(stopped.is_silent(last + jiff::SignedDuration::from_secs(60)));
        assert!(!Progress::parse(LOG).is_silent(last + jiff::SignedDuration::from_secs(600)));
        assert_eq!(Progress::parse("").outcome, Outcome::Waiting);
    }
}
