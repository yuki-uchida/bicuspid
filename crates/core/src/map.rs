//! The one picture of a release that every view draws: now, after a change, and
//! while it changes.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

use crate::{
    assess::Fate,
    collect::Snapshot,
    live::{Fetched, LiveState, Pod},
    object::{ManifestSet, component},
    relay::{RelayGroup, Topology, image_tag},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    pub shared: Option<Shared>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shared {
    pub service: String,
    pub port: u64,
    /// Not known in a picture of what is planned.
    pub addresses: Vec<IpAddr>,
    /// `None` sends clients to every group.
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub role: Role,
    pub tag: String,
    /// The StatefulSet.
    pub workload: String,
    pub relays: Vec<Relay>,
    /// `None` when any relay's count is unknown.
    pub sessions: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// New clients arrive here.
    Serving,
    Standby,
    /// Would be on standby, but no relay of it is Ready.
    Down,
    Stopped,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Self::Serving => "現用",
            Self::Standby => "待機",
            Self::Down => "起動前",
            Self::Stopped => "停止",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Relay {
    pub name: String,
    pub state: State,
    pub tag: String,
    pub node: Option<String>,
    /// Of its own load balancer: empty while it has none yet, and `None`
    /// without a load balancer or in a picture of what is planned.
    pub addresses: Option<Vec<IpAddr>>,
    /// The public `host:port` its clients are sent to.
    pub host: Option<String>,
    pub sessions: Option<u64>,
    /// Why it does not run, in the cluster's own words.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    Starting,
    /// Stopping, while its clients move.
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
            Self::Planned(Fate::Keeps) => "そのまま",
            Self::Planned(Fate::Starts) => "起動",
            Self::Planned(Fate::Drains) => "停止",
            Self::Planned(Fate::Restarts) => "再起動",
        }
    }
}

