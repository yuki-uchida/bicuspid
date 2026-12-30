//! Judges a change before it is applied. A pure function of what was read, so a
//! saved snapshot gives the same verdict anywhere.

mod moq_wasm;
mod rules;

pub(crate) use moq_wasm::{drain_secs, hosts_to_probe};
pub(crate) use rules::{autoscaled, needed_secrets};

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{
    diff::{ObjectChange, diff},
    live::{Endpoint, Fetched, LiveState},
    object::{ManifestSet, ObjectId},
    phase::{Phase, is_replaced},
    review,
    topology::Topology,
};

pub struct Input<'a> {
    /// What the last Helm revision applied. Empty before the first install.
    pub before: &'a ManifestSet,
    pub after: &'a ManifestSet,
    pub live: &'a Fetched<LiveState>,
    /// The public `host:port` that clients will be sent to.
    pub endpoints: &'a BTreeMap<String, Fetched<Endpoint>>,
    /// What Helm runs around the change.
    pub hooks: &'a ManifestSet,
    /// The names of the Secrets that exist, of those the Pods need.
    pub secrets: &'a Fetched<BTreeSet<String>>,
    /// Whether the Terraform plan was made on the state as it is now. `None`
    /// without a plan.
    pub plan_is_latest: Option<&'a Fetched<bool>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Applying this breaks something. Fix it first.
    Stop,
    /// Bicuspid could not check this, so a person has to.
    Unknown,
    /// Works as asked, with an effect the operator has to accept.
    Caution,
    /// Worth knowing.
    Note,
}

impl Level {
    pub const ALL: [Self; 4] = [Self::Stop, Self::Unknown, Self::Caution, Self::Note];

    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "停止",
            Self::Unknown => "未確認",
            Self::Caution => "注意",
            Self::Note => "参考",
        }
    }

    /// Whether a person has to tick this off before applying.
    pub fn needs_ack(self) -> bool {
        matches!(self, Self::Unknown | Self::Caution)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    pub level: Level,
    pub title: String,
    /// What happens if this is applied.
    pub impact: String,
    /// What to do about it.
    pub action: String,
    /// The values and observations the finding rests on.
    pub evidence: Vec<String>,
    /// Where this is documented.
    pub source: Option<&'static str>,
}

impl Finding {
    /// Identifies a finding in a review record. The evidence is part of it, so
    /// an acknowledgement does not carry over to a different situation.
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.rule, self.title, self.evidence.join("|"))
    }
}

/// Collects what the rules of one review say.
#[derive(Default)]
pub(crate) struct Report {
    pub findings: Vec<Finding>,
    pub passed: Vec<Passed>,
}

impl Report {
    /// Runs one rule and puts its name on what it says.
    pub fn run(&mut self, name: &'static str, rule: impl FnOnce(&mut Self)) {
        let (findings, passed) = (self.findings.len(), self.passed.len());
        rule(self);
        for finding in &mut self.findings[findings..] {
            finding.rule = name;
        }
        for check in &mut self.passed[passed..] {
            check.rule = name;
        }
    }

    pub fn add(
        &mut self,
        level: Level,
        title: impl Into<String>,
        impact: impl Into<String>,
        action: impl Into<String>,
    ) -> &mut Finding {
        let index = self.findings.len();
        self.findings.push(Finding {
            rule: "",
            level,
            title: title.into(),
            impact: impact.into(),
            action: action.into(),
            evidence: Vec::new(),
            source: None,
        });
        &mut self.findings[index]
    }

    pub fn pass(&mut self, title: impl Into<String>) {
        self.passed.push(Passed {
            rule: "",
            title: title.into(),
        });
    }
}

/// Terraform refuses a plan as stale once anyone has applied something else.
pub(crate) fn plan_state(latest: &Fetched<bool>, report: &mut Report) {
    match latest {
        Fetched::Known(true) => report.pass("plan は、いまの Terraform の状態から作られている"),
        Fetched::Known(false) => {
            report.add(
                Level::Stop,
                "この plan が前提にしている Terraform の状態は、いまの状態と違います",
                "ほかの人が適用したか、別の状態から plan を作っています。この確認は、いまのインフラとの比較になっていません。terraform apply は「Saved plan is stale」と出て失敗します。",
                "terraform plan をやり直して、確認し直します。",
            );
        }
        Fetched::Unavailable(reason) => {
            report
                .add(
                    Level::Unknown,
                    "plan が、いまの Terraform の状態から作られたか分かりません",
                    "plan の後にほかの適用があると、この確認はいまのインフラとの比較になっていません。",
                    "plan の後にだれも適用していないことを確かめます。分からなければ plan を作り直します。",
                )
                .because([reason.clone()]);
        }
    }
}

