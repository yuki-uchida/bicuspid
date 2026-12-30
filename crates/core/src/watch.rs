//! Follows the cluster: what happened between two looks, and how far a change
//! has come.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    assess::{autoscaled, drain_secs},
    collect::Snapshot,
    live::{LiveState, Pod, in_short},
    map::Map,
    object::{ManifestSet, ObjectId},
    phase::{is_replaced, list},
    scene::Scene,
    topology::{Topology, Workload, version},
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

/// What a Pod that is gone still carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// It was never Ready, so it carried nothing.
    NeverRan,
    /// It had handed everything over.
    Moved,
    /// Its last count.
    Count(u64),
    /// It went while nobody looked, so its last count says nothing.
    Unseen,
    Unknown,
}

/// A Pod whose load is counted and that is gone.
#[derive(Debug, Clone, Copy)]
struct Gone {
    left: Left,
    /// It waits for its clients to move before it stops.
    hands_over: bool,
}

/// `gone` is by Pod name.
fn events(
    (before, old): (&LiveState, &Topology),
    (after, new): (&LiveState, &Topology),
    gone: &BTreeMap<String, Gone>,
) -> Vec<Event> {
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

    let was_behind: BTreeMap<_, _> = old
        .entries
        .iter()
        .map(|entry| (&entry.id, old.behind(entry)))
        .collect();
    for entry in &new.entries {
        let behind = new.behind(entry);
        if let Some(was) = was_behind.get(&entry.id)
            && *was != behind
        {
            let name = |ids: &BTreeSet<&ObjectId>| match ids.is_empty() {
                true => "なし".to_owned(),
                false => list(ids.iter().copied()),
            };
            add(
                EventKind::Change,
                None,
                format!(
                    "入口 {} の先が {} から {} へ",
                    entry.id.name,
                    name(was),
                    name(&behind)
                ),
            );
        }
    }
    for (id, workload) in &new.workloads {
        let was = old.workloads.get(id).map_or(0, |old| old.replicas);
        if was != workload.replicas {
            add(
                EventKind::Change,
                None,
                format!(
                    "{} の台数の指定が {was} から {} へ",
                    id.name, workload.replicas
                ),
            );
        }
    }

    pods(before, after, gone, &mut add);
    load(before, after, &mut add);
    events.sort_by_key(|event| event.at);
    events
}

fn pods(
    before: &LiveState,
    after: &LiveState,
    gone: &BTreeMap<String, Gone>,
    add: &mut impl FnMut(EventKind, Option<Timestamp>, String),
) {
    // What a Job started ends on its own.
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
                format!("{name} を作成（{}）", version(&pod.image)),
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
    let measure = after.load.as_ref().map_or("", |load| &load.name);
    for (name, _) in old
        .iter()
        .filter(|(name, pod)| new.get(*name).is_none_or(|now| now.uid != pod.uid))
    {
        let gone = gone.get(*name);
        let worry = match gone {
            Some(gone) if gone.hands_over => EventKind::Problem,
            _ => EventKind::Progress,
        };
        let (kind, text) = match gone.map(|gone| gone.left) {
            None => (EventKind::Progress, format!("{name} が停止")),
            Some(Left::NeverRan) => (
                EventKind::Progress,
                format!("{name} を削除（一度も Ready になっていない）"),
            ),
            Some(Left::Moved) => (
                EventKind::Done,
                format!("{name} が停止（{measure}はすべて移動済み）"),
            ),
            Some(Left::Count(0)) => (
                EventKind::Done,
                format!("{name} が停止（直前の{measure}は 0）"),
            ),
            Some(Left::Count(left)) => (
                worry,
                format!("{name} が停止（直前に {left} {measure}が残っていた）"),
            ),
            Some(Left::Unseen) => (
                EventKind::Progress,
                format!("{name} が、見ていない間に停止（残っていた{measure}の数は不明）"),
            ),
            Some(Left::Unknown) => (
                worry,
                format!("{name} が停止（残っていた{measure}の数は不明）"),
            ),
        };
        add(kind, None, text);
    }
}

