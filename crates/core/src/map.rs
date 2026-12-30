//! The one picture of a release that every view draws: now, after a change, and
//! while it changes.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

use crate::{
    assess::{Fate, PodFate},
    collect::Snapshot,
    live::{Fetched, LiveState, Pod},
    object::ObjectId,
    topology::{Topology, Workload, version},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    /// What is counted for each Pod. `None` when the team has not said so.
    pub measure: Option<String>,
    /// It passes, as requests do, and nobody holds it.
    pub is_rate: bool,
    pub entries: Vec<Entry>,
    pub groups: Vec<Group>,
}

/// Where connections come in.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: ObjectId,
    pub is_outside: bool,
    pub ports: Vec<u64>,
    pub hosts: Vec<String>,
    /// Not known in a picture of what is planned.
    pub addresses: Vec<IpAddr>,
    pub targets: BTreeSet<ObjectId>,
}

/// The Pods of one workload.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: ObjectId,
    pub role: Role,
    pub tag: String,
    pub pods: Vec<Replica>,
    /// Whether the counts have anything to say about these Pods.
    pub is_measured: bool,
    /// `None` when any Pod's count is unknown.
    pub load: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// New connections from outside arrive here.
    Serving,
    /// The other half of a blue/green pair.
    Standby,
    /// Would be on standby, but no Pod of it is Ready.
    Down,
    /// Only the others in the release use it, or nobody does.
    Internal,
    Stopped,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Self::Serving => "接続を受ける",
            Self::Standby => "待機",
            Self::Down => "起動前",
            Self::Internal => "内側",
            Self::Stopped => "停止",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Replica {
    /// Its name, or what to call one that has none yet.
    pub name: String,
    /// What tells it from the others of its group.
    pub short: String,
    pub state: State,
    /// Of an earlier template than the one its workload has now.
    pub is_old: bool,
    pub tag: String,
    pub node: Option<String>,
    /// Of its own load balancer: empty while it has none yet, and `None`
    /// without a load balancer or in a picture of what is planned.
    pub addresses: Option<Vec<IpAddr>>,
    pub load: Option<u64>,
    pub restarts: u64,
    /// Why it does not run, in the cluster's own words.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    Starting,
    /// Stopping, while its connections end.
    Draining,
    Problem,
    /// Asked for, but there is no Pod yet.
    Missing,
    Planned(Fate),
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Starting => "起動中",
            Self::Draining => "停止処理中",
            Self::Problem => "異常",
            Self::Missing => "未作成",
            Self::Planned(fate) => fate.label(),
        }
    }

    /// Not there yet.
    pub fn is_coming(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Missing | Self::Planned(Fate::Starts)
        )
    }

    /// Will not be there any more.
    pub fn is_leaving(self) -> bool {
        matches!(self, Self::Draining | Self::Planned(Fate::Stops))
    }
}

fn state(pod: &Pod) -> State {
    match pod {
        Pod {
            terminating: true, ..
        } => State::Draining,
        Pod { ready: true, .. } => State::Ready,
        Pod {
            problem: Some(_), ..
        } => State::Problem,
        _ => State::Starting,
    }
}

/// `x2x9q` of `web-7d9f8b6c5d-x2x9q`, `0` of `db-0`, and `新 1` of one to come.
fn short(name: &str, id: &ObjectId) -> String {
    let rest = name.strip_prefix(id.name.as_str()).unwrap_or(name);
    match rest.rsplit_once(" Pod ") {
        Some((what, number)) if what.contains("新しい") => format!("新 {number}"),
        Some((what, number)) if what.contains("残る") => format!("残 {number}"),
        Some((_, number)) => number.to_owned(),
        None => rest.rsplit('-').next().unwrap_or(rest).to_owned(),
    }
}

impl Replica {
    /// One that nobody has seen.
    pub(crate) fn unseen(name: String, group: &ObjectId, state: State, tag: String) -> Self {
        Self {
            short: short(&name, group),
            name,
            state,
            is_old: false,
            tag,
            node: None,
            addresses: None,
            load: None,
            restarts: 0,
            problem: None,
        }
    }

