//! Follows the cluster: what happened between two looks, and how far a change
//! has come.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::Serialize;

use crate::{
    collect::Snapshot,
    live::{LiveState, Pod},
    relay::{RelayGroup, Topology, image_tag},
};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub at: Timestamp,
    pub kind: EventKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Someone applied something.
    Change,
    Progress,
    Done,
    Problem,
}

/// `left` has the sessions of the relays that are gone, by Pod name.
fn events(
    before: &LiveState,
    after: &LiveState,
    left: &BTreeMap<String, Option<u64>>,
) -> Vec<Event> {
    let mut events = Vec::new();
    let mut add = |kind, text: String| {
        events.push(Event {
            at: after.taken_at,
            kind,
            text,
        })
    };

    if before.release.revision != after.release.revision {
        add(
            EventKind::Change,
            format!(
                "Helm が revision {} を適用（{}）",
                after.release.revision, after.release.status
            ),
        );
    } else if before.release.status != after.release.status {
        let kind = if after.release.status == "failed" {
            EventKind::Problem
        } else {
            EventKind::Change
        };
        add(
            kind,
            format!(
                "Helm の状態が {} から {} へ",
                before.release.status, after.release.status
            ),
        );
    }

    let (old, new) = (
        Topology::from_manifests(&before.objects),
        Topology::from_manifests(&after.objects),
    );
    let target = |topology: &Topology| topology.shared.as_ref().map(|shared| shared.group.clone());
    if let (Some(from), Some(to)) = (target(&old), target(&new))
        && from != to
    {
        let name = |group: Option<String>| group.unwrap_or_else(|| "全グループ".to_owned());
        add(
            EventKind::Change,
            format!("共有アドレスの宛先が {} から {} へ", name(from), name(to)),
        );
    }
    for (name, group) in &new.groups {
        let was = old.groups.get(name).map_or(0, |group| group.replicas);
        if was != group.replicas {
            add(
                EventKind::Change,
                format!("{name} の台数の指定が {was} から {} へ", group.replicas),
            );
        }
    }

    pods(before, after, left, &mut add);
    sessions(before, after, &mut add);
    events
}

fn pods(
    before: &LiveState,
    after: &LiveState,
    left: &BTreeMap<String, Option<u64>>,
    add: &mut impl FnMut(EventKind, String),
) {
    // Bots and recording Jobs come and go on their own.
    fn watched(state: &LiveState) -> BTreeMap<&str, &Pod> {
        state
            .pods
            .iter()
            .filter(|pod| !pod.finished)
            .map(|pod| (pod.name.as_str(), pod))
            .collect()
    }
    let (old, new) = (watched(before), watched(after));
    for (name, pod) in &new {
        let was = old.get(name).filter(|was| was.uid == pod.uid);
        match was {
            None => add(
                EventKind::Progress,
                format!("{name} を作成（{}）", image_tag(&pod.image)),
            ),
            Some(was) if !was.terminating && pod.terminating => {
                add(EventKind::Progress, format!("{name} が停止を開始"));
            }
            Some(was) if was.restarts < pod.restarts => {
                add(
                    EventKind::Problem,
                    format!("{name} のコンテナが再起動（{} 回目）", pod.restarts),
                );
            }
            _ => {}
        }
        let was_ready = was.is_some_and(|was| was.ready);
        if pod.ready && !was_ready {
            add(EventKind::Done, format!("{name} が Ready"));
        } else if was_ready && !pod.ready && !pod.terminating {
            add(EventKind::Problem, format!("{name} が Ready でなくなった"));
        }
        if let Some(problem) = &pod.problem
            && was.and_then(|was| was.problem.as_ref()) != Some(problem)
        {
            add(EventKind::Problem, format!("{name}: {problem}"));
        }
    }
    for (name, pod) in &old {
        if new.get(name).is_none_or(|now| now.uid != pod.uid) {
            match left.get(*name) {
                Some(Some(0)) => add(
                    EventKind::Done,
                    format!("{name} が停止（セッションはすべて移動済み）"),
                ),
                Some(Some(left)) => add(
                    EventKind::Problem,
                    format!("{name} が停止（直前に {left} セッションが残っていた）"),
                ),
                Some(None) => add(
                    EventKind::Problem,
                    format!("{name} が停止（セッションが移れたかは不明）"),
                ),
                None => add(EventKind::Progress, format!("{name} が停止")),
            }
        }
    }
}