fn load(
    before: &LiveState,
    after: &LiveState,
    add: &mut impl FnMut(EventKind, Option<Timestamp>, String),
) {
    let Some((old, new)) = before.load.as_ref().zip(after.load.as_ref()) else {
        return;
    };
    let measure = &new.name;
    let Some((old, new)) = old.counts.known().zip(new.counts.known()) else {
        return;
    };
    for (pod, now) in new.iter().filter(|(_, now)| now.leaving) {
        let Some(was) = old.get(pod) else { continue };
        if !was.leaving {
            add(
                EventKind::Progress,
                None,
                format!("{pod} が移動を促し始めた（{} {measure}）", now.value),
            );
        }
        if was.value > 0 && now.value == 0 {
            add(
                EventKind::Done,
                None,
                format!("{pod} の{measure}がすべて移動"),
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

/// What each workload carried at one moment, for the chart.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    pub at: Timestamp,
    pub groups: BTreeMap<String, u64>,
}

/// The reviewed change.
#[derive(Debug, Clone)]
struct Plan {
    before: Topology,
    /// What the manifests leave open is as the cluster has it now.
    after: Topology,
    manifests: ManifestSet,
    /// `ManifestSet::fingerprint` of what it leads to.
    content: String,
    /// The one it was reviewed on.
    revision: u64,
    /// The generation each workload it changes had then.
    generations: BTreeMap<ObjectId, u64>,
}

impl Plan {
    /// The workloads of which it starts Pods, or sends connections to.
    fn started(&self) -> impl Iterator<Item = &Workload> {
        let (served, serves) = (self.before.serving(), self.after.serving());
        self.after.running().filter(move |new| {
            if serves.contains(&new.id) && !served.contains(&new.id) {
                return true;
            }
            self.before
                .workloads
                .get(&new.id)
                .is_none_or(|old| old.replicas < new.replicas || is_replaced(old, new))
        })
    }

    /// The workloads of which only fewer Pods stay.
    fn shrunk(&self) -> impl Iterator<Item = &Workload> {
        self.after.running().filter(|new| {
            self.before
                .workloads
                .get(&new.id)
                .is_some_and(|old| old.replicas > new.replicas && !is_replaced(old, new))
        })
    }

    fn stopped(&self) -> impl Iterator<Item = &ObjectId> {
        self.before.running().map(|old| &old.id).filter(|id| {
            self.after
                .workloads
                .get(id)
                .is_none_or(|new| new.replicas == 0)
        })
    }
}

/// Everything seen since the watch began. What a Pod carried cannot be read off
/// the cluster once the Pod is gone.
#[derive(Debug, Clone)]
pub struct Watch {
    plan: Option<Plan>,
    pub last: LiveState,
    now: Topology,
    /// The look before showed the release in the same state, so what else was
    /// read in this one is not older than that.
    is_settled: bool,
    pub samples: Vec<Sample>,
    pub events: Vec<Event>,
    /// The last count of each Pod. It may be gone before the Pod is.
    counts: BTreeMap<String, u64>,
    /// The last look before a Pod was seen stopping, by its uid.
    stopping: BTreeMap<String, Timestamp>,
    /// What Pods still carried when they went, by workload. `None` when a count
    /// was never readable.
    left: BTreeMap<ObjectId, Option<u64>>,
    /// What took connections carried before the change was applied.
    baseline: Option<u64>,
    /// The cluster has been specified as the review expects. If it no longer
    /// is, somebody changed it again.
    applied: bool,
    /// What takes connections now has carried as much as what did before.
    /// Clients that leave later on their own do not undo that.
    arrived: bool,
    /// Pods that have not been Ready in any look so far, by uid.
    never_ready: BTreeSet<String>,
    /// When nothing of the reviewed change was left to wait for. What the
    /// cluster does after that is no longer the change.
    pub finished_at: Option<Timestamp>,
    /// The last look before that, when nobody looked for a while in between.
    pub finished_since: Option<Timestamp>,
    /// When the Pods were no longer as the change left them, for the first time.
    pub disturbed_at: Option<Timestamp>,
    /// Revisions that hold something else than what was reviewed.
    strangers: BTreeSet<u64>,
    /// Workloads whose load is counted, and those that carried any.
    counted: BTreeSet<ObjectId>,
    served: BTreeSet<ObjectId>,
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
            now: Topology::now(&first),
            is_settled: false,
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
            counted: BTreeSet::new(),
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
        self.plan = review.map(|review| {
            let live = review.live.known();
            let changed = |id: &ObjectId| {
                let spec = |set: &ManifestSet| Some(set.get(&id.kind, &id.name)?["spec"].clone());
                spec(&review.before) != spec(&review.after)
            };
            let after = Topology::new(&review.after, Some(&self.last));
            Plan {
                before: Topology::new(&review.before, live),
                generations: after
                    .workloads
                    .keys()
                    .filter(|id| changed(id))
                    .filter_map(|id| Some((id.clone(), generation(&live?.objects, id)?)))
                    .collect(),
                after,
                manifests: review.after.clone(),
                content: review.after.fingerprint(),
                revision: live.map_or(self.last.release.revision, |live| live.release.revision),
            }
        });
        self.left.clear();
        self.strangers.clear();
        self.counted.clear();
        self.served.clear();
        self.note_counts();
        self.note_stranger();
        self.baseline = None;
        self.note_baseline();
        self.note_end();
    }

    /// How long the Pods of a workload wait for their clients to move. `None`
    /// when they do not.
    fn drain_secs(&self, id: &ObjectId) -> Option<u64> {
        let before = self.plan.as_ref().map(|plan| &plan.before);
        let workload = self.now.workloads.get(id);
        drain_secs(workload.or_else(|| before?.workloads.get(id))?)
    }

    /// Whether anybody said what a finished watch has to look like.
    /// What is there now, with what the reviewed change touches in front.
    pub fn scene(&self) -> Scene {
        let Some(plan) = &self.plan else {
            return Scene::now(&self.last);
        };
        let touched = plan.started().chain(plan.shrunk()).map(|one| &one.id);
        let touched = touched.chain(plan.stopped()).cloned();
        Scene::watched(&self.last, &plan.after, touched)
    }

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

    /// Whether the cluster is specified as the review expects.
    fn is_applied(&self) -> bool {
        let Some(plan) = &self.plan else { return false };
        if !is_alike(&self.now, &plan.after, &plan.manifests) {
            return false;
        }
        let release = &self.last.release;
        // Helm writes the revision down before it changes anything.
        let changed = || {
            plan.generations
                .iter()
                .all(|(id, old)| generation(&self.last.objects, id) != Some(*old))
        };
        match self.is_as_reviewed() {
            Some(is_reviewed) => {
                is_reviewed && (release.status == "deployed" && self.is_settled || changed())
            }
            None => release.content.is_none(),
        }
    }

    fn note_counts(&mut self) {
        let map = Map::now(&self.last);
        for group in map.groups.iter().filter(|group| group.is_measured) {
            self.counted.insert(group.id.clone());
            if group.pods.iter().any(|pod| pod.load != Some(0)) {
                self.served.insert(group.id.clone());
            }
        }
        let counts = self.last.load.as_ref().and_then(|load| load.counts.known());
        for (pod, count) in counts.into_iter().flatten() {
            self.counts.insert(pod.clone(), count.value);
        }
    }

    fn note_baseline(&mut self) {
        self.applied |= self.is_applied();
        let Some(plan) = &self.plan else { return };
        if !self.applied {
            self.baseline = plan
                .before
                .serving()
                .iter()
                .map(|id| self.last.total_load(id))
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
            let never_ran = self.never_ready.remove(&gone.uid);
            let Some(id) = gone
                .workload
                .as_ref()
                .filter(|id| !self.is_rate() && self.counted.contains(*id))
            else {
                continue;
            };
            let drain = self.drain_secs(id);
            // It stops early only once its last client has moved. The count is
            // some seconds old, so it still shows some of them.
            let early = stopping.zip(drain).is_some_and(|(since, drain)| {
                now.taken_at.duration_since(since).as_secs().unsigned_abs() < drain
            });
            let fate = match count {
                // The count of an earlier Pod with its name may still be there.
                _ if never_ran => Left::NeverRan,
                _ if early => Left::Moved,
                _ if gap.is_some() => Left::Unseen,
                Some(0) if drain.is_some() => Left::Moved,
                Some(count) => Left::Count(count),
                None => Left::Unknown,
            };
            let total = self.left.entry(id.clone()).or_insert(Some(0));
            *total = match fate {
                Left::NeverRan | Left::Moved => *total,
                Left::Count(count) => total.map(|total| total + count),
                Left::Unseen | Left::Unknown => None,
            };
            left.insert(
                gone.name.clone(),
                Gone {
                    left: fate,
                    hands_over: drain.is_some(),
                },
            );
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
        let topology = Topology::now(&now);
        self.events
            .extend(events((&self.last, &self.now), (&now, &topology), &left));
        if self.samples.len() == MAX_SAMPLES {
            self.samples.remove(0);
        }
        self.samples.push(sample(&now));
        self.is_settled = self.last.release == now.release;
        (self.last, self.now) = (now, topology);
        if let Some(plan) = &mut self.plan {
            plan.after = Topology::new(&plan.manifests, Some(&self.last));
        }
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
        let Some(plan) = &self.plan else {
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

        let applied = self.is_applied();
        let is_as_reviewed = self.is_as_reviewed();
        let revision = live.release.revision;
        let (state, detail) = match (is_as_reviewed, applied, self.applied) {
            (Some(false), ..) => (
                StepState::Problem,
                format!(
                    "revision {revision} の内容は、確認した変更と違います。だれが何を適用したかを確かめ、「変更」で確認し直します"
                ),
            ),
            (_, true, _) => (StepState::Done, format!("revision {revision}")),
            (_, false, true) => (
                StepState::Problem,
                "適用した後に、台数やイメージの指定が確認した内容から変わりました".to_owned(),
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
        for workload in plan.started() {
            let (state, detail) = match (is_as_reviewed, applied) {
                (Some(false), _) => (
                    StepState::Unknown,
                    "いまの Pod は、確認した変更のものではないので比べられません".to_owned(),
                ),
                (_, true) => rollout(live, workload),
                _ => (StepState::Waiting, format!("{} 台", renewed(workload).1)),
            };
            add(
                StepKind::Start,
                format!("{} が全台 Ready", workload.name()),
                state,
                detail,
            );
        }
        let working = if applied {
            StepState::Doing
        } else {
            StepState::Waiting
        };
        for workload in plan.shrunk() {
            let there = live.pods_of(&workload.id).count();
            let wanted = workload.replicas as usize;
            let rest = there.saturating_sub(wanted);
            add(
                StepKind::Stop,
                format!("{} が {wanted} 台に減る", workload.name()),
                if applied && rest == 0 {
                    StepState::Done
                } else {
                    working
                },
                format!("いま {there} 台"),
            );
        }
        for id in plan.stopped() {
            let pods = live.pods_of(id).count();
            if self.counted.contains(id) {
                let (state, detail) = self.leaving(id, pods, working);
                add(
                    StepKind::Leave,
                    format!("{} の{}が移動", id.name, self.measure()),
                    state,
                    detail,
                );
            }
            add(
                StepKind::Stop,
                format!("{} が停止", id.name),
                if pods == 0 { StepState::Done } else { working },
                format!("残り {pods} 台"),
            );
        }
        // Whoever was cut off has to come back on their own.
        if let Some(Arrival { to, now, was }) = self.arrival() {
            let title = format!("{}が {to} に移る", self.measure());
            match (now, was) {
                (Some(now), Some(was)) => add(
                    StepKind::Arrive,
                    title,
                    if self.arrived {
                        StepState::Done
                    } else {
                        working
                    },
                    format!("{now} {}（切り替え前は {was}）", self.measure()),
                ),
                _ => add(
                    StepKind::Arrive,
                    title,
                    StepState::Unknown,
                    format!("{}が分かりません", self.measure()),
                ),
            }
        }
        steps
    }

    /// What is counted.
    fn measure(&self) -> &str {
        self.last.load.as_ref().map_or("接続", |load| &load.name)
    }

    fn is_rate(&self) -> bool {
        self.last.load.as_ref().is_some_and(|load| load.is_rate)
    }

    /// Whether what a stopping workload carries has moved on.
    fn leaving(&self, id: &ObjectId, pods: usize, working: StepState) -> (StepState, String) {
        let measure = self.measure();
        if pods > 0 {
            return match self.last.total_load(id) {
                Some(0) => (StepState::Done, format!("残り 0 {measure}")),
                Some(left) => (working, format!("残り {left} {measure}")),
                None => (StepState::Unknown, format!("{measure}が分かりません")),
            };
        }
        if self.is_rate() {
            return (StepState::Done, "停止しました".to_owned());
        }
        let hands_over = self.drain_secs(id).is_some();
        match self.left.get(id) {
            Some(Some(0)) if !self.served.contains(id) => {
                (StepState::Done, format!("{measure}はありませんでした"))
            }
            Some(Some(0)) if hands_over => {
                (StepState::Done, "すべて移ってから停止しました".to_owned())
            }
            Some(Some(0)) => (StepState::Done, format!("停止の直前の{measure}は 0 でした")),
            Some(Some(left)) if hands_over => (
                StepState::DoneBadly,
                format!(
                    "停止の直前に {left} {measure}が残っていました。移れずに切断された可能性があります"
                ),
            ),
            Some(Some(left)) => (
                StepState::Done,
                format!(
                    "停止の直前に {left} {measure}が残っていました。切れた分は、つなぎ直しになります"
                ),
            ),
            _ => (
                StepState::Unknown,
                format!(
                    "停止しましたが、移れたかどうかは分かりません。移る先の{measure}の数で確かめます"
                ),
            ),
        }
    }

    fn arrival(&self) -> Option<Arrival> {
        let plan = self.plan.as_ref()?;
        let (from, to) = (plan.before.serving(), plan.after.serving());
        (from.iter().any(|id| self.counted.contains(*id))
            && from.is_disjoint(&to)
            && !to.is_empty()
            && self.baseline != Some(0))
        .then(|| Arrival {
            now: to.iter().map(|id| self.last.total_load(id)).sum(),
            to: list(to),
            was: self.baseline,
        })
    }

    /// Whether nothing of the reviewed change is left to wait for.
    pub fn is_finished(&self) -> bool {
        self.plan.is_some()
            && !self.steps().iter().any(|step| {
                matches!(
                    step.state,
                    StepState::Waiting | StepState::Doing | StepState::Problem
                )
            })
    }
}

/// What the workloads that took connections carried, on its way to those that
/// take them now.
struct Arrival {
    to: String,
    /// `None` when a count could not be read.
    now: Option<u64>,
    was: Option<u64>,
}

fn sample(state: &LiveState) -> Sample {
    let ids: BTreeSet<&ObjectId> = state
        .pods
        .iter()
        .filter_map(|pod| pod.workload.as_ref())
        .filter(|id| state.is_measured(id))
        .collect();
    Sample {
        at: state.taken_at,
        groups: ids
            .into_iter()
            .filter_map(|id| Some((id.name.clone(), state.total_load(id)?)))
            .collect(),
    }
}

/// Kubernetes counts this up with every change of what is asked for.
fn generation(objects: &ManifestSet, id: &ObjectId) -> Option<u64> {
    objects.get(&id.kind, &id.name)?["metadata"]["generation"].as_u64()
}

/// The first Pod of a workload that gets the new template, and how many do.
fn renewed(workload: &Workload) -> (u32, u32) {
    let first = if workload.is_stateful() {
        workload.partition.min(workload.replicas)
    } else {
        0
    };
    (first, workload.replicas - first)
}

/// How far the new Pods of a workload have taken over.
fn rollout(live: &LiveState, workload: &Workload) -> (StepState, String) {
    let (first, wanted) = renewed(workload);
    let is_kept = |pod: &&Pod| {
        let ordinal = pod.name.rsplit('-').next().and_then(|n| n.parse().ok());
        first > 0 && ordinal.is_some_and(|ordinal: u32| ordinal < first)
    };
    let (new, old): (Vec<&Pod>, Vec<&Pod>) = live
        .pods_of(&workload.id)
        .filter(|pod| !is_kept(pod))
        .partition(|pod| !pod.terminating && pod.is_up_to_date(workload));
    let ready = new.iter().filter(|pod| pod.ready).count();
    if ready >= wanted as usize && old.is_empty() {
        return (StepState::Done, format!("{ready} / {wanted} 台"));
    }
    let trouble = new
        .iter()
        .find_map(|pod| Some(format!("{}: {}", pod.name, in_short(pod.problem.as_ref()?))))
        .or_else(|| {
            live.is_overdue(&workload.id)
                .then(|| "期限までに入れ替えが終わりませんでした".to_owned())
        });
    match trouble {
        Some(trouble) => (StepState::Problem, trouble),
        None if old.is_empty() => (StepState::Doing, format!("{ready} / {wanted} 台")),
        None => (
            StepState::Doing,
            format!(
                "{ready} / {wanted} 台。前の Pod が {} 台残っています",
                old.len()
            ),
        ),
    }
}

/// Whether the cluster runs what the manifests ask for, as far as the numbers,
/// the images and the addresses tell.
fn is_alike(now: &Topology, after: &Topology, manifests: &ManifestSet) -> bool {
    let scaled = autoscaled(manifests);
    let workloads = |topology: &Topology| -> BTreeMap<ObjectId, (Option<u32>, String)> {
        topology
            .running()
            .map(|one| {
                let count = (!scaled.contains_key(&one.id)).then_some(one.replicas);
                (one.id.clone(), (count, one.image.clone()))
            })
            .collect()
    };
    let services = |topology: &Topology| -> BTreeMap<String, BTreeSet<ObjectId>> {
        let services = topology.services.values();
        services
            .map(|service| (service.name.clone(), service.targets.clone()))
            .collect()
    };
    let ingresses = |topology: &Topology| -> BTreeMap<ObjectId, BTreeSet<String>> {
        let entries = topology.entries.iter();
        entries
            .filter(|entry| entry.id.kind == "Ingress")
            .map(|entry| (entry.id.clone(), entry.services.clone()))
            .collect()
    };
    workloads(now) == workloads(after)
        && services(now) == services(after)
        && ingresses(now) == ingresses(after)
        && now.doors() == after.doors()
}
