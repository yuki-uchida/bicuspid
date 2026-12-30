//! Follows the cluster: what happened between two looks, and how far a change
//! has come.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    collect::Snapshot,
    live::{LiveState, Pod, in_short},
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

/// A time in which nobody looked, such as while the cluster did not answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gap {
    /// The last look before it.
    pub since: Timestamp,
    pub reason: String,
}

/// What became of the clients of a relay that is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// It was never Ready, so it had none.
    NeverRan,
    /// The sessions it still had.
    Sessions(u64),
    /// It went while nobody looked, so its last count says nothing.
    Unseen,
    Unknown,
}

/// `left` is about the relays that are gone, by Pod name.
fn events(before: &LiveState, after: &LiveState, left: &BTreeMap<String, Left>) -> Vec<Event> {
    let mut events = Vec::new();
    // The clock of the cluster may be off, but the order of the looks is not.
    let mut add = |kind, at: Option<Timestamp>, text: String| {
        events.push(Event {
            at: at
                .filter(|at| *at > before.taken_at)
                .map_or(after.taken_at, |at| at.min(after.taken_at)),
            kind,
            text,
        })
    };
    let helm = after
        .release
        .updated
        .as_ref()
        .and_then(|updated| updated.parse().ok());

    if before.release.revision != after.release.revision {
        add(
            EventKind::Change,
            helm,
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
            None,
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
            None,
            format!("共有アドレスの宛先が {} から {} へ", name(from), name(to)),
        );
    }
    for (name, group) in &new.groups {
        let was = old.groups.get(name).map_or(0, |group| group.replicas);
        if was != group.replicas {
            add(
                EventKind::Change,
                None,
                format!("{name} の台数の指定が {was} から {} へ", group.replicas),
            );
        }
    }

    pods(before, after, left, &mut add);
    sessions(before, after, &mut add);
    events.sort_by_key(|event| event.at);
    events
}

fn pods(
    before: &LiveState,
    after: &LiveState,
    left: &BTreeMap<String, Left>,
    add: &mut impl FnMut(EventKind, Option<Timestamp>, String),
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
                pod.created_at,
                format!("{name} を作成（{}）", image_tag(&pod.image)),
            ),
            Some(was) if !was.terminating && pod.terminating => {
                add(
                    EventKind::Progress,
                    pod.stopping_at,
                    format!("{name} が停止を開始"),
                );
            }
            Some(was) if was.restarts < pod.restarts => {
                add(
                    EventKind::Problem,
                    None,
                    format!("{name} のコンテナが再起動（{} 回目）", pod.restarts),
                );
            }
            _ => {}
        }
        let was_ready = was.is_some_and(|was| was.ready);
        if pod.ready && !was_ready {
            add(EventKind::Done, pod.ready_at, format!("{name} が Ready"));
        } else if was_ready && !pod.ready && !pod.terminating {
            add(
                EventKind::Problem,
                None,
                format!("{name} が Ready でなくなった"),
            );
        }
        // `ErrImagePull` and `ImagePullBackOff` take turns for as long as it lasts.
        if let Some(problem) = &pod.problem {
            let problem = in_short(problem);
            if was.and_then(|was| was.problem.as_deref()).map(in_short) != Some(problem.clone()) {
                add(EventKind::Problem, None, format!("{name}: {problem}"));
            }
        }
    }
    for (name, pod) in &old {
        if new.get(name).is_none_or(|now| now.uid != pod.uid) {
            match left.get(*name) {
                Some(Left::NeverRan) => add(
                    EventKind::Progress,
                    None,
                    format!("{name} を削除（一度も Ready になっていない）"),
                ),
                Some(Left::Sessions(0)) => add(
                    EventKind::Done,
                    None,
                    format!("{name} が停止（セッションはすべて移動済み）"),
                ),
                Some(Left::Sessions(left)) => add(
                    EventKind::Problem,
                    None,
                    format!("{name} が停止（直前に {left} セッションが残っていた）"),
                ),
                Some(Left::Unseen) => add(
                    EventKind::Progress,
                    None,
                    format!("{name} が、見ていない間に停止（セッションが移れたかは不明）"),
                ),
                Some(Left::Unknown) => add(
                    EventKind::Problem,
                    None,
                    format!("{name} が停止（セッションが移れたかは不明）"),
                ),
                None => add(EventKind::Progress, None, format!("{name} が停止")),
            }
        }
    }
}

