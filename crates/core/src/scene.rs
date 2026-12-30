//! Everything the pictures show around the relays: the other workloads, who
//! talks to whom, what a change does to each of them, and what to expect while
//! it is applied. How it is drawn is up to the app.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::{
    assess::{Fate, Finding},
    collect::Snapshot,
    diff::{Action, Effect, ObjectChange, diff},
    live::{Fetched, LiveState, Pod},
    map::{Map, Place, Role, Service, State, places, services_of},
    object::{ManifestSet, component},
    relay::{Topology, host_of},
};

/// One thing in the picture.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    Clients,
    /// The shared address.
    Address,
    Group(String),
    Relay(String),
    /// Another workload, by component.
    Part(String),
    Node(String),
    Zone(String),
}

/// What a change does to a thing, the most striking first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    Unexplained,
    Removes,
    Restarts,
    Redirects,
    Adds,
    Changes,
}

impl Mark {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unexplained => "影響は未確認",
            Self::Removes => "なくなる",
            Self::Restarts => "再起動する",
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
            (Effect::Restarted, _) => Self::Restarts,
            (Effect::Redirected, _) => Self::Redirects,
            _ => Self::Changes,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub map: Map,
    pub parts: Vec<Service>,
    /// From the one that calls to the one that is called.
    pub links: BTreeSet<(Key, Key)>,
    pub nodes: Fetched<Vec<Place>>,
    /// With the objects that change, as the review names them.
    pub marks: BTreeMap<Key, Vec<(Mark, String)>>,
    /// Changed objects that have no place in the picture.
    pub elsewhere: Vec<String>,
    /// The group the shared address turns away from.
    pub turns_from: Option<String>,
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

    /// Whether Cutover expects this, and nobody has seen it.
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

impl Scene {
    pub fn now(live: &LiveState) -> Self {
        Self {
            map: Map::now(live),
            parts: services_of(&live.objects, &live.pods),
            links: links(&live.objects),
            nodes: places(live),
            marks: BTreeMap::new(),
            elsewhere: Vec::new(),
            turns_from: None,
        }
    }

