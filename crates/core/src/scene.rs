//! Everything the pictures show around the Pods: who talks to whom, what a
//! change does to each of them, and what to expect while it is applied. How it
//! is drawn is up to the app.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    assess::{Fate, Finding},
    collect::Snapshot,
    diff::{Action, Effect, ObjectChange, diff},
    live::{Fetched, LiveState},
    map::{Group, Map, Place, Replica, Role, State, entries, places},
    object::{ManifestSet, ObjectId},
    phase::list,
    topology::{Rollout, Topology, Workload, host_of, leads},
};

/// One thing in the picture.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    Clients,
    Entry(ObjectId),
    /// The Pods of one workload.
    Group(ObjectId),
    /// By its name, or what stands for one.
    Pod(String),
    Node(String),
    Zone(String),
}

/// What a change does to a thing, the most striking first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    Unexplained,
    Removes,
    Replaces,
    Redirects,
    Adds,
    Changes,
}

impl Mark {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unexplained => "影響は未確認",
            Self::Removes => "なくなる",
            Self::Replaces => "入れ替わる",
            Self::Redirects => "行き先が変わる",
            Self::Adds => "新しくできる",
            Self::Changes => "設定が変わる",
        }
    }

    fn of(change: &ObjectChange) -> Self {
        match (change.effect, change.action) {
            (Effect::Unexplained | Effect::Rejected, _) => Self::Unexplained,
            (_, Action::Delete) => Self::Removes,
            (_, Action::Create) => Self::Adds,
            (Effect::Stopped | Effect::Closed | Effect::DataDeleted, _) => Self::Removes,
            (Effect::Restarted, _) => Self::Replaces,
            (Effect::Redirected, _) => Self::Redirects,
            _ => Self::Changes,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub map: Map,
    /// The groups to look at: what takes connections, and what a change
    /// touches. The others are there for the connections between them.
    pub front: BTreeSet<ObjectId>,
    /// From the one that calls to the one that is called.
    pub links: BTreeSet<(Key, Key)>,
    pub nodes: Fetched<Vec<Place>>,
    /// With the objects that change, as the review names them.
    pub marks: BTreeMap<Key, Vec<(Mark, String)>>,
    /// Changed objects that have no place in the picture.
    pub elsewhere: Vec<String>,
    /// The groups an entry turns away from.
    pub turns: BTreeSet<(ObjectId, ObjectId)>,
}

/// The moments of a change, in the order in which they come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum When {
    Now,
    /// Before and after in one picture.
    Difference,
    Applied,
    Settled,
}

impl When {
    pub fn label(self) -> &'static str {
        match self {
            Self::Now => "いま",
            Self::Difference => "変わるところ",
            Self::Applied => "適用した直後",
            Self::Settled => "落ち着いた後",
        }
    }

    /// Whether Bicuspid expects this, and nobody has seen it.
    pub fn is_expected(self) -> bool {
        matches!(self, Self::Applied | Self::Settled)
    }
}

/// One stage of what a change does.
#[derive(Debug, Clone, PartialEq)]
pub struct Beat {
    pub when: When,
    pub text: String,
    pub scene: Scene,
}

/// What takes connections, or could. In a release that nobody connects to,
/// everything. What is switched off only takes the room of the others.
fn front(map: &Map) -> BTreeSet<ObjectId> {
    let ids = |all: bool| {
        map.groups
            .iter()
            .filter(|group| {
                all || match group.role {
                    Role::Internal => false,
                    Role::Stopped => !group.pods.is_empty(),
                    Role::Serving | Role::Standby | Role::Down => true,
                }
            })
            .map(|group| group.id.clone())
            .collect()
    };
    let front: BTreeSet<ObjectId> = ids(false);
    if front.is_empty() { ids(true) } else { front }
}

impl Scene {
    pub fn now(live: &LiveState) -> Self {
        let map = Map::now(live);
        Self {
            front: front(&map),
            map,
            links: links(&Topology::now(live)),
            nodes: places(live),
            marks: BTreeMap::new(),
            elsewhere: Vec::new(),
            turns: BTreeSet::new(),
        }
    }