    fn seen(live: &LiveState, topology: &Topology, workload: &Workload, pod: &Pod) -> Self {
        Self {
            state: state(pod),
            is_old: !pod.is_up_to_date(workload),
            node: pod.node.clone(),
            addresses: own_addresses(live, topology, &pod.name),
            load: live.load_of(pod),
            restarts: pod.restarts,
            problem: pod.problem.clone(),
            ..Self::unseen(
                pod.name.clone(),
                &workload.id,
                State::Ready,
                version(&pod.image),
            )
        }
    }
}

/// The addresses of the Service a Pod has for itself. `None` when that is no
/// load balancer.
fn own_addresses(live: &LiveState, topology: &Topology, pod: &str) -> Option<Vec<IpAddr>> {
    let service = topology.own_service(pod)?;
    (service.kind == "LoadBalancer")
        .then(|| live.addresses(&ObjectId::new("Service", service.name.clone())))
}

impl Group {
    pub fn name(&self) -> &str {
        &self.id.name
    }

    /// The Pods there should be.
    pub fn wanted(&self) -> usize {
        self.pods
            .iter()
            .filter(|pod| !pod.state.is_leaving())
            .count()
    }

    pub fn ready(&self) -> usize {
        self.pods
            .iter()
            .filter(|pod| pod.state == State::Ready)
            .count()
    }

    pub fn problem(&self) -> Option<&str> {
        self.pods.iter().find_map(|pod| pod.problem.as_deref())
    }

    /// `web（3 台）`, and how many of them are Ready when not all are.
    fn told(&self) -> String {
        let all = self.wanted();
        match self.ready() {
            up if up >= all => format!("{}（{all} 台）", self.name()),
            up => format!("{}（{all} 台のうち {up} 台が Ready）", self.name()),
        }
    }
}

/// What connections reach comes first.
fn is_inner(group: &Group) -> bool {
    group.role == Role::Internal
}

fn role(topology: &Topology, workload: &Workload) -> Role {
    if workload.replicas == 0 {
        Role::Stopped
    } else if topology.serving().contains(&workload.id) {
        Role::Serving
    } else if topology.is_standby(&workload.id) {
        Role::Standby
    } else {
        Role::Internal
    }
}

/// The counts cover this workload, or could not be read and might.
fn is_measured(live: Option<&LiveState>, id: &ObjectId, role: Role) -> bool {
    let Some(live) = live else { return false };
    match live.load.as_ref().map(|load| &load.counts) {
        None => false,
        Some(Fetched::Known(_)) => live.is_measured(id),
        Some(Fetched::Unavailable(_)) => role != Role::Internal,
    }
}

pub(crate) fn entries(topology: &Topology) -> Vec<Entry> {
    topology
        .entries
        .iter()
        .map(|entry| Entry {
            id: entry.id.clone(),
            is_outside: entry.is_outside,
            ports: entry.ports.clone(),
            hosts: entry.hosts.clone(),
            addresses: Vec::new(),
            targets: topology.behind(entry).into_iter().cloned().collect(),
        })
        .collect()
}

impl Map {
    pub fn now(live: &LiveState) -> Self {
        let topology = Topology::now(live);
        let mut groups: Vec<Group> = topology
            .workloads
            .values()
            .map(|workload| {
                let id = &workload.id;
                let mut pods: Vec<Replica> = live
                    .pods_of(id)
                    .map(|pod| Replica::seen(live, &topology, workload, pod))
                    .collect();
                let missing: Vec<String> = if workload.is_stateful() {
                    (0..workload.replicas)
                        .map(|ordinal| format!("{}-{ordinal}", id.name))
                        .filter(|name| pods.iter().all(|pod| pod.name != *name))
                        .collect()
                } else {
                    let there = pods.iter().filter(|pod| pod.state != State::Draining);
                    (there.count() + 1..=workload.replicas as usize)
                        .map(|number| format!("{} の Pod {number}", id.name))
                        .collect()
                };
                pods.extend(missing.into_iter().map(|name| Replica {
                    addresses: own_addresses(live, &topology, &name),
                    ..Replica::unseen(name, id, State::Missing, workload.version())
                }));
                // Not by name alone: db-10 comes after db-9.
                let since: BTreeMap<&str, _> = live
                    .pods
                    .iter()
                    .filter(|_| !workload.is_stateful())
                    .filter_map(|pod| Some((pod.name.as_str(), pod.created_at?)))
                    .collect();
                pods.sort_by_cached_key(|pod| {
                    let at = since.get(pod.name.as_str()).copied();
                    (at.is_none(), at, pod.name.len(), pod.name.clone())
                });
                let role = match role(&topology, workload) {
                    Role::Standby if pods.iter().all(|pod| pod.state != State::Ready) => Role::Down,
                    role => role,
                };
                Group {
                    is_measured: is_measured(Some(live), id, role),
                    load: live.total_load(id),
                    id: id.clone(),
                    role,
                    tag: workload.version(),
                    pods,
                }
            })
            .collect();
        groups.sort_by_key(is_inner);
        Self {
            measure: live.load.as_ref().map(|load| load.name.clone()),
            is_rate: live.load.as_ref().is_some_and(|load| load.is_rate),
            entries: entries(&topology)
                .into_iter()
                .map(|entry| Entry {
                    addresses: live.addresses(&entry.id),
                    ..entry
                })
                .collect(),
            groups,
        }
    }

