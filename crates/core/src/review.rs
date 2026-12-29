//! One reviewed change, from Helm or from Terraform, in the shape every screen,
//! report and approval works on.

use jiff::Timestamp;
use serde::Serialize;

use crate::{
    assess::{Finding, Level, Passed, RelayFate, Verdict},
    collect::InputDigest,
    diff::{Action, Effect, FieldChange, ObjectChange},
};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Review {
    pub tool: Tool,
    pub title: String,
    pub environment: String,
    pub production: bool,
    pub taken_at: Timestamp,
    pub verdict: Verdict,
    pub facts: Vec<(&'static str, String)>,
    pub headline: String,
    pub summary: String,
    pub next: String,
    pub way_back: Option<&'static str>,
    pub findings: Vec<Finding>,
    pub passed: Vec<Passed>,
    pub relays: Vec<RelayFate>,
    pub changes: Vec<Row>,
    pub inputs: Vec<InputDigest>,
    /// Not shown on its own: `record::approve` hands it out. Or why this review
    /// cannot lead to one.
    #[serde(skip)]
    pub(crate) command: Result<String, &'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Helm,
    Terraform,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub action: Action,
    pub target: String,
    pub effect: Effect,
    pub fields: Vec<FieldChange>,
}

impl From<ObjectChange> for Row {
    fn from(change: ObjectChange) -> Self {
        Self {
            action: change.action,
            target: change.id.to_string(),
            effect: change.effect,
            fields: change.fields,
        }
    }
}

impl Review {
    pub fn count(&self, level: Level) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.level == level)
            .count()
    }

    /// The inputs that are no longer what was reviewed.
    pub fn changed_inputs(&self) -> Vec<String> {
        self.inputs
            .iter()
            .filter(|input| !input.is_current())
            .map(|input| format!("確認した後に {} が変わりました", input.path.display()))
            .collect()
    }
}

/// What to do now. `usual` is for a change that may be applied.
pub(crate) fn next_step(verdict: Verdict, usual: &str) -> String {
    match verdict {
        Verdict::Stop => "適用せずに、「停止」の項目を直して確認し直します。",
        Verdict::NoChange => "適用するものはありません。",
        Verdict::Review | Verdict::Clear => usual,
    }
    .to_owned()
}

/// With the offset, because a report is read in other places than it is made.
pub(crate) fn time(at: Timestamp) -> String {
    at.to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

/// `changed` is whether there is anything to apply. If not, applying can still
/// undo what somebody did by hand, but the other cautions are about what runs
/// already.
pub(crate) fn verdict(findings: &[Finding], changed: bool) -> Verdict {
    let worst = findings
        .iter()
        .filter(|finding| changed || finding.level <= Level::Unknown || finding.rule == "drift")
        .map(|finding| finding.level)
        .min();
    match worst {
        Some(Level::Stop) => Verdict::Stop,
        None if !changed => Verdict::NoChange,
        Some(Level::Unknown | Level::Caution) => Verdict::Review,
        Some(Level::Note) | None => Verdict::Clear,
    }
}