impl State {
    /// Not there yet.
    pub fn is_coming(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Missing | Self::Planned(Fate::Starts)
        )
    }

    /// Will not be there any more.
    pub fn is_leaving(self) -> bool {
        matches!(self, Self::Draining | Self::Planned(Fate::Drains))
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

fn role(group: &RelayGroup, serving: &BTreeSet<&str>) -> Role {
    match (group.replicas, serving.contains(group.name.as_str())) {
        (0, _) => Role::Stopped,
        (_, true) => Role::Serving,
        (_, false) => Role::Standby,
    }
}

pub(crate) fn shared(topology: &Topology) -> Option<Shared> {
    topology.shared.as_ref().map(|shared| Shared {
        service: shared.service.clone(),
        port: shared.port,
        addresses: Vec::new(),
        target: shared.group.clone(),
    })
}

impl Map {
    pub fn now(live: &LiveState) -> Self {
        let topology = Topology::from_manifests(&live.objects);
        let serving = topology.serving();
        let groups = topology
            .groups
            .values()
            .map(|group| {
                let hosts: BTreeMap<String, String> =
                    group.pods().zip(group.public_hosts()).collect();
                let mut relays: Vec<Relay> = live
                    .relay_pods(&group.name)
                    .map(|pod| Relay {
                        host: hosts.get(&pod.name).cloned(),
                        name: pod.name.clone(),
                        state: state(pod),
                        tag: image_tag(&pod.image).to_owned(),
                        node: pod.node.clone(),
                        addresses: live.own_addresses(&pod.name),
                        sessions: live.sessions_of(pod),
                        problem: pod.problem.clone(),
                    })
                    .collect();
                for name in group.pods() {
                    if !relays.iter().any(|relay| relay.name == name) {
                        relays.push(Relay {
                            host: hosts.get(&name).cloned(),
                            addresses: live.own_addresses(&name),
                            name,
                            state: State::Missing,
                            tag: group.tag().to_owned(),
                            node: None,
                            sessions: None,
                            problem: None,
                        });
                    }
                }
                // Not by name alone: relay-10 comes after relay-9.
                relays.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
                let is_up = relays.iter().any(|relay| relay.state == State::Ready);
                Group {
                    name: group.name.clone(),
                    role: match role(group, &serving) {
                        Role::Standby if !is_up => Role::Down,
                        role => role,
                    },
                    tag: group.tag().to_owned(),
                    workload: group.stateful_set.clone(),
                    sessions: live.group_sessions(&group.name),
                    relays,
                }
            })
            .collect();
        Self {
            shared: shared(&topology).map(|shared| Shared {
                addresses: live.load_balancer_ips(&shared.service),
                ..shared
            }),
            groups,
        }
    }

    /// What the reviewed change leads to. Relays it stops stay in the picture.
    pub fn planned(review: &Snapshot) -> Self {
        let (before, after) = (
            Topology::from_manifests(&review.before),
            Topology::from_manifests(&review.after),
        );
        let serving = after.serving();
        let live = review.live.known();
        let fates = review.assess().relays;
        let names: BTreeSet<&String> = before.groups.keys().chain(after.groups.keys()).collect();
        let groups = names
            .into_iter()
            .filter_map(|name| {
                let (old, new) = (before.groups.get(name), after.groups.get(name));
                let group = new.or(old)?;
                let hosts: BTreeMap<String, String> = [old, new]
                    .into_iter()
                    .flatten()
                    .flat_map(|group| group.pods().zip(group.public_hosts()))
                    .collect();
                let relays: Vec<Relay> = fates
                    .iter()
                    .filter(|fate| fate.group == *name)
                    .map(|fate| {
                        let pod = live.and_then(|live| {
                            live.relay_pods(name).find(|pod| pod.name == fate.pod)
                        });
                        let stops = fate.fate == Fate::Drains;
                        // What the change leaves alone stays as it is, also
                        // when it is broken.
                        let left = live
                            .filter(|_| fate.fate == Fate::Keeps)
                            .map(|_| pod.map_or(State::Missing, state))
                            .filter(|state| *state != State::Ready);
                        Relay {
                            host: hosts.get(&fate.pod).cloned(),
                            name: fate.pod.clone(),
                            state: left.unwrap_or(State::Planned(fate.fate)),
                            tag: if stops { old.unwrap_or(group) } else { group }
                                .tag()
                                .to_owned(),
                            // A StatefulSet relay may come back on another node.
                            node: pod
                                .filter(|_| fate.fate == Fate::Keeps || stops)
                                .and_then(|pod| pod.node.clone()),
                            addresses: None,
                            sessions: live.zip(pod).and_then(|(live, pod)| live.sessions_of(pod)),
                            problem: pod
                                .filter(|_| left.is_some())
                                .and_then(|pod| pod.problem.clone()),
                        }
                    })
                    .collect();
                Some(Group {
                    name: name.clone(),
                    role: new.map_or(Role::Stopped, |group| role(group, &serving)),
                    tag: group.tag().to_owned(),
                    workload: group.stateful_set.clone(),
                    sessions: live.and_then(|live| live.group_sessions(name)),
                    relays,
                })
            })
            .collect();
        Self {
            shared: shared(&after),
            groups,
        }
    }

    /// The longest bar, so that bars of one picture can be compared.
    pub fn most_sessions(&self) -> u64 {
        self.groups
            .iter()
            .flat_map(|group| &group.relays)
            .filter_map(|relay| relay.sessions)
            .max()
            .unwrap_or(0)
    }

    /// The picture in one or two sentences.
    pub fn summary(&self) -> String {
        let names = |role: Role| -> Vec<String> {
            self.groups
                .iter()
                .filter(|group| group.role == role)
                .map(|group| {
                    let up = group
                        .relays
                        .iter()
                        .filter(|relay| relay.state == State::Ready)
                        .count();
                    let all = group
                        .relays
                        .iter()
                        .filter(|relay| relay.state != State::Draining)
                        .count();
                    if up == all {
                        format!("{}（{all} 台）", group.name)
                    } else {
                        format!("{}（{all} 台のうち {up} 台が Ready）", group.name)
                    }
                })
                .collect()
        };
        let (serving, standby) = (names(Role::Serving), names(Role::Standby));
        let is_up = self
            .groups
            .iter()
            .filter(|group| group.role == Role::Serving)
            .flat_map(|group| &group.relays)
            .any(|relay| relay.state == State::Ready);
        let mut text = if serving.is_empty() {
            "新しい接続を受けるリレーがありません。".to_owned()
        } else if is_up {
            format!("新しい接続は {} が受けています。", serving.join("・"))
        } else {
            format!(
                "新しい接続は {} に向かいますが、受けられるリレーがありません。",
                serving.join("・")
            )
        };
        if !standby.is_empty() {
            text += &format!("{} は待機中です。", standby.join("・"));
        }
        let down = names(Role::Down);
        if !down.is_empty() {
            text += &format!("{} は、まだ起動していません。", down.join("・"));
        }
        let leaving = self
            .groups
            .iter()
            .flat_map(|group| &group.relays)
            .filter(|relay| relay.state == State::Draining)
            .count();
        if leaving > 0 {
            text += &format!("{leaving} 台が停止処理中です。");
        }
        let total: Option<u64> = self
            .groups
            .iter()
            .filter(|group| !group.relays.is_empty())
            .map(|group| group.sessions)
            .sum();
        text += &match total {
            Some(total) => format!("接続中のセッションは合わせて {total} です。"),
            None => "セッション数は分かりません。".to_owned(),
        };
        text
    }
}

/// A workload of the release other than the relays.
#[derive(Debug, Clone, PartialEq)]
pub struct Service {
    pub name: String,
    /// The Deployment or StatefulSet.
    pub workload: String,
    /// It has an address of its own outside the cluster.
    pub is_open: bool,
    /// Where its Pods are.
    pub nodes: Vec<String>,
    pub tag: String,
    pub wanted: u64,
    pub ready: u64,
    pub restarts: u64,
    pub problem: Option<String>,
}

pub fn services(live: &LiveState) -> Vec<Service> {
    services_of(&live.objects, &live.pods)
}

pub(crate) fn services_of(objects: &ManifestSet, pods: &[Pod]) -> Vec<Service> {
    ["Deployment", "StatefulSet"]
        .into_iter()
        .flat_map(|kind| objects.of_kind(kind))
        .filter(|(_, value)| component(value) != Some("relay"))
        .map(|(name, value)| {
            let what = component(value).unwrap_or(name);
            let pods: Vec<&Pod> = pods
                .iter()
                .filter(|pod| pod.component.as_deref() == Some(what) && !pod.finished)
                .collect();
            Service {
                name: what.to_owned(),
                workload: name.to_owned(),
                is_open: objects.of_kind("Service").any(|(_, service)| {
                    service["spec"]["type"] == "LoadBalancer"
                        && service["spec"]["selector"]["app.kubernetes.io/name"] == what
                }),
                nodes: pods.iter().filter_map(|pod| pod.node.clone()).collect(),
                tag: image_tag(
                    value
                        .pointer("/spec/template/spec/containers/0/image")
                        .and_then(|image| image.as_str())
                        .unwrap_or_default(),
                )
                .to_owned(),
                wanted: value
                    .pointer("/spec/replicas")
                    .and_then(|replicas| replicas.as_u64())
                    .unwrap_or(1),
                ready: pods
                    .iter()
                    .filter(|pod| pod.ready && !pod.terminating)
                    .count() as u64,
                restarts: pods.iter().map(|pod| pod.restarts).sum(),
                problem: pods.iter().find_map(|pod| pod.problem.clone()),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub node: String,
    pub pool: Option<String>,
    pub zone: Option<String>,
    pub ready: bool,
    pub schedulable: bool,
    /// The relays on it, with their groups. The host port allows one, except
    /// for a moment while one takes over from another.
    pub relays: Vec<(String, String)>,
    /// A relay could be put here.
    pub free: bool,
}

pub fn places(live: &LiveState) -> Fetched<Vec<Place>> {
    let nodes = match &live.nodes {
        Fetched::Known(nodes) => nodes,
        Fetched::Unavailable(reason) => return Fetched::Unavailable(reason.clone()),
    };
    let topology = Topology::from_manifests(&live.objects);
    let mut on: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    for group in topology.groups.values() {
        for pod in live.relay_pods(&group.name) {
            if let Some(node) = &pod.node {
                on.entry(node)
                    .or_default()
                    .push((pod.name.clone(), group.name.clone()));
            }
        }
    }
    Fetched::Known(
        nodes
            .iter()
            .map(|node| {
                let relays = on.remove(node.name.as_str()).unwrap_or_default();
                Place {
                    node: node.name.clone(),
                    pool: node.pool.clone(),
                    zone: node.zone.clone(),
                    ready: node.ready,
                    schedulable: node.schedulable,
                    free: relays.is_empty()
                        && topology.groups.values().any(|group| node.accepts(group)),
                    relays,
                }
            })
            .collect(),
    )
}
