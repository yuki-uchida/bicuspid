//! What kind of step a change is, seen by those who connect.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::{
    object::ObjectId,
    topology::{Rollout, Topology, Workload, leads},
};

/// The one thing a change does that matters most to those who connect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Phase {
    /// No release yet.
    Install,
    /// An address that led somewhere leads nowhere.
    Outage { from: Vec<ObjectId> },
    /// New connections go to `to`, and `from` stops.
    Cutover {
        from: Vec<ObjectId>,
        to: Vec<ObjectId>,
    },
    /// New connections go to `to`, and `from` keeps running.
    Switch {
        from: Vec<ObjectId>,
        to: Vec<ObjectId>,
    },
    /// Some of what takes connections stops.
    Shrink { workloads: Vec<ObjectId> },
    /// New Pods take over from old ones, and connections with them.
    Replace {
        workloads: Vec<ObjectId>,
        /// All old Pods stop before the first new one starts.
        at_once: bool,
    },
    /// New workloads start and take connections at once.
    Expand { workloads: Vec<ObjectId> },
    /// The other half of a blue/green pair starts, and nobody reaches it yet.
    Prepare { workloads: Vec<ObjectId> },
    /// The number of Pods that take connections changes.
    Scale { workloads: Vec<ObjectId> },
    /// Only what nobody outside connects to changes.
    Inside { workloads: Vec<ObjectId> },
    /// What runs stays as it is.
    Untouched,
}

fn owned<'a>(ids: impl IntoIterator<Item = &'a ObjectId>) -> Vec<ObjectId> {
    ids.into_iter().cloned().collect()
}

/// The addresses that lead to entirely other workloads afterwards.
fn moves<'a>(
    before: &'a Topology,
    after: &'a Topology,
) -> (BTreeSet<&'a ObjectId>, BTreeSet<&'a ObjectId>) {
    let moved: Vec<_> = leads(before, after)
        .into_iter()
        .filter(|(_, old, new)| !old.is_empty() && !new.is_empty() && old.is_disjoint(new))
        .collect();
    // Those inside, such as one to look at the other half, may well turn the
    // other way at the same time.
    let is_entry = |id: &ObjectId| before.entry(id).is_some();
    let any_entry = moved.iter().any(|(door, ..)| is_entry(&door.id));
    let (mut from, mut to) = (BTreeSet::new(), BTreeSet::new());
    for (door, old, new) in moved {
        if !any_entry || is_entry(&door.id) {
            from.extend(old);
            to.extend(new);
        }
    }
    (from, to)
}