    /// Now and afterwards in one picture: what goes is still in it, and what
    /// comes already is.
    pub fn planned(review: &Snapshot) -> Self {
        let live = review.live.known();
        let pods = live.map_or(&[][..], |live| &live.pods);
        let mut parts = services_of(&review.after, pods);
        for old in services_of(&review.before, pods) {
            if parts.iter().all(|part| part.name != old.name) {
                parts.push(old);
            }
        }
        parts.sort_by(|a, b| a.name.cmp(&b.name));
        let map = Map::planned(review);
        let (marks, elsewhere) = marks(review, &map);
        let mut links = links(&review.after);
        links.extend(self::links(&review.before));
        let target = |objects| {
            Topology::from_manifests(objects)
                .shared
                .and_then(|shared| shared.group)
        };
        let (from, to) = (target(&review.before), target(&review.after));
        Self {
            turns_from: from.filter(|from| to.as_ref() != Some(from)),
            map,
            parts,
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
        // `moqt-relay-0.moqt.svc.cluster.local` names the relay as well.
        let named = |name: &str| {
            words.iter().any(|word| {
                word.strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
        };
        let relays = || self.map.groups.iter().flat_map(|group| &group.relays);
        let mut keys: Vec<Key> = relays()
            .filter(|relay| {
                named(&relay.name)
                    || relay
                        .host
                        .as_deref()
                        .is_some_and(|host| words.contains(host_of(host)))
            })
            .map(|relay| Key::Relay(relay.name.clone()))
            .collect();
        if keys.is_empty() {
            keys.extend(
                self.map
                    .groups
                    .iter()
                    .filter(|group| named(&group.name) || named(&group.workload))
                    .map(|group| Key::Group(group.name.clone())),
            );
        }
        let is_shared = self
            .map
            .shared
            .as_ref()
            .is_some_and(|shared| words.contains(shared.service.as_str()));
        if is_shared && keys.is_empty() || text.contains("共有アドレス") {
            keys.push(Key::Address);
        }
        keys.extend(
            self.parts
                .iter()
                .filter(|part| named(&part.name) || named(&part.workload))
                .map(|part| Key::Part(part.name.clone())),
        );
        keys
    }
}

/// The hosts in every URL below `value`.
fn hosts<'a>(value: &'a Value, found: &mut BTreeSet<&'a str>) {
    match value {
        Value::String(text) => found.extend(
            text.match_indices("://")
                .map(|(at, _)| {
                    text[at + 3..]
                        .split(['/', '"', '\'', '\\', ' ', ','])
                        .next()
                        .unwrap_or_default()
                })
                .map(|authority| host_of(authority.rsplit('@').next().unwrap_or(authority))),
        ),
        Value::Array(items) => items.iter().for_each(|item| hosts(item, found)),
        Value::Object(map) => map.values().for_each(|item| hosts(item, found)),
        _ => {}
    }
}

/// The ConfigMaps a Pod template reads.
fn config_maps<'a>(value: &'a Value, found: &mut BTreeSet<&'a str>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| config_maps(item, found)),
        Value::Object(map) => {
            for (key, item) in map {
                if matches!(
                    key.as_str(),
                    "configMap" | "configMapRef" | "configMapKeyRef"
                ) {
                    found.extend(item["name"].as_str());
                }
                config_maps(item, found);
            }
        }
        _ => {}
    }
}

/// What a workload is in the picture.
fn workload_key(name: &str, value: &Value, topology: &Topology) -> Key {
    match topology
        .groups
        .values()
        .find(|group| group.stateful_set == name)
    {
        Some(group) => Key::Group(group.name.clone()),
        None => Key::Part(component(value).unwrap_or(name).to_owned()),
    }
}

fn workloads(objects: &ManifestSet) -> impl Iterator<Item = (&str, &Value)> {
    ["Deployment", "StatefulSet"]
        .into_iter()
        .flat_map(|kind| objects.of_kind(kind))
}

/// What the Pods behind a Service are in the picture.
fn service_key(name: &str, value: &Value, topology: &Topology) -> Option<Key> {
    if topology
        .shared
        .as_ref()
        .is_some_and(|shared| shared.service == name)
    {
        return Some(Key::Address);
    }
    let selector = &value["spec"]["selector"];
    if let Some(pod) = selector["statefulset.kubernetes.io/pod-name"].as_str() {
        return Some(Key::Relay(pod.to_owned()));
    }
    match selector["app.kubernetes.io/name"].as_str()? {
        "relay" => None,
        part => Some(Key::Part(part.to_owned())),
    }
}

/// Who is set up to call whom, read from the URLs in the settings. A caller
/// that learns the address some other way is not in it.
fn links(objects: &ManifestSet) -> BTreeSet<(Key, Key)> {
    let topology = Topology::from_manifests(objects);
    let mut links = BTreeSet::new();
    for (name, value) in workloads(objects) {
        let from = workload_key(name, value, &topology);
        let template = &value["spec"]["template"];
        let (mut found, mut configs) = (BTreeSet::new(), BTreeSet::new());
        hosts(template, &mut found);
        config_maps(template, &mut configs);
        for config in configs {
            if let Some(config) = objects.get("ConfigMap", config) {
                hosts(&config["data"], &mut found);
            }
        }
        for host in found {
            let service = host.split('.').next().unwrap_or(host);
            let to = objects
                .get("Service", service)
                .and_then(|value| service_key(service, value, &topology));
            if let Some(to) = to.filter(|to| *to != from) {
                links.insert((from.clone(), to));
            }
        }
    }
    links
}

type Marks = BTreeMap<Key, Vec<(Mark, String)>>;

fn marks(review: &Snapshot, map: &Map) -> (Marks, Vec<String>) {
    let (before, after) = (
        Topology::from_manifests(&review.before),
        Topology::from_manifests(&review.after),
    );
    let mut marks = Marks::new();
    let mut elsewhere = Vec::new();
    for change in diff(&review.before, &review.after) {
        let (kind, name) = (change.id.kind.as_str(), change.id.name.as_str());
        let key = [(&review.after, &after), (&review.before, &before)]
            .into_iter()
            .find_map(|(objects, topology)| {
                let value = objects.get(kind, name)?;
                if kind == "Service" {
                    return service_key(name, value, topology);
                }
                // A ConfigMap or an account has the name of its workload.
                workloads(objects)
                    .find(|(workload, _)| *workload == name)
                    .map(|(workload, value)| workload_key(workload, value, topology))
            });
        let target = change.id.to_string();
        match key {
            Some(key) => marks
                .entry(key)
                .or_default()
                .push((Mark::of(&change), target)),
            None => elsewhere.push(target),
        }
    }
    for relay in map.groups.iter().flat_map(|group| &group.relays) {
        let mark = match relay.state {
            State::Planned(Fate::Starts) => Mark::Adds,
            State::Planned(Fate::Drains) => Mark::Removes,
            State::Planned(Fate::Restarts) => Mark::Restarts,
            _ => continue,
        };
        marks
            .entry(Key::Relay(relay.name.clone()))
            .or_default()
            .push((mark, format!("Pod/{}", relay.name)));
    }
    (marks, elsewhere)
}

/// The change as a story: now, what it touches, right after it is applied, and
/// once it has settled. The last two are what Cutover expects, not what it saw.
pub fn story(review: &Snapshot) -> Vec<Beat> {
    let overlay = Scene::planned(review);
    let mut beats = Vec::new();
    if let Fetched::Known(live) = &review.live {
        beats.push(Beat {
            when: When::Now,
            text: Map::now(live).summary(),
            scene: Scene {
                // The settings the cluster does not list.
                links: links(&review.before),
                ..Scene::now(live)
            },
        });
    }
    let changed = !overlay.marks.is_empty() || !overlay.elsewhere.is_empty();
    let after = after(review, &overlay);
    beats.push(Beat {
        when: When::Difference,
        text: if changed {
            "色の付いた所が変わります。灰色の所は変わりません。".to_owned()
        } else {
            "変わる所はありません。".to_owned()
        },
        scene: overlay.clone(),
    });
    if changed {
        beats.extend(after);
    }
    beats
}

fn is_up(state: State) -> bool {
    matches!(state, State::Ready)
}

fn after(review: &Snapshot, overlay: &Scene) -> [Beat; 2] {
    let still = |scene: Scene| Scene {
        marks: BTreeMap::new(),
        elsewhere: Vec::new(),
        turns_from: None,
        links: links(&review.after),
        ..scene
    };
    let mut at_once = still(overlay.clone());
    for group in &mut at_once.map.groups {
        // A StatefulSet restarts its Pods one by one, the last one first.
        let first = group
            .relays
            .iter()
            .rposition(|relay| relay.state == State::Planned(Fate::Restarts));
        for (index, relay) in group.relays.iter_mut().enumerate() {
            relay.state = match relay.state {
                State::Planned(Fate::Starts) => State::Starting,
                State::Planned(Fate::Drains) => State::Draining,
                State::Planned(Fate::Restarts) if Some(index) == first => State::Draining,
                State::Planned(_) => State::Ready,
                state => state,
            };
            if relay.state == State::Starting {
                relay.sessions = Some(0);
            }
        }
    }
    at_once.parts.retain(|part| {
        !matches!(
            overlay.mark(&Key::Part(part.name.clone())),
            Some(Mark::Removes)
        )
    });

    let mut settled = at_once.clone();
    let total: Option<u64> = overlay
        .map
        .groups
        .iter()
        .flat_map(|group| &group.relays)
        .filter(|relay| relay.state != State::Planned(Fate::Starts))
        .map(|relay| relay.sessions)
        .sum();
    for group in &mut settled.map.groups {
        let goes = |name: &String| {
            overlay
                .map
                .groups
                .iter()
                .flat_map(|group| &group.relays)
                .any(|relay| relay.name == *name && relay.state == State::Planned(Fate::Drains))
        };
        group.relays.retain(|relay| !goes(&relay.name));
        for relay in &mut group.relays {
            relay.state = State::Ready;
        }
    }
    let moves = at_once
        .map
        .groups
        .iter()
        .flat_map(|group| &group.relays)
        .any(|relay| relay.state == State::Draining);
    if moves {
        spread(&mut settled.map, total);
    }
    for scene in [&mut at_once, &mut settled] {
        for group in &mut scene.map.groups {
            group.sessions = group.relays.iter().map(|relay| relay.sessions).sum();
        }
    }
    let open = at_once
        .map
        .groups
        .iter()
        .filter(|group| group.role == Role::Serving)
        .flat_map(|group| &group.relays)
        .any(|relay| is_up(relay.state));
    let leaving: u64 = at_once
        .map
        .groups
        .iter()
        .flat_map(|group| &group.relays)
        .filter(|relay| relay.state == State::Draining)
        .filter_map(|relay| relay.sessions)
        .sum();
    let mut text = Vec::new();
    if !open {
        text.push("新しい接続を受けられるリレーがありません。".to_owned());
    }
    if leaving > 0 {
        text.push(format!(
            "{leaving} セッションに、別のリレーへつなぎ直すよう知らせます。"
        ));
    }
    if text.is_empty() {
        text.push("いまの接続には触れません。".to_owned());
    }
    [
        Beat {
            when: When::Applied,
            text: text.concat(),
            scene: at_once,
        },
        Beat {
            when: When::Settled,
            text: match (moves, total) {
                (true, None) => {
                    "いまのセッション数が分からないので、移った後の数も分かりません。".to_owned()
                }
                (true, Some(1..)) if serving(&settled.map) == 0 => {
                    "つなぎ直す先がなく、セッションは切れたままになります。".to_owned()
                }
                (true, Some(1..)) => {
                    "セッションが均等に分かれた場合の図です。実際の数はライブで確かめます。"
                        .to_owned()
                }
                _ => "すべてのリレーが起動した後の図です。".to_owned(),
            },
            scene: settled,
        },
    ]
}

fn serving(map: &Map) -> usize {
    map.groups
        .iter()
        .filter(|group| group.role == Role::Serving)
        .map(|group| group.relays.len())
        .sum()
}

/// Moves the clients to the relays that take new ones.
fn spread(map: &mut Map, total: Option<u64>) {
    let relays = serving(map) as u64;
    let mut index = 0;
    for group in &mut map.groups {
        let serves = group.role == Role::Serving;
        for relay in &mut group.relays {
            relay.sessions = if serves {
                let share = total.map(|total| total / relays + u64::from(index < total % relays));
                index += 1;
                share
            } else {
                Some(0)
            };
        }
    }
}

impl Service {
    /// The nodes its Pods run on.
    pub(crate) fn nodes_of(pods: &[&Pod]) -> Vec<String> {
        pods.iter().filter_map(|pod| pod.node.clone()).collect()
    }
}
