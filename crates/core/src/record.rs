//! Who accepted what before a change was applied.

use std::collections::BTreeSet;

use jiff::Timestamp;
use serde::Serialize;

use crate::{
    assess::{Finding, Verdict},
    collect::{InputDigest, changed_input},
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

/// What a person still has to do before `approve`, apart from the inputs, which
/// take time to read.
pub fn open_point(review: &Review, acknowledged: &Acknowledged, reviewer: &str) -> Option<String> {
    if review.verdict == Verdict::Stop {
        return Some("「停止」の項目があるため適用できません".to_owned());
    }
    if review.verdict == Verdict::NoChange {
        return Some("適用する変更がありません".to_owned());
    }
    if let Err(reason) = review.command {
        return Some(reason.to_owned());
    }
    let missing = acknowledged.missing(review);
    if missing > 0 {
        return Some(format!("確認していない項目が {missing} 件あります"));
    }
    reviewer
        .trim()
        .is_empty()
        .then(|| "確認した人の名前を入れてください".to_owned())
}

/// The record, or why there is none yet. The command is only handed out here.
pub fn approve(
    review: &Review,
    acknowledged: &Acknowledged,
    reviewer: &str,
) -> Result<Record, String> {
    if let Some(reason) = open_point(review, acknowledged, reviewer) {
        return Err(reason);
    }
    if let Some(reason) = changed_input(&review.inputs) {
        return Err(format!("{reason}。確認し直してください"));
    }
    let command = review.command.clone()?;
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
        command,
    })
}