impl Phase {
    pub fn classify(before: &Topology, after: &Topology) -> Self {
        let running = |topology: &'_ Topology| -> BTreeSet<ObjectId> {
            topology
                .running()
                .map(|workload| workload.id.clone())
                .collect()
        };
        let (ran, runs) = (running(before), running(after));
        if ran.is_empty() {
            return if runs.is_empty() {
                Self::Untouched
            } else {
                Self::Install
            };
        }
        let (served, serves) = (before.serving(), after.serving());
        // An entry that goes with what stood behind it was meant to go.
        let cut: BTreeSet<&ObjectId> = before
            .entries
            .iter()
            .filter(|entry| {
                after
                    .entry(&entry.id)
                    .is_some_and(|entry| after.behind(entry).is_empty())
            })
            .flat_map(|entry| before.behind(entry))
            .collect();
        if !cut.is_empty() {
            return Self::Outage { from: owned(cut) };
        }
        if !served.is_empty() && serves.is_empty() {
            return Self::Outage {
                from: owned(served),
            };
        }
        let (from, to) = moves(before, after);
        if !from.is_empty() {
            let stops = from.iter().all(|id| !runs.contains(*id));
            let (from, to) = (owned(from), owned(to));
            return if stops {
                Self::Cutover { from, to }
            } else {
                Self::Switch { from, to }
            };
        }
        let stopped = served.iter().filter(|id| !runs.contains(**id)).copied();
        let stopped = owned(stopped);
        if !stopped.is_empty() {
            return Self::Shrink { workloads: stopped };
        }
        let kept = || {
            ran.intersection(&runs)
                .filter_map(|id| Some((before.workloads.get(id)?, after.workloads.get(id)?)))
        };
        let taking = |changed: &dyn Fn(&Workload, &Workload) -> bool| -> Vec<ObjectId> {
            kept()
                .filter(|(old, new)| serves.contains(&new.id) && changed(old, new))
                .map(|(_, new)| new.id.clone())
                .collect()
        };
        let replaced = taking(&|old, new| is_replaced(old, new));
        if !replaced.is_empty() {
            return Self::Replace {
                at_once: replaced.iter().all(|id| {
                    after
                        .workloads
                        .get(id)
                        .is_some_and(|workload| workload.rollout == Rollout::Recreate)
                }),
                workloads: replaced,
            };
        }
        let started: BTreeSet<&ObjectId> = runs.difference(&ran).collect();
        let expanded: Vec<ObjectId> = owned(started.intersection(&serves).copied());
        if !expanded.is_empty() {
            return Self::Expand {
                workloads: expanded,
            };
        }
        let prepared: Vec<ObjectId> =
            owned(started.iter().filter(|id| after.is_standby(id)).copied());
        if !prepared.is_empty() {
            return Self::Prepare {
                workloads: prepared,
            };
        }
        let scaled = taking(&|old, new| old.replicas != new.replicas);
        if !scaled.is_empty() {
            return Self::Scale { workloads: scaled };
        }
        let inside: BTreeSet<&ObjectId> = before
            .workloads
            .keys()
            .chain(after.workloads.keys())
            .filter(|id| {
                let (old, new) = (before.workloads.get(id), after.workloads.get(id));
                let count = |side: Option<&Workload>| side.map_or(0, |workload| workload.replicas);
                count(old) != count(new)
                    || old.zip(new).is_some_and(|(old, new)| is_replaced(old, new))
            })
            .collect();
        if inside.is_empty() {
            Self::Untouched
        } else {
            Self::Inside {
                workloads: owned(inside),
            }
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Install => "新規インストール".to_owned(),
            Self::Outage { from } => format!("{} につながらなくなる", list(from)),
            Self::Cutover { from, to } => {
                format!(
                    "{} から {} へ切り替え、前の側を止める",
                    list(from),
                    list(to)
                )
            }
            Self::Switch { from, to } => {
                format!("入口を {} から {} へ切り替え", list(from), list(to))
            }
            Self::Shrink { workloads } => format!("接続を受けている {} を止める", list(workloads)),
            Self::Replace {
                workloads,
                at_once: true,
            } => format!("{} を全部止めてから入れ替え", list(workloads)),
            Self::Replace { workloads, .. } => format!("{} を順に入れ替え", list(workloads)),
            Self::Expand { workloads } => {
                format!("{} を追加し、すぐに接続を受ける", list(workloads))
            }
            Self::Prepare { workloads } => format!("切り替え先の {} を用意", list(workloads)),
            Self::Scale { workloads } => format!("{} の台数を変更", list(workloads)),
            Self::Inside { workloads } => {
                format!("内側の {} だけを変更", list(workloads))
            }
            Self::Untouched => "動いている Pod は変わらない".to_owned(),
        }
    }

    /// What those who connect notice.
    pub fn summary(&self) -> &'static str {
        match self {
            Self::Install => "まだだれも接続していません。",
            Self::Outage { .. } => "新しい接続ができなくなります。",
            Self::Cutover { .. } => {
                "新しい接続は新しい側へ向かいます。前の側の Pod は止まるので、そこにつながっている接続は切れます。"
            }
            Self::Switch { .. } => {
                "新しい接続は新しい側へ向かいます。いまの接続は、切れるまで前の側に残ります。"
            }
            Self::Shrink { .. } => "止まる Pod の接続は切れ、つなぎ直すと残る側へ向かいます。",
            Self::Replace { at_once: true, .. } => {
                "前の Pod がすべて止まり、新しい Pod が Ready になるまで、つながりません。"
            }
            Self::Replace { .. } => {
                "前の Pod が少しずつ止まり、そのたびにその Pod の接続が切れます。新しい接続は、Ready の Pod が受けます。"
            }
            Self::Expand { .. } => "新しい Pod は、Ready になるとすぐ接続を受けます。",
            Self::Prepare { .. } => "接続を受けている Pod には触れません。",
            Self::Scale { .. } => {
                "増える Pod は Ready になると接続を受け、減る Pod の接続は切れます。"
            }
            Self::Inside { .. } => {
                "外から直接つながる Pod は変わりません。変わるものを呼び出している側に、影響が出ることがあります。"
            }
            Self::Untouched => "いまの接続に影響する変更はありません。",
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            Self::Install => {
                "適用したら「ライブ」で全台の起動を待ち、入口のアドレスに DNS を向けます。"
            }
            Self::Outage { .. } => "このまま適用せず、values を直します。",
            Self::Cutover { .. } => "適用したら「ライブ」で、前の側が止まり終わるまで見届けます。",
            Self::Switch { .. } => {
                "適用したら「ライブ」で新しい側を確かめます。問題がなければ、別の適用で前の側を止めます。"
            }
            Self::Prepare { .. } => {
                "全台が Ready になったら動きを確かめ、入口を切り替える変更を確認します。"
            }
            Self::Shrink { .. }
            | Self::Replace { .. }
            | Self::Expand { .. }
            | Self::Scale { .. }
            | Self::Inside { .. } => {
                "適用したら「ライブ」で、変わる Pod が Ready になるまで見届けます。"
            }
            Self::Untouched => "適用したら「ライブ」で、Pod が変わらないことを見ます。",
        }
    }

    /// How to return once the change is applied. Nothing where it must not be
    /// applied in the first place.
    pub fn way_back(&self) -> Option<&'static str> {
        match self {
            Self::Outage { .. } | Self::Untouched => None,
            Self::Install => Some("DNS を向ける前なら、helm uninstall してやり直せます。"),
            Self::Prepare { .. } => Some(
                "前の values を確認して適用すれば戻ります。接続を受けている Pod には触れません。",
            ),
            Self::Switch { .. } => Some(
                "前の側が動いている間は、入口の向き先を戻すだけで戻れます。前の values を確認して適用します。",
            ),
            // `helm rollback` points the address at Pods that have yet to
            // start. On a real cluster it had no ready Pod meanwhile.
            Self::Cutover { .. } => Some(
                "helm rollback は使いません。止めた側が起動し終わるまで、入口の先が空になります。先に前の側を起動し、Ready になってから入口を戻します。",
            ),
            Self::Shrink { .. }
            | Self::Replace { .. }
            | Self::Expand { .. }
            | Self::Scale { .. }
            | Self::Inside { .. } => {
                Some("前の values を確認して適用すれば戻ります。そのときも Pod が入れ替わります。")
            }
        }
    }

    /// Whether Pods that take connections stop.
    pub fn cuts_connections(&self) -> bool {
        matches!(
            self,
            Self::Outage { .. }
                | Self::Cutover { .. }
                | Self::Shrink { .. }
                | Self::Replace { .. }
                | Self::Scale { .. }
        )
    }
}

/// Whether applying `new` puts new Pods in the place of the old ones.
pub(crate) fn is_replaced(old: &Workload, new: &Workload) -> bool {
    old.template != new.template
        && old.replicas > 0
        && new.replicas > 0
        && new.rollout != Rollout::OnDelete
        && !(new.is_stateful() && new.partition >= new.replicas)
}

pub(crate) fn list<'a>(ids: impl IntoIterator<Item = &'a ObjectId>) -> String {
    ids.into_iter()
        .map(|id| id.name.as_str())
        .collect::<Vec<_>>()
        .join("・")
}
