//! Who accepted what before a change was applied.

use std::collections::BTreeSet;

use jiff::Timestamp;
use serde::Serialize;

use crate::{
    assess::{Finding, Verdict},
    collect::InputDigest,
    review::Review,
};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Record {
    pub reviewer: String,
    pub reviewed_at: Timestamp,
    pub change: String,
    pub inputs: Vec<InputDigest>,
    pub acknowledged: Vec<String>,
    pub command: String,
}

/// The points a person has ticked off, by `Finding::key`.
#[derive(Debug, Clone, Default)]
pub struct Acknowledged(BTreeSet<String>);

impl Acknowledged {
    pub fn toggle(&mut self, finding: &Finding) {
        let key = finding.key();
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
    }

    pub fn contains(&self, finding: &Finding) -> bool {
        self.0.contains(&finding.key())
    }

    pub fn missing(&self, review: &Review) -> usize {
        review
            .findings
            .iter()
            .filter(|finding| finding.level.needs_ack() && !self.contains(finding))
            .count()
    }
}

/// The record, or why there is none yet. The command is only handed out here.
pub fn approve(review: &Review, acknowledged: &Acknowledged, reviewer: &str) -> Result<Record, String> {
    if review.verdict == Verdict::Stop {
        return Err("「停止」の項目があるため適用できません".to_owned());
    }
    if review.verdict == Verdict::NoChange {
        return Err("適用する変更がありません".to_owned());
    }
    if reviewer.trim().is_empty() {
        return Err("確認した人の名前を入れてください".to_owned());
    }
    let missing = acknowledged.missing(review);
    if missing > 0 {
        return Err(format!("確認していない項目が {missing} 件あります"));
    }
    if let Some(reason) = review.changed_inputs().into_iter().next() {
        return Err(format!("{reason}。確認し直してください"));
    }
    Ok(Record {
        reviewer: reviewer.trim().to_owned(),
        reviewed_at: Timestamp::now(),
        change: review.headline.clone(),
        inputs: review.inputs.clone(),
        acknowledged: review
            .findings
            .iter()
            .filter(|finding| finding.level.needs_ack())
            .map(|finding| finding.title.clone())
            .collect(),
        command: review.command.clone(),
    })
}
