//! Judges a change before it is applied. A pure function of what was read, so a
//! saved snapshot gives the same verdict anywhere.

mod rules;

pub(crate) use rules::{named_in_goaway, needed_secrets};

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{
    diff::{ObjectChange, diff},
    live::{Endpoint, Fetched, LiveState},
    object::ManifestSet,
    phase::Phase,
    relay::Topology,
    review,
};

pub struct Input<'a> {
    /// What the last Helm revision applied. Empty before the first install.
    pub before: &'a ManifestSet,
    pub after: &'a ManifestSet,
    pub live: &'a Fetched<LiveState>,
    /// The public `host:port` of relays that will take clients.
    pub endpoints: &'a BTreeMap<String, Fetched<Endpoint>>,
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
    /// Cutover could not check this, so a person has to.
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
    /// Where moq-wasm documents this.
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
    pub relays: Vec<RelayFate>,
}

/// What happens to one relay.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RelayFate {
    pub pod: String,
    pub group: String,
    pub fate: Fate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    Keeps,
    Starts,
    /// Stops for good; its clients get GOAWAY.
    Drains,
    /// Stops and comes back; its clients get GOAWAY too.
    Restarts,
}

pub fn assess(input: &Input) -> Assessment {
    let before = Topology::from_manifests(input.before);
    let after = Topology::from_manifests(input.after);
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
        relays: relay_fates(&before, &after),
        phase,
        findings,
        passed,
        changes,
    }
}

fn relay_fates(before: &Topology, after: &Topology) -> Vec<RelayFate> {
    let mut names: Vec<&String> = before.groups.keys().chain(after.groups.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .flat_map(|name| {
            let (old, new) = (before.groups.get(name), after.groups.get(name));
            let count =
                |group: Option<&crate::relay::RelayGroup>| group.map_or(0, |group| group.replicas);
            let same_template = match (old, new) {
                (Some(old), Some(new)) => old.template == new.template,
                _ => false,
            };
            (0..count(old).max(count(new))).filter_map(move |ordinal| {
                let fate = match (ordinal < count(old), ordinal < count(new)) {
                    (true, true) if same_template => Fate::Keeps,
                    (true, true) => Fate::Restarts,
                    (true, false) => Fate::Drains,
                    (false, _) => Fate::Starts,
                };
                Some(RelayFate {
                    pod: new.or(old)?.pod(ordinal),
                    group: name.clone(),
                    fate,
                })
            })
        })
        .collect()
}