impl Finding {
    pub(crate) fn because(&mut self, evidence: impl IntoIterator<Item = String>) -> &mut Self {
        self.evidence.extend(evidence);
        self
    }

    pub(crate) fn documented_in(&mut self, source: &'static str) {
        self.source = Some(source);
    }
}

/// A check that ran and found nothing wrong.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Passed {
    pub rule: &'static str,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Something would break.
    Stop,
    /// Applicable once a person has accepted every open point.
    Review,
    Clear,
    /// Before and after are the same.
    NoChange,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "適用しないでください",
            Self::Review => "確認してから適用できます",
            Self::Clear => "適用できます",
            Self::NoChange => "変更はありません",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Assessment {
    pub verdict: Verdict,
    pub phase: Phase,
    pub findings: Vec<Finding>,
    pub passed: Vec<Passed>,
    pub changes: Vec<ObjectChange>,
    pub pods: Vec<PodFate>,
}

/// What happens to one Pod.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PodFate {
    /// Its name, or what to call one that has none yet.
    pub pod: String,
    pub workload: ObjectId,
    pub fate: Fate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    Keeps,
    Starts,
    Stops,
    /// Stops, and a new one comes in its place.
    Replaced,
    /// Some of these stop, and Kubernetes decides which.
    MayStop,
}

pub fn assess(input: &Input) -> Assessment {
    let live = input.live.known();
    let before = Topology::new(input.before, live);
    let after = Topology::new(input.after, live);
    let changes = diff(input.before, input.after);
    let phase = Phase::classify(&before, &after);
    let context = rules::Context {
        input,
        before: &before,
        after: &after,
        changes: &changes,
        phase: &phase,
    };
    let Report {
        mut findings,
        passed,
    } = rules::run(&context);
    findings.sort_by_key(|finding| finding.level);
    Assessment {
        verdict: review::verdict(&findings, !changes.is_empty()),
        pods: fates(&before, &after, live),
        phase,
        findings,
        passed,
        changes,
    }
}

/// The Pods a workload has now, those that are missing included.
fn pods_now(id: &ObjectId, replicas: u32, live: Option<&LiveState>) -> Vec<String> {
    if id.kind == "StatefulSet" {
        return (0..replicas)
            .map(|ordinal| format!("{}-{ordinal}", id.name))
            .collect();
    }
    let mut pods: Vec<_> = live
        .into_iter()
        .flat_map(|live| live.pods_of(id))
        .filter(|pod| !pod.terminating)
        .collect();
    pods.sort_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)));
    let mut names: Vec<String> = pods.into_iter().map(|pod| pod.name.clone()).collect();
    for number in names.len() + 1..=replicas as usize {
        names.push(format!("{} の Pod {number}", id.name));
    }
    names
}

fn fates(before: &Topology, after: &Topology, live: Option<&LiveState>) -> Vec<PodFate> {
    let ids: BTreeSet<&ObjectId> = before
        .workloads
        .keys()
        .chain(after.workloads.keys())
        .collect();
    let mut fates = Vec::new();
    for id in ids {
        let (old, new) = (before.workloads.get(id), after.workloads.get(id));
        let now = old.map_or_else(Vec::new, |old| pods_now(id, old.replicas, live));
        let count = now.len();
        let wanted = new.map_or(0, |new| new.replicas as usize);
        let is_stateful = id.kind == "StatefulSet";
        let first = match old.zip(new).filter(|(old, new)| is_replaced(old, new)) {
            Some((_, new)) if is_stateful => new.partition as usize,
            Some(_) => 0,
            None => usize::MAX,
        };
        for (index, pod) in now.into_iter().enumerate() {
            let fate = match () {
                () if wanted == 0 => Fate::Stops,
                () if index >= first && index < wanted => Fate::Replaced,
                () if index < wanted && (is_stateful || count <= wanted) => Fate::Keeps,
                () if is_stateful || first == 0 => Fate::Stops,
                () => Fate::MayStop,
            };
            fates.push(PodFate {
                pod,
                workload: id.clone(),
                fate,
            });
        }
        for number in count..wanted {
            fates.push(PodFate {
                pod: if is_stateful {
                    format!("{}-{number}", id.name)
                } else {
                    format!("{} の新しい Pod {}", id.name, number - count + 1)
                },
                workload: id.clone(),
                fate: Fate::Starts,
            });
        }
    }
    fates
}