    /// What the reviewed change leads to. Pods it stops stay in the picture.
    pub fn planned(review: &Snapshot) -> Self {
        let live = review.live.known();
        let (before, after) = (
            Topology::new(&review.before, live),
            Topology::new(&review.after, live),
        );
        let fates = review.assess().pods;
        let replica = |fate: &PodFate| -> Option<Replica> {
            let id = &fate.workload;
            let (old, new) = (before.workloads.get(id), after.workloads.get(id));
            let stops = matches!(fate.fate, Fate::Stops | Fate::MayStop);
            let workload = if stops { old.or(new) } else { new.or(old) }?;
            let pod = live.and_then(|live| live.pods_of(id).find(|pod| pod.name == fate.pod));
            // What the change leaves alone stays as it is, also when it is
            // broken.
            let left = live
                .filter(|_| fate.fate == Fate::Keeps)
                .map(|_| pod.map_or(State::Missing, state))
                .filter(|state| *state != State::Ready);
            Some(Replica {
                // Until it stops, a Pod takes up the node it is on.
                node: pod.and_then(|pod| pod.node.clone()),
                load: live.zip(pod).and_then(|(live, pod)| live.load_of(pod)),
                restarts: pod.map_or(0, |pod| pod.restarts),
                problem: pod
                    .filter(|_| left.is_some())
                    .and_then(|pod| pod.problem.clone()),
                ..Replica::unseen(
                    fate.pod.clone(),
                    id,
                    left.unwrap_or(State::Planned(fate.fate)),
                    match pod {
                        Some(pod) => version(&pod.image),
                        // Nobody saw it, but it is there before the change.
                        None if fate.fate != Fate::Starts => old.unwrap_or(workload).version(),
                        None => workload.version(),
                    },
                )
            })
        };
        let ids: BTreeSet<&ObjectId> = before
            .workloads
            .keys()
            .chain(after.workloads.keys())
            .collect();
        let mut groups: Vec<Group> = ids
            .into_iter()
            .filter_map(|id| {
                let new = after.workloads.get(id);
                let role = new.map_or(Role::Stopped, |new| role(&after, new));
                Some(Group {
                    id: id.clone(),
                    role,
                    tag: new.or(before.workloads.get(id))?.version(),
                    pods: fates
                        .iter()
                        .filter(|fate| fate.workload == *id)
                        .filter_map(replica)
                        .collect(),
                    is_measured: is_measured(live, id, role),
                    load: live.and_then(|live| live.total_load(id)),
                })
            })
            .collect();
        groups.sort_by_key(is_inner);
        let load = live.and_then(|live| live.load.as_ref());
        Self {
            measure: load.map(|load| load.name.clone()),
            is_rate: load.is_some_and(|load| load.is_rate),
            entries: entries(&after),
            groups,
        }
    }

    pub fn group(&self, id: &ObjectId) -> Option<&Group> {
        self.groups.iter().find(|group| group.id == *id)
    }

    pub fn pods(&self) -> impl Iterator<Item = &Replica> {
        self.groups.iter().flat_map(|group| &group.pods)
    }

    /// The longest bar, so that bars of one picture can be compared.
    pub fn most_load(&self) -> u64 {
        self.pods().filter_map(|pod| pod.load).max().unwrap_or(0)
    }