fn sessions(
    before: &LiveState,
    after: &LiveState,
    add: &mut impl FnMut(EventKind, Option<Timestamp>, String),
) {
    let (Some(old), Some(new)) = (before.sessions.known(), after.sessions.known()) else {
        return;
    };
    for (relay, now) in new {
        let Some(was) = old.get(relay) else { continue };
        if now.draining && !was.draining {
            add(
                EventKind::Progress,
                None,
                format!(
                    "{relay} が GOAWAY を送信（{} セッションを移動中）",
                    now.client_sessions
                ),
            );
        }
        if now.draining && was.client_sessions > 0 && now.client_sessions == 0 {
            add(
                EventKind::Done,
                None,
                format!("{relay} のセッションがすべて移動"),
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub kind: StepKind,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Apply,
    /// A change nobody reviewed.
    Stranger,
    Start,
    Leave,
    Stop,
    Arrive,
    /// One resource of Terraform.
    Resource,
}

/// The sessions of each relay group at one moment, for the chart.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    pub at: Timestamp,
    pub groups: BTreeMap<String, u64>,
}

/// The reviewed change.
#[derive(Debug, Clone)]
struct Plan {
    before: Topology,
    after: Topology,
    /// `ManifestSet::fingerprint` of what it leads to.
    content: String,
    /// The one it was reviewed on.
    revision: u64,
}

/// Everything seen since the watch began. What happened to the clients of a
/// relay cannot be read off the cluster once the relay is gone.
#[derive(Debug, Clone)]
pub struct Watch {
    plan: Option<Plan>,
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
    /// The cluster has been specified as the review expects. If it no longer
    /// is, somebody changed it again.
    applied: bool,
    /// As many clients as before have been on the new serving groups. Clients
    /// that leave later on their own do not undo that.
    arrived: bool,
    /// Pods that have not been Ready in any look so far, by uid.
    never_ready: BTreeSet<String>,
    /// When nothing of the reviewed change was left to wait for. What the
    /// cluster does after that is no longer the change.
    pub finished_at: Option<Timestamp>,
    /// The last look before that, when nobody looked for a while in between.
    pub finished_since: Option<Timestamp>,
    /// When the relays were no longer as the change left them, for the first
    /// time.
    pub disturbed_at: Option<Timestamp>,
    /// Revisions that hold something else than what was reviewed.
    strangers: BTreeSet<u64>,
    /// Groups that had clients, or may have had.
    served: BTreeSet<String>,
    /// Not over yet.
    gap: Option<Gap>,
    /// From the last look before each to the first look after it.
    pub gaps: Vec<(Timestamp, Timestamp)>,
}

/// Two hours at one look every two seconds.
const MAX_SAMPLES: usize = 3600;

/// With a longer gap between two looks, a Pod may have run unseen.
const GAP_SECS: i64 = 30;

/// A gap this long is worth telling. A shorter one is a single slow answer.
const LONG_GAP_SECS: i64 = 10;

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
            applied: false,
            arrived: false,
            never_ready: first
                .pods
                .iter()
                .filter(|pod| pod.is_stuck())
                .map(|pod| pod.uid.clone())
                .collect(),
            finished_at: None,
            finished_since: None,
            disturbed_at: None,
            strangers: BTreeSet::new(),
            served: BTreeSet::new(),
            gap: None,
            gaps: Vec::new(),
            last: first,
        };
        watch.note_counts();
        watch.expect(review);
        watch
    }

    /// Follows this review from now on, and forgets what happened before it.
    pub fn expect(&mut self, review: Option<&Snapshot>) {
        self.events.clear();
        self.applied = false;
        self.arrived = false;
        self.finished_at = None;
        self.finished_since = None;
        self.disturbed_at = None;
        self.plan = review.map(|review| Plan {
            before: Topology::from_manifests(&review.before),
            after: Topology::from_manifests(&review.after),
            content: review.after.fingerprint(),
            revision: review
                .live
                .known()
                .map_or(self.last.release.revision, |live| live.release.revision),
        });
        self.left.clear();
        self.strangers.clear();
        self.served.clear();
        self.note_counts();
        self.note_stranger();
        self.baseline = None;
        self.note_baseline();
        self.note_end();
    }

    fn drain_secs(&self, group: &str) -> Option<u64> {
        let now = Topology::from_manifests(&self.last.objects);
        let before = self.plan.as_ref().map(|plan| &plan.before);
        Some(
            now.groups
                .get(group)
                .or_else(|| before?.groups.get(group))?
                .drain_secs,
        )
    }

    /// Whether anybody said what a finished watch has to look like.
    pub fn has_review(&self) -> bool {
        self.plan.is_some()
    }

    /// The gap before a look at `now`, when `pause` seconds between two looks
    /// do not explain it: a slow answer, or a computer that slept.
    pub fn missed(&self, now: Timestamp, pause: i64) -> Option<Gap> {
        let since = self.last.taken_at;
        let secs = now.duration_since(since).as_secs();
        (self.gap.is_none() && secs >= pause + LONG_GAP_SECS).then(|| Gap {
            since,
            reason: "応答が遅れたか、読んでいませんでした".to_owned(),
        })
    }

    /// Nobody can look until the next `push`.
    pub fn lose(&mut self, gap: Gap) {
        self.gap.get_or_insert(gap);
    }

    /// Whether Helm applied exactly what was reviewed. `None` when it applied
    /// nothing since, or an older recording does not tell.
    pub fn is_as_reviewed(&self) -> Option<bool> {
        let plan = self.plan.as_ref()?;
        let release = &self.last.release;
        let content = release.content.as_ref()?;
        (release.revision != plan.revision).then(|| *content == plan.content)
    }

    fn note_stranger(&mut self) {
        let revision = self.last.release.revision;
        if self.is_as_reviewed() == Some(false) && self.strangers.insert(revision) {
            self.events.push(Event {
                at: self.last.taken_at,
                kind: EventKind::Problem,
                text: format!("revision {revision} の内容は、確認した変更と違います"),
            });
        }
    }

    fn note_counts(&mut self) {
        for pod in &self.last.pods {
            if let Some(group) = &pod.relay_group
                && self.last.sessions_of(pod) != Some(0)
            {
                self.served.insert(group.clone());
            }
        }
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
        let Some(Plan { before, after, .. }) = &self.plan else {
            return;
        };
        self.applied |= same_relays(&Topology::from_manifests(&self.last.objects), after);
        if !self.applied {
            self.baseline = before
                .serving()
                .iter()
                .map(|group| self.last.group_sessions(group))
                .sum();
        }
    }

    fn note_never_ready(&mut self, now: &LiveState) {
        let gap = now.taken_at.duration_since(self.last.taken_at).as_secs();
        if gap > GAP_SECS {
            self.never_ready.clear();
        }
        for pod in &now.pods {
            if pod.ready {
                self.never_ready.remove(&pod.uid);
            } else if pod.is_stuck()
                || gap <= GAP_SECS && !self.last.pods.iter().any(|old| old.uid == pod.uid)
            {
                self.never_ready.insert(pod.uid.clone());
            }
        }
    }

    fn note_end(&mut self) {
        self.arrived |= matches!(self.arrival(), Some(Arrival { now: Some(now), was: Some(was), .. })
            // ponytail: some always leave on their own; ask the team for a better share than 90 % if this misleads.
            if now * 10 >= was * 9);
        match (self.finished_at, self.is_finished()) {
            (None, true) => self.finished_at = Some(self.last.taken_at),
            (Some(_), false) => {
                self.disturbed_at.get_or_insert(self.last.taken_at);
            }
            _ => {}
        }
    }

    /// Takes the next look and returns what happened since the last one.
    pub fn push(&mut self, now: LiveState) -> &[Event] {
        self.note_never_ready(&now);
        for pod in now.pods.iter().filter(|pod| pod.terminating) {
            self.stopping
                .entry(pod.uid.clone())
                .or_insert(self.last.taken_at);
        }
        let gap = self
            .gap
            .take()
            .map(|gap| (now.taken_at.duration_since(gap.since).as_secs(), gap))
            .filter(|(secs, _)| *secs >= LONG_GAP_SECS);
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
            let fate = match count {
                // The count of an earlier Pod with its name may still be there.
                _ if self.never_ready.remove(&gone.uid) => Left::NeverRan,
                _ if early => Left::Sessions(0),
                _ if gap.is_some() => Left::Unseen,
                Some(count) => Left::Sessions(count),
                None => Left::Unknown,
            };
            let total = self.left.entry(group.clone()).or_insert(Some(0));
            *total = match fate {
                Left::NeverRan => *total,
                Left::Sessions(count) => total.map(|total| total + count),
                Left::Unseen | Left::Unknown => None,
            };
            left.insert(gone.name.clone(), fate);
        }
        let known = self.events.len();
        if let Some((secs, gap)) = &gap {
            self.gaps.push((gap.since, now.taken_at));
            self.events.push(Event {
                at: gap.since,
                kind: EventKind::Problem,
                text: format!(
                    "ここから {secs} 秒間は見ていません（{}）",
                    in_short(gap.reason.lines().next().unwrap_or_default())
                ),
            });
        }
        self.events.extend(events(&self.last, &now, &left));
        if self.samples.len() == MAX_SAMPLES {
            self.samples.remove(0);
        }
        self.samples.push(sample(&now));
        self.last = now;
        self.note_stranger();
        self.note_counts();
        self.note_baseline();
        let was_finished = self.finished_at.is_some();
        self.note_end();
        if !was_finished && self.finished_at.is_some() {
            self.finished_since = gap.map(|(_, gap)| gap.since);
        }
        &self.events[known..]
    }

    /// How far the cluster has come towards the reviewed change.
    pub fn steps(&self) -> Vec<Step> {
        let Some(Plan { before, after, .. }) = &self.plan else {
            return Vec::new();
        };
        let live = &self.last;
        let mut steps = Vec::new();
        let mut add = |kind, title: String, state, detail: String| {
            steps.push(Step {
                kind,
                title,
                state,
                detail,
            })
        };

        let applied = same_relays(&Topology::from_manifests(&live.objects), after);
        let revision = live.release.revision;
        let (state, detail) = match (self.is_as_reviewed(), applied, self.applied) {
            (Some(false), ..) => (
                StepState::Problem,
                format!(
                    "revision {revision} の内容は、確認した変更と違います。だれが何を適用したかを確かめ、「変更」で確認し直します"
                ),
            ),
            (_, true, _) => (StepState::Done, format!("revision {revision}")),
            (_, false, true) => (
                StepState::Problem,
                "適用した後に、リレーの指定が確認した内容から変わりました".to_owned(),
            ),
            (Some(true), ..) => (
                StepState::Doing,
                format!("Helm が revision {revision} を適用しています"),
            ),
            (None, ..) => (StepState::Waiting, "適用を待っています".to_owned()),
        };
        add(StepKind::Apply, "変更を適用".to_owned(), state, detail);
        let earlier: Vec<String> = self
            .strangers
            .iter()
            .filter(|stranger| **stranger != revision)
            .map(ToString::to_string)
            .collect();
        if !earlier.is_empty() {
            add(
                StepKind::Stranger,
                "確認していない適用".to_owned(),
                StepState::DoneBadly,
                format!(
                    "見守っている間に、確認した変更と違う revision {} が適用されました。だれが何を適用したかを確かめます",
                    earlier.join("・")
                ),
            );
        }
        for group in after.running() {
            let ready = ready(live, group);
            let problem = live
                .relay_pods(&group.name)
                .filter(|pod| !pod.terminating)
                .find_map(|pod| Some(format!("{}: {}", pod.name, in_short(pod.problem.as_ref()?))));
            let done = ready >= group.replicas as usize;
            // The relays there now are those of another change.
            if self.is_as_reviewed() == Some(false) && !applied && !done {
                add(
                    StepKind::Start,
                    format!("{} が全台 Ready", group.name),
                    StepState::Unknown,
                    "いまのリレーは、確認した変更のものではないので比べられません".to_owned(),
                );
                continue;
            }
            add(
                StepKind::Start,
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
                    Some(Some(0)) if !self.served.contains(name) => {
                        (StepState::Done, "クライアントはいませんでした".to_owned())
                    }
                    Some(Some(0)) => (StepState::Done, "すべて移ってから停止しました".to_owned()),
                    Some(Some(left)) => (
                        StepState::DoneBadly,
                        format!(
                            "停止の直前に {left} セッションが残っていました。移れずに切断された可能性があります"
                        ),
                    ),
                    _ => (
                        StepState::Unknown,
                        "停止しましたが、移れたかどうかは分かりません。接続先のセッション数で確かめます"
                            .to_owned(),
                    ),
                }
            };
            add(
                StepKind::Leave,
                format!("{name} のクライアントが移動"),
                state,
                detail,
            );
            add(
                StepKind::Stop,
                format!("{name} が停止"),
                if pods == 0 { StepState::Done } else { working },
                format!("残り {pods} 台"),
            );
        }
        // Whoever was cut off has to come back on their own.
        if let Some(Arrival { to, now, was }) = self.arrival() {
            let title = format!("クライアントが {to} に接続");
            match (now, was) {
                (Some(now), Some(was)) => add(
                    StepKind::Arrive,
                    title,
                    if self.arrived {
                        StepState::Done
                    } else {
                        working
                    },
                    format!("{now} セッション（切り替え前は {was}）"),
                ),
                _ => add(
                    StepKind::Arrive,
                    title,
                    StepState::Unknown,
                    "セッション数を読めません".to_owned(),
                ),
            }
        }
        steps
    }

    fn arrival(&self) -> Option<Arrival> {
        let Plan { before, after, .. } = self.plan.as_ref()?;
        let (from, to) = (before.serving(), after.serving());
        (from.is_disjoint(&to) && !to.is_empty() && self.baseline != Some(0)).then(|| Arrival {
            now: to.iter().map(|group| self.last.group_sessions(group)).sum(),
            to: to.into_iter().collect::<Vec<_>>().join("・"),
            was: self.baseline,
        })
    }

    /// Whether nothing of the reviewed change is left to wait for.
    pub fn is_finished(&self) -> bool {
        self.plan
            .as_ref()
            .is_some_and(|Plan { before, after, .. }| {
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

/// The clients of the old serving groups on their way to the new ones.
struct Arrival {
    to: String,
    /// `None` when a count could not be read.
    now: Option<u64>,
    was: Option<u64>,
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
