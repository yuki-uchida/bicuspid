//! What happened between two looks at the cluster, and how far a change has come.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::Serialize;

use crate::{
    live::{LiveState, Pod},
    relay::{Topology, image_tag},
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

pub fn events(before: &LiveState, after: &LiveState) -> Vec<Event> {
    let mut events = Vec::new();
    let mut add = |kind, text: String| events.push(Event { at: after.taken_at, kind, text });

    if before.release.revision != after.release.revision {
        add(
            EventKind::Change,
            format!("Helm が revision {} を適用（{}）", after.release.revision, after.release.status),
        );
    } else if before.release.status != after.release.status {
        let kind = if after.release.status == "failed" { EventKind::Problem } else { EventKind::Change };
        add(kind, format!("Helm の状態が {} から {} へ", before.release.status, after.release.status));
    }

    let (old, new) = (Topology::from_manifests(&before.objects), Topology::from_manifests(&after.objects));
    let target = |topology: &Topology| topology.shared.as_ref().map(|shared| shared.group.clone());
    if let (Some(from), Some(to)) = (target(&old), target(&new))
        && from != to
    {
        let name = |group: Option<String>| group.unwrap_or_else(|| "全グループ".to_owned());
        add(EventKind::Change, format!("共有アドレスの宛先が {} から {} へ", name(from), name(to)));
    }
    for (name, group) in &new.groups {
        let was = old.groups.get(name).map_or(0, |group| group.replicas);
        if was != group.replicas {
            add(EventKind::Change, format!("{name} の台数の指定が {was} から {} へ", group.replicas));
        }
    }

    pods(before, after, &mut add);
    sessions(before, after, &mut add);
    events
}

fn pods(before: &LiveState, after: &LiveState, add: &mut impl FnMut(EventKind, String)) {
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
            None => add(EventKind::Progress, format!("{name} を作成（{}）", image_tag(&pod.image))),
            Some(was) if !was.terminating && pod.terminating => {
                add(EventKind::Progress, format!("{name} が停止を開始"));
            }
            Some(was) if was.restarts < pod.restarts => {
                add(EventKind::Problem, format!("{name} のコンテナが再起動（{} 回目）", pod.restarts));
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
            add(EventKind::Progress, format!("{name} が停止"));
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
                format!("{relay} が GOAWAY を送信（{} セッションを移動中）", now.client_sessions),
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
    /// Cannot tell, which is not the same as done.
    Unknown,
    Problem,
}

/// How far the cluster has come from `before` to the reviewed `after`.
pub fn progress(before: &Topology, after: &Topology, live: &LiveState) -> Vec<Step> {
    let now = Topology::from_manifests(&live.objects);
    let mut steps = Vec::new();
    let mut add = |title: String, state, detail: String| steps.push(Step { title, state, detail });

    let applied = same_relays(&now, after);
    add(
        "変更を適用".to_owned(),
        if applied { StepState::Done } else { StepState::Waiting },
        if applied {
            format!("revision {}", live.release.revision)
        } else {
            "helm upgrade を待っています".to_owned()
        },
    );
    for group in after.running() {
        let pods: Vec<&Pod> = live.relay_pods(&group.name).filter(|pod| !pod.terminating).collect();
        let ready = pods.iter().filter(|pod| pod.ready && pod.image == group.image).count();
        let problem = pods.iter().find_map(|pod| Some(format!("{}: {}", pod.name, pod.problem.as_ref()?)));
        let done = ready >= group.replicas as usize;
        add(
            format!("{} が全台 Ready", group.name),
            match (done, &problem) {
                (true, _) => StepState::Done,
                (false, Some(_)) => StepState::Problem,
                (false, None) if applied => StepState::Doing,
                (false, None) => StepState::Waiting,
            },
            problem.filter(|_| !done).unwrap_or_else(|| format!("{ready} / {} 台", group.replicas)),
        );
    }
    let stopped: BTreeSet<&str> = before
        .running()
        .map(|group| group.name.as_str())
        .filter(|name| after.groups.get(*name).is_none_or(|group| group.replicas == 0))
        .collect();
    for name in stopped {
        let pods = live.relay_pods(name).count();
        let sessions = live.group_sessions(name);
        let (state, detail) = match (pods, sessions) {
            (0, _) => (StepState::Done, "移動が終わり、停止しました".to_owned()),
            (_, Some(0)) => (StepState::Done, "残り 0 セッション".to_owned()),
            (_, Some(left)) => (
                if applied { StepState::Doing } else { StepState::Waiting },
                format!("残り {left} セッション"),
            ),
            (_, None) => (StepState::Unknown, "セッション数を読めません".to_owned()),
        };
        add(format!("{name} のクライアントが移動"), state, detail);
        add(
            format!("{name} が停止"),
            match pods {
                0 => StepState::Done,
                _ if applied => StepState::Doing,
                _ => StepState::Waiting,
            },
            format!("残り {pods} 台"),
        );
    }
    steps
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

pub fn is_finished(steps: &[Step]) -> bool {
    steps.iter().all(|step| step.state == StepState::Done)
}