fn sessions(before: &LiveState, after: &LiveState, add: &mut impl FnMut(EventKind, String)) {
    let (Some(old), Some(new)) = (before.sessions.known(), after.sessions.known()) else {
        return;
    };
    for (relay, now) in new {
        let Some(was) = old.get(relay) else { continue };
        if now.draining && !was.draining {
            add(
                EventKind::Progress,
                format!(
                    "{relay} が GOAWAY を送信（{} セッションを移動中）",
                    now.client_sessions
                ),
            );
        }
        if now.draining && was.client_sessions > 0 && now.client_sessions == 0 {
            add(EventKind::Done, format!("{relay} のセッションがすべて移動"));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub title: String,
    pub state: StepState,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Waiting,
    Doing,
    Done,
    /// Over, but not the way it should have gone.
    DoneBadly,
    /// Cannot tell, which is not the same as done.
    Unknown,
    Problem,
}

/// The sessions of each relay group at one moment, for the chart.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    pub at: Timestamp,
    pub groups: BTreeMap<String, u64>,
}

/// Everything seen since the watch began. What happened to the clients of a
/// relay cannot be read off the cluster once the relay is gone.
#[derive(Debug, Clone)]
pub struct Watch {
    plan: Option<(Topology, Topology)>,
    pub last: LiveState,
    pub samples: Vec<Sample>,
    pub events: Vec<Event>,
    /// The last count of each relay. A relay may leave the registry before its
    /// Pod is gone.
    counts: BTreeMap<String, u64>,
    /// The last look before a Pod was seen stopping, by its uid.
    stopping: BTreeMap<String, Timestamp>,
    /// Sessions relays still had when they went, by group. `None` when a count
    /// was never readable.
    left: BTreeMap<String, Option<u64>>,
    /// The sessions of the old serving groups before the change was applied.
    baseline: Option<u64>,
}

/// Two hours at one look every two seconds.
const MAX_SAMPLES: usize = 3600;

impl Watch {
    pub fn new(first: LiveState, review: Option<&Snapshot>) -> Self {
        let mut watch = Self {
            plan: None,
            samples: vec![sample(&first)],
            events: Vec::new(),
            counts: BTreeMap::new(),
            stopping: BTreeMap::new(),
            left: BTreeMap::new(),
            baseline: None,
            last: first,
        };
        watch.note_counts();
        watch.expect(review);
        watch
    }

    /// Follows this review from now on.
    pub fn expect(&mut self, review: Option<&Snapshot>) {
        self.plan = review.map(|review| {
            (
                Topology::from_manifests(&review.before),
                Topology::from_manifests(&review.after),
            )
        });
        self.left.clear();
        self.baseline = None;
        self.note_baseline();
    }

    fn drain_secs(&self, group: &str) -> Option<u64> {
        let now = Topology::from_manifests(&self.last.objects);
        let before = self.plan.as_ref().map(|(before, _)| before);
        Some(
            now.groups
                .get(group)
                .or_else(|| before?.groups.get(group))?
                .drain_secs,
        )
    }

    fn note_counts(&mut self) {
        let Some(sessions) = self.last.sessions.known() else {
            return;
        };
        self.counts.extend(
            sessions
                .iter()
                .map(|(relay, presence)| (relay.clone(), presence.client_sessions)),
        );
    }

    fn note_baseline(&mut self) {
        if let Some((before, after)) = &self.plan
            && !same_relays(&Topology::from_manifests(&self.last.objects), after)
        {
            self.baseline = before
                .serving()
                .iter()
                .map(|group| self.last.group_sessions(group))
                .sum();
        }
    }

    /// Takes the next look and returns what happened since the last one.
    pub fn push(&mut self, now: LiveState) -> &[Event] {
        for pod in now.pods.iter().filter(|pod| pod.terminating) {
            self.stopping
                .entry(pod.uid.clone())
                .or_insert(self.last.taken_at);
        }
        let mut left = BTreeMap::new();
        // A finished Pod can stay around for a moment.
        let runs = |state: &LiveState, uid: &str| {
            state.pods.iter().any(|pod| pod.uid == uid && !pod.finished)
        };
        for gone in self
            .last
            .pods
            .iter()
            .filter(|pod| !pod.finished && !runs(&now, &pod.uid))
        {
            let count = self.counts.remove(&gone.name);
            let stopping = self.stopping.remove(&gone.uid);
            let Some(group) = &gone.relay_group else {
                continue;
            };
            // A relay stops early only once its last client has moved. The
            // count is up to 5 s old, so it still shows some of them.
            let early = stopping
                .zip(self.drain_secs(group))
                .is_some_and(|(since, drain)| {
                    now.taken_at.duration_since(since).as_secs().unsigned_abs() < drain
                });
            let count = if early { Some(0) } else { count };
            let total = self.left.entry(group.clone()).or_insert(Some(0));
            *total = total.zip(count).map(|(a, b)| a + b);
            left.insert(gone.name.clone(), count);
        }
        let known = self.events.len();
        self.events.extend(events(&self.last, &now, &left));
        if self.samples.len() == MAX_SAMPLES {
            self.samples.remove(0);
        }
        self.samples.push(sample(&now));
        self.last = now;
        self.note_counts();
        self.note_baseline();
        &self.events[known..]
    }

    /// How far the cluster has come towards the reviewed change.
    pub fn steps(&self) -> Vec<Step> {
        let Some((before, after)) = &self.plan else {
            return Vec::new();
        };
        let live = &self.last;
        let mut steps = Vec::new();
        let mut add = |title: String, state, detail: String| {
            steps.push(Step {
                title,
                state,
                detail,
            })
        };

        let applied = same_relays(&Topology::from_manifests(&live.objects), after);
        add(
            "変更を適用".to_owned(),
            if applied {
                StepState::Done
            } else {
                StepState::Waiting
            },
            if applied {
                format!("revision {}", live.release.revision)
            } else {
                "適用を待っています".to_owned()
            },
        );
        for group in after.running() {
            let ready = ready(live, group);
            let problem = live
                .relay_pods(&group.name)
                .filter(|pod| !pod.terminating)
                .find_map(|pod| Some(format!("{}: {}", pod.name, pod.problem.as_ref()?)));
            let done = ready >= group.replicas as usize;
            add(
                format!("{} が全台 Ready", group.name),
                match (done, &problem) {
                    (true, _) => StepState::Done,
                    (false, Some(_)) => StepState::Problem,
                    (false, None) if applied => StepState::Doing,
                    (false, None) => StepState::Waiting,
                },
                problem
                    .filter(|_| !done)
                    .unwrap_or_else(|| format!("{ready} / {} 台", group.replicas)),
            );
        }
        let working = if applied {
            StepState::Doing
        } else {
            StepState::Waiting
        };
        for name in stopped(before, after) {
            let pods = live.relay_pods(name).count();
            let (state, detail) = if pods > 0 {
                match live.group_sessions(name) {
                    Some(0) => (StepState::Done, "残り 0 セッション".to_owned()),
                    Some(left) => (working, format!("残り {left} セッション")),
                    None => (StepState::Unknown, "セッション数を読めません".to_owned()),
                }
            } else {
                match self.left.get(name) {
                    Some(Some(0)) => (StepState::Done, "すべて移ってから停止しました".to_owned()),
                    Some(Some(left)) => (
                        StepState::DoneBadly,
                        format!(
                            "停止の直前に {left} セッションが残っていました。移れずに切断された可能性があります"
                        ),
                    ),
                    _ => (
                        StepState::Unknown,
                        "停止しましたが、移れたかどうかは分かりません".to_owned(),
                    ),
                }
            };
            add(format!("{name} のクライアントが移動"), state, detail);
            add(
                format!("{name} が停止"),
                if pods == 0 { StepState::Done } else { working },
                format!("残り {pods} 台"),
            );
        }
        // Whoever was cut off has to come back on their own.
        let (from, to) = (before.serving(), after.serving());
        if from.is_disjoint(&to) && !to.is_empty() && self.baseline != Some(0) {
            let now: Option<u64> = to.iter().map(|group| live.group_sessions(group)).sum();
            let title = format!(
                "クライアントが {} に接続",
                to.iter().copied().collect::<Vec<_>>().join("・")
            );
            match (now, self.baseline) {
                (Some(now), Some(was)) => add(
                    title,
                    // ponytail: some always leave on their own; ask the team for a better share than 90 % if this misleads.
                    if now * 10 >= was * 9 {
                        StepState::Done
                    } else {
                        working
                    },
                    format!("{now} セッション（切り替え前は {was}）"),
                ),
                _ => add(
                    title,
                    StepState::Unknown,
                    "セッション数を読めません".to_owned(),
                ),
            }
        }
        steps
    }

    /// Whether nothing of the reviewed change is left to wait for.
    pub fn is_finished(&self) -> bool {
        self.plan.as_ref().is_some_and(|(before, after)| {
            same_relays(&Topology::from_manifests(&self.last.objects), after)
                && after
                    .running()
                    .all(|group| ready(&self.last, group) >= group.replicas as usize)
                && stopped(before, after)
                    .iter()
                    .all(|name| self.last.relay_pods(name).count() == 0)
                && !self
                    .steps()
                    .iter()
                    .any(|step| step.state == StepState::Doing)
        })
    }
}

fn sample(state: &LiveState) -> Sample {
    let names: BTreeSet<&String> = state
        .pods
        .iter()
        .filter_map(|pod| pod.relay_group.as_ref())
        .collect();
    Sample {
        at: state.taken_at,
        groups: names
            .into_iter()
            .filter_map(|name| Some((name.clone(), state.group_sessions(name)?)))
            .collect(),
    }
}

fn ready(live: &LiveState, group: &RelayGroup) -> usize {
    live.relay_pods(&group.name)
        .filter(|pod| !pod.terminating && pod.ready && pod.image == group.image)
        .count()
}

fn stopped<'a>(before: &'a Topology, after: &Topology) -> BTreeSet<&'a str> {
    before
        .running()
        .map(|group| group.name.as_str())
        .filter(|name| {
            after
                .groups
                .get(*name)
                .is_none_or(|group| group.replicas == 0)
        })
        .collect()
}

/// The relays of the cluster are specified as the review expects.
fn same_relays(now: &Topology, after: &Topology) -> bool {
    let shape = |topology: &Topology| -> BTreeMap<String, (u32, String)> {
        topology
            .running()
            .map(|group| (group.name.clone(), (group.replicas, group.image.clone())))
            .collect()
    };
    let target = |topology: &Topology| topology.shared.as_ref().map(|shared| shared.group.clone());
    shape(now) == shape(after) && target(now) == target(after)
}