    /// Now, while a change is applied: what it touches is in front, and what
    /// it leads to has the settings that the cluster does not list.
    pub fn watched(
        live: &LiveState,
        after: &Topology,
        touched: impl Iterator<Item = ObjectId>,
    ) -> Self {
        let mut scene = Self::now(live);
        let touched = touched.filter(|id| scene.map.group(id).is_some());
        scene.front.extend(touched);
        scene.links.extend(links(after));
        scene
    }

    /// Now and afterwards in one picture: what goes is still in it, and what
    /// comes already is.
    pub fn planned(review: &Snapshot) -> Self {
        let live = review.live.known();
        let (before, after) = (
            Topology::new(&review.before, live),
            Topology::new(&review.after, live),
        );
        let mut map = Map::planned(review);
        // An entry that goes is in the picture until it is gone.
        for old in entries(&before) {
            if map.entries.iter().all(|entry| entry.id != old.id) {
                map.entries.push(old);
            }
        }
        map.entries.sort_by(|a, b| a.id.cmp(&b.id));
        let (marks, elsewhere) = marks(review, &map, &before, &after);
        let mut links = links(&after);
        links.extend(self::links(&before));
        let changes = |group: &Group| {
            let is_touched =
                |pod: &Replica| matches!(pod.state, State::Planned(fate) if fate != Fate::Keeps);
            group.pods.iter().any(is_touched)
        };
        let mut front = front(&map);
        front.extend(
            map.groups
                .iter()
                .filter(|group| changes(group))
                .map(|group| group.id.clone()),
        );
        Self {
            turns: before
                .entries
                .iter()
                .flat_map(|entry| {
                    let left = after
                        .entry(&entry.id)
                        .map_or_else(BTreeSet::new, |entry| after.behind(entry));
                    before
                        .behind(entry)
                        .into_iter()
                        .filter(|id| !left.contains(id))
                        .map(|id| (entry.id.clone(), id.clone()))
                        .collect::<Vec<_>>()
                })
                .collect(),
            map,
            front,
            links,
            nodes: match &review.live {
                Fetched::Known(live) => places(live),
                Fetched::Unavailable(reason) => Fetched::Unavailable(reason.clone()),
            },
            marks,
            elsewhere,
        }
    }

    pub fn mark(&self, key: &Key) -> Option<Mark> {
        self.marks.get(key)?.iter().map(|(mark, _)| *mark).min()
    }

    /// The things a finding names, in its title and evidence first.
    pub fn about(&self, finding: &Finding) -> Vec<Key> {
        let evidence = finding.evidence.join("\n");
        [
            format!("{}\n{evidence}", finding.title),
            finding.impact.clone(),
        ]
        .iter()
        .map(|text| self.named_in(text))
        .find(|keys| !keys.is_empty())
        .unwrap_or_default()
    }