    /// What was counted where connections arrive, or everywhere when they
    /// arrive nowhere. `None` when a part of it is unknown.
    pub fn total_load(&self) -> Option<u64> {
        let measured = || self.groups.iter().filter(|group| group.is_measured);
        let is_outer = |group: &&Group| group.role != Role::Internal;
        measured().next()?;
        if measured().any(|group| is_outer(&group)) {
            // Whoever serves them passes them on, and they must not count twice.
            measured().filter(is_outer).map(|group| group.load).sum()
        } else {
            measured().map(|group| group.load).sum()
        }
    }

    /// The picture in one or two sentences.
    pub fn summary(&self) -> String {
        let of = |role: Role| self.groups.iter().filter(move |group| group.role == role);
        let told = |role: Role| of(role).map(Group::told).collect::<Vec<_>>().join("・");
        let is_outside = self.entries.iter().any(|entry| entry.is_outside);
        let from = if is_outside || self.entries.is_empty() {
            "外からの接続"
        } else {
            "接続"
        };
        let mut text = if of(Role::Serving).next().is_none() {
            match (self.entries.is_empty(), told(Role::Internal)) {
                (_, inside) if inside.is_empty() => "動いているものはありません。".to_owned(),
                (true, inside) => format!("外からの入口はなく、{inside}が動いています。"),
                (false, _) => "新しい接続を受ける Pod がありません。".to_owned(),
            }
        } else if of(Role::Serving).any(|group| group.ready() > 0) {
            format!("{from}は {}が受けています。", told(Role::Serving))
        } else {
            format!(
                "{from}は {}に向かいますが、受けられる Pod がありません。",
                told(Role::Serving)
            )
        };
        if of(Role::Standby).next().is_some() {
            text += &format!("{}は待機中です。", told(Role::Standby));
        }
        if of(Role::Down).next().is_some() {
            text += &format!("{}は、まだ起動していません。", told(Role::Down));
        }
        let broken: Vec<String> = of(Role::Internal)
            .filter(|group| group.ready() < group.wanted())
            .map(Group::told)
            .collect();
        if !broken.is_empty() && of(Role::Serving).next().is_some() {
            text += &format!("内側の {}がそろっていません。", broken.join("・"));
        }
        let leaving = self
            .pods()
            .filter(|pod| pod.state == State::Draining)
            .count();
        if leaving > 0 {
            text += &format!("{leaving} 台が停止処理中です。");
        }
        if let Some(measure) = &self.measure {
            text += &match self.total_load() {
                Some(total) => format!("いまは合わせて {total} {measure}です。"),
                None => format!("{measure}は分かりません。"),
            };
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub node: String,
    pub pool: Option<String>,
    pub zone: Option<String>,
    pub ready: bool,
    pub schedulable: bool,
    /// The Pods of the release on it.
    pub pods: Vec<(String, ObjectId)>,
    /// It holds none of them, and could.
    pub free: bool,
}

pub fn places(live: &LiveState) -> Fetched<Vec<Place>> {
    let nodes = match &live.nodes {
        Fetched::Known(nodes) => nodes,
        Fetched::Unavailable(reason) => return Fetched::Unavailable(reason.clone()),
    };
    let topology = Topology::now(live);
    let mut on: BTreeMap<&str, Vec<(String, ObjectId)>> = BTreeMap::new();
    for id in topology.workloads.keys() {
        for pod in live.pods_of(id) {
            if let Some(node) = &pod.node {
                on.entry(node)
                    .or_default()
                    .push((pod.name.clone(), id.clone()));
            }
        }
    }
    Fetched::Known(
        nodes
            .iter()
            .map(|node| {
                let pods = on.remove(node.name.as_str()).unwrap_or_default();
                Place {
                    node: node.name.clone(),
                    pool: node.pool.clone(),
                    zone: node.zone.clone(),
                    ready: node.ready,
                    schedulable: node.schedulable,
                    free: pods.is_empty()
                        && topology
                            .workloads
                            .values()
                            .any(|one| node.takes(&one.node_selector, &one.requests)),
                    pods,
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_tell_pods_apart() {
        let id = ObjectId::new("Deployment", "shop-web");
        for (name, expected) in [
            ("shop-web-7d9f8b6c5d-x2x9q", "x2x9q"),
            ("shop-web-0", "0"),
            ("shop-web の新しい Pod 2", "新 2"),
            ("shop-web の Pod 3", "3"),
        ] {
            assert_eq!(short(name, &id), expected);
        }
    }
}