    /// The things a text names.
    pub fn named_in(&self, text: &str) -> Vec<Key> {
        let words: BTreeSet<&str> = text
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .filter(|word| !word.is_empty())
            .collect();
        // `web.shop.svc.cluster.local` names it as well.
        let named = |name: &str| {
            words.iter().any(|word| {
                word.strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
        };
        let mut keys: Vec<Key> = self
            .map
            .pods()
            // One without a name yet is called by what is said of it.
            .filter(|pod| named(&pod.name) || pod.name.contains(' ') && text.contains(&pod.name))
            .map(|pod| Key::Pod(pod.name.clone()))
            .collect();
        let entries = self.map.entries.iter().filter(|entry| {
            text.contains(&entry.id.to_string())
                || entry.hosts.iter().any(|host| words.contains(host_of(host)))
                || named(&entry.id.name)
                    && self
                        .map
                        .groups
                        .iter()
                        .all(|group| group.id.name != entry.id.name)
        });
        keys.extend(entries.map(|entry| Key::Entry(entry.id.clone())));
        if keys.is_empty() {
            keys.extend(
                self.map
                    .groups
                    .iter()
                    .filter(|group| named(group.name()))
                    .map(|group| Key::Group(group.id.clone())),
            );
        }
        if keys.is_empty() && text.contains("入口") {
            keys.extend(
                self.map
                    .entries
                    .iter()
                    .map(|entry| Key::Entry(entry.id.clone())),
            );
        }
        keys
    }
}

/// What a Service is for those in the release that call it.
fn called(name: &str, topology: &Topology) -> BTreeSet<Key> {
    let Some(service) = topology.services.get(name) else {
        return BTreeSet::new();
    };
    match &service.pod {
        Some(pod) => [Key::Pod(pod.clone())].into(),
        None => service.targets.iter().cloned().map(Key::Group).collect(),
    }
}

fn links(topology: &Topology) -> BTreeSet<(Key, Key)> {
    topology
        .calls
        .iter()
        .flat_map(|(from, service)| {
            called(service, topology)
                .into_iter()
                .map(|to| (Key::Group(from.clone()), to))
        })
        .filter(|(from, to)| from != to)
        .collect()
}

/// Where an object belongs in the picture.
fn place(id: &ObjectId, objects: &ManifestSet, topology: &Topology) -> Vec<Key> {
    let Some(value) = objects.get(&id.kind, &id.name) else {
        return Vec::new();
    };
    let groups = |matches: &dyn Fn(&Workload) -> bool| -> Vec<Key> {
        topology
            .workloads
            .values()
            .filter(|workload| matches(workload))
            .map(|workload| Key::Group(workload.id.clone()))
            .collect()
    };
    if topology.workloads.contains_key(id) {
        return vec![Key::Group(id.clone())];
    }
    match id.kind.as_str() {
        "Ingress" => vec![Key::Entry(id.clone())],
        "Service" => {
            let entries: Vec<Key> = topology
                .entries
                .iter()
                .filter(|entry| entry.services.contains(&id.name))
                .map(|entry| Key::Entry(entry.id.clone()))
                .collect();
            if entries.is_empty() {
                called(&id.name, topology).into_iter().collect()
            } else {
                entries
            }
        }
        "HorizontalPodAutoscaler" => {
            let target = &value["spec"]["scaleTargetRef"];
            groups(&|one| target["kind"] == *one.id.kind && target["name"] == *one.id.name)
        }
        "PodDisruptionBudget" => {
            let selector = &value["spec"]["selector"]["matchLabels"];
            groups(&|one| {
                selector.as_object().is_some_and(|selector| {
                    !selector.is_empty()
                        && selector
                            .iter()
                            .all(|(key, value)| one.labels.get(key).is_some_and(|own| value == own))
                })
            })
        }
        _ => groups(&|one| one.uses().contains(id)),
    }
}

type Marks = BTreeMap<Key, Vec<(Mark, String)>>;

fn marks(
    review: &Snapshot,
    map: &Map,
    before: &Topology,
    after: &Topology,
) -> (Marks, Vec<String>) {
    let mut marks = Marks::new();
    let mut elsewhere = Vec::new();
    for change in diff(&review.before, &review.after) {
        let target = change.id.to_string();
        let mut keys = place(&change.id, &review.after, after);
        if keys.is_empty() {
            keys = place(&change.id, &review.before, before);
        }
        // An address counts as gone, not as a change to what is behind it.
        keys.retain(|key| match key {
            Key::Entry(id) => map.entries.iter().any(|entry| entry.id == *id),
            _ => true,
        });
        if keys.is_empty() {
            elsewhere.push(target);
            continue;
        }
        for key in keys {
            marks
                .entry(key)
                .or_default()
                .push((Mark::of(&change), target.clone()));
        }
    }
    for pod in map.pods() {
        let mark = match pod.state {
            State::Planned(Fate::Starts) => Mark::Adds,
            State::Planned(Fate::Stops | Fate::MayStop) => Mark::Removes,
            State::Planned(Fate::Replaced) => Mark::Replaces,
            _ => continue,
        };
        marks
            .entry(Key::Pod(pod.name.clone()))
            .or_default()
            .push((mark, format!("Pod/{}", pod.name)));
    }
    (marks, elsewhere)
}

/// The change as a story: now, what it touches, right after it is applied, and
/// once it has settled. The last two are what Bicuspid expects, not what it saw.
pub fn story(review: &Snapshot) -> Vec<Beat> {
    let mut overlay = Scene::planned(review);
    let mut beats = Vec::new();
    if let Fetched::Known(live) = &review.live {
        let now = Scene::now(live);
        beats.push(Beat {
            when: When::Now,
            text: now.map.summary(),
            scene: Scene {
                front: overlay
                    .front
                    .iter()
                    .filter(|id| now.map.group(id).is_some())
                    .cloned()
                    .collect(),
                // The settings the cluster does not list.
                links: links(&Topology::new(&review.before, Some(live))),
                ..now
            },
        });
    }
    let changed = !overlay.marks.is_empty() || !overlay.elsewhere.is_empty();
    let after = changed.then(|| after(review, &overlay));
    let before = Topology::new(&review.before, review.live.known());
    for group in &mut overlay.map.groups {
        let old = before.workloads.get(&group.id).map(Workload::version);
        if let Some(old) = old.filter(|old| *old != group.tag) {
            group.tag = format!("{old} → {}", group.tag);
        }
    }
    beats.push(Beat {
        when: When::Difference,
        text: if changed {
            "色の付いた所が変わります。灰色の所は変わりません。".to_owned()
        } else {
            "変わる所はありません。".to_owned()
        },
        scene: overlay,
    });
    beats.extend(after.into_iter().flatten());
    beats
}

fn is_up(pod: &Replica) -> bool {
    matches!(
        pod.state,
        State::Ready | State::Planned(Fate::Keeps | Fate::MayStop)
    )
}

/// The Pods of a group right after the change is applied, and at the end.
fn settle(group: &Group, topology: &Topology, is_known: bool) -> (Vec<Replica>, Vec<Replica>) {
    let workload = topology.workloads.get(&group.id);
    let wanted = workload.map_or(0, |workload| workload.replicas as usize);
    let is_stateful = group.id.kind == "StatefulSet";
    let is_replaced = |pod: &Replica| pod.state == State::Planned(Fate::Replaced);
    let replaced = group.pods.iter().filter(|pod| is_replaced(pod)).count();
    let (surge, unavailable) = match workload.map(|workload| workload.rollout) {
        Some(Rollout::Recreate) => (0, replaced),
        Some(Rollout::Rolling { surge, unavailable }) => (surge as usize, unavailable as usize),
        Some(Rollout::OnDelete) | None => (0, 0),
    };
    let new = |number: usize, state| Replica {
        load: Some(0),
        ..Replica::unseen(
            format!("{} の新しい Pod {number}", group.name()),
            &group.id,
            state,
            group.tag.clone(),
        )
    };
    let mut at_once: Vec<Replica> = group.pods.clone();
    // A StatefulSet starts with the last one.
    let mut to_stop = unavailable;
    let order: Vec<usize> = if is_stateful {
        (0..at_once.len()).rev().collect()
    } else {
        (0..at_once.len()).collect()
    };
    for index in order {
        let pod = &mut at_once[index];
        pod.state = match pod.state {
            State::Planned(Fate::Starts) => State::Starting,
            State::Planned(Fate::Stops) => State::Draining,
            State::Planned(Fate::Replaced) if to_stop > 0 => {
                to_stop -= 1;
                State::Draining
            }
            State::Planned(Fate::Replaced) => {
                pod.is_old = true;
                State::Ready
            }
            // Nobody saw it run when the cluster could not be read.
            State::Planned(Fate::Keeps) if is_known => State::Ready,
            state => state,
        };
        if pod.state == State::Starting && pod.load.is_none() {
            pod.load = Some(0);
        }
    }
    if !is_stateful {
        let there = at_once.len();
        at_once.extend((1..=surge.min(replaced)).map(|number| new(number, State::Starting)));
        debug_assert!(at_once.len() >= there);
    }
    let mut settled = Vec::new();
    let mut fresh = 0;
    let mut stay = 0;
    for pod in &group.pods {
        match pod.state {
            State::Planned(Fate::Stops) => {}
            State::Planned(Fate::Replaced) if is_stateful => settled.push(Replica {
                // It may come back on another node.
                node: None,
                load: Some(0),
                state: State::Ready,
                tag: group.tag.clone(),
                ..pod.clone()
            }),
            State::Planned(Fate::Replaced | Fate::Starts) => {
                fresh += 1;
                settled.push(if is_stateful {
                    Replica {
                        load: Some(0),
                        state: State::Ready,
                        ..pod.clone()
                    }
                } else {
                    new(fresh, State::Ready)
                });
            }
            State::Planned(Fate::MayStop) => {
                stay += 1;
                if stay <= wanted {
                    settled.push(Replica::unseen(
                        format!("{} の残る Pod {stay}", group.name()),
                        &group.id,
                        State::Ready,
                        group.tag.clone(),
                    ));
                }
            }
            State::Planned(Fate::Keeps) if is_known => settled.push(Replica {
                state: State::Ready,
                ..pod.clone()
            }),
            _ => settled.push(pod.clone()),
        }
    }
    (at_once, settled)
}

fn after(review: &Snapshot, overlay: &Scene) -> [Beat; 2] {
    let live = review.live.known();
    let (before, after) = (
        Topology::new(&review.before, live),
        Topology::new(&review.after, live),
    );
    let mut at_once = Scene {
        marks: BTreeMap::new(),
        elsewhere: Vec::new(),
        turns: BTreeSet::new(),
        links: links(&after),
        ..overlay.clone()
    };
    at_once
        .map
        .entries
        .retain(|entry| after.entry(&entry.id).is_some());
    let mut settled = at_once.clone();
    // What was counted on the Pods that stop, `None` when unknown.
    let mut moving: BTreeMap<ObjectId, Option<u64>> = BTreeMap::new();
    for (index, group) in overlay.map.groups.iter().enumerate() {
        let (first, last) = settle(group, &after, live.is_some());
        at_once.map.groups[index].pods = first;
        settled.map.groups[index].pods = last;
        let stops = |pod: &&Replica| {
            matches!(
                pod.state,
                State::Draining | State::Planned(Fate::Stops | Fate::Replaced)
            )
        };
        let mut loads = group.pods.iter().filter(stops).peekable();
        if loads.peek().is_some() && group.is_measured {
            moving.insert(group.id.clone(), loads.map(|pod| pod.load).sum());
        }
    }
    let lost = spread(&mut settled.map, &moving, &before, &after);
    for scene in [&mut at_once, &mut settled] {
        for group in &mut scene.map.groups {
            group.load = group.pods.iter().map(|pod| pod.load).sum();
        }
    }
    [
        Beat {
            when: When::Applied,
            text: tell_at_once(&at_once.map, overlay, &before),
            scene: at_once,
        },
        Beat {
            when: When::Settled,
            text: tell_settled(&settled.map, overlay, &moving, lost),
            scene: settled,
        },
    ]
}

/// What the change leaves broken.
fn broken(map: &Map) -> Option<String> {
    let count = map
        .pods()
        .filter(|pod| matches!(pod.state, State::Problem | State::Missing))
        .count();
    (count > 0).then(|| format!("いま動いていない {count} 台には、この変更は触れません。"))
}

/// The groups of which some Pods stop, and nobody can tell which.
fn shrinking(overlay: &Scene) -> Vec<String> {
    let all = overlay.map.groups.iter();
    all.filter(|group| {
        let mut pods = group.pods.iter();
        pods.any(|pod| pod.state == State::Planned(Fate::MayStop))
    })
    .map(|group| {
        format!(
            "{} の {} 台のうちどれが止まるかは、Kubernetes が決めます。",
            group.name(),
            group.pods.len()
        )
    })
    .collect()
}

fn tell_at_once(map: &Map, overlay: &Scene, before: &Topology) -> String {
    let mut text = Vec::new();
    let takes = |id: &ObjectId| {
        map.group(id)
            .is_some_and(|group| group.pods.iter().any(is_up))
    };
    let mut shut = map
        .entries
        .iter()
        .filter(|entry| !entry.targets.iter().any(takes))
        .peekable();
    if shut.peek().is_some() {
        text.push(format!(
            "入口 {} に、新しい接続を受けられる Pod がありません。",
            list(shut.map(|entry| &entry.id))
        ));
    }
    let place = text.len();
    let served = before.serving();
    let leaving: Vec<&Replica> = map
        .groups
        .iter()
        .filter(|group| served.contains(&group.id))
        .flat_map(|group| &group.pods)
        .filter(|pod| pod.state == State::Draining)
        .collect();
    let carried: u64 = leaving.iter().filter_map(|pod| pod.load).sum();
    match &map.measure {
        Some(measure) if carried > 0 => text.push(format!(
            "止まり始めた {} 台の {carried} {measure}は、{}。",
            leaving.len(),
            if map.is_rate {
                "ほかの Pod が受けます"
            } else {
                "つなぎ直しになります"
            }
        )),
        _ if leaving.is_empty() => {}
        _ if map.is_rate => text.push(format!(
            "止まり始めた {} 台の分は、ほかの Pod が受けます。",
            leaving.len()
        )),
        _ => text.push(format!(
            "止まり始めた {} 台の接続は、つなぎ直しになります。",
            leaving.len()
        )),
    }
    let mut is_touched = !leaving.is_empty();
    for (group, planned) in map.groups.iter().zip(&overlay.map.groups) {
        let count = |state| group.pods.iter().filter(|pod| pod.state == state).count();
        let is_served = served.contains(&group.id);
        let has = |fate| {
            let mut pods = planned.pods.iter();
            pods.any(|pod| pod.state == State::Planned(fate))
        };
        is_touched |= is_served && (has(Fate::Replaced) || has(Fate::MayStop));
        if has(Fate::Replaced) {
            text.push(format!(
                "{} は、順に新しい Pod へ入れ替わっていきます。",
                group.name()
            ));
            continue;
        }
        for (count, begins) in [
            (count(State::Starting), "起動し始めます"),
            // The others were told above.
            (
                if is_served { 0 } else { count(State::Draining) },
                "止まり始めます",
            ),
        ] {
            if count > 0 {
                text.push(format!("{} の {count} 台が{begins}。", group.name()));
            }
        }
    }
    text.extend(shrinking(overlay));
    if !is_touched && !served.is_empty() {
        text.insert(
            place,
            "いま接続を受けている Pod には触れません。".to_owned(),
        );
    } else if text.is_empty() {
        text.push("動いている Pod には触れません。".to_owned());
    }
    text.extend(broken(map));
    text.concat()
}

fn tell_settled(
    map: &Map,
    overlay: &Scene,
    moving: &BTreeMap<ObjectId, Option<u64>>,
    lost: bool,
) -> String {
    let mut text = Vec::new();
    let total: Option<u64> = moving.values().copied().sum();
    match (&map.measure, total) {
        _ if lost => {
            text.push("つなぎ直す先がなく、接続は切れたままになります。".to_owned());
        }
        (Some(measure), None) => text.push(format!(
            "いまの{measure}が分からないので、移った後の数も分かりません。"
        )),
        (Some(measure), Some(1..)) => text.push(format!(
            "{}{measure}が、均等に分かれた場合の図です。実際の数はライブで確かめます。",
            if map.is_rate {
                ""
            } else {
                "つなぎ直した"
            }
        )),
        _ => text.push("新しい Pod が、すべて起動した後の図です。".to_owned()),
    }
    let turned: Vec<&ObjectId> = overlay.turns.iter().map(|(_, id)| id).collect();
    if !turned.is_empty() && moving.is_empty() && !lost {
        let still: Vec<&ObjectId> = turned
            .into_iter()
            .filter(|id| map.group(id).is_some_and(|group| !group.pods.is_empty()))
            .collect();
        if !still.is_empty() {
            text.push(format!(
                "いまの接続は、切れるまで {} に残ります。",
                list(still)
            ));
        }
    }
    text.extend(broken(map));
    text.concat()
}

/// Hands what the stopping Pods carried to those that take new connections.
/// Whether some of it has nowhere to go.
fn spread(
    map: &mut Map,
    moving: &BTreeMap<ObjectId, Option<u64>>,
    before: &Topology,
    after: &Topology,
) -> bool {
    let leads = leads(before, after);
    let serves = after.serving();
    let mut lost = false;
    for (from, load) in moving {
        let mut takers: BTreeSet<&ObjectId> = leads
            .iter()
            .filter(|(_, old, _)| old.contains(from))
            .flat_map(|(_, _, new)| new)
            .copied()
            .collect();
        if takers.is_empty() && serves.contains(from) {
            takers.insert(from);
        }
        let mut pods: Vec<&mut Replica> = map
            .groups
            .iter_mut()
            .filter(|group| takers.contains(&group.id))
            .flat_map(|group| &mut group.pods)
            .filter(|pod| is_up(pod))
            .collect();
        let count = pods.len() as u64;
        lost |= count == 0 && *load != Some(0);
        for (index, pod) in (0..).zip(&mut pods) {
            pod.load = pod
                .load
                .zip(*load)
                .map(|(own, load)| own + load / count + u64::from(index < load % count));
        }
    }
    lost
}
