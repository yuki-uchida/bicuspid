//! The moving picture of a release: whatever changes between two scenes moves
//! to its new place.

mod floor;
mod flow;
#[cfg(test)]
mod golden;
pub mod ink;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bicuspid_core::{
    assess::{Fate, Level},
    map::{Entry, Group, Map, Replica, Role, State},
    object::ObjectId,
    review::Review,
    scene::{Key, Mark, Scene},
    watch::{Event, EventKind},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, ElementExt as _, Icon, Sizable as _, StyledExt as _, button::*, h_flex,
    tooltip::Tooltip, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{
    draw::{Tints, chip, event_color, field_rows, level_color, mono, muted, pin, told},
    icons,
};
use ink::{At, Ink, Pen, Rect};

/// The ways to show a scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    #[default]
    #[serde(alias = "flow", alias = "place", alias = "solid")]
    Picture,
    List,
}

impl Look {
    pub const ALL: [Self; 2] = [Self::Picture, Self::List];

    pub fn label(self) -> &'static str {
        match self {
            Self::Picture => "図",
            Self::List => "一覧",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Picture => IconName::Waypoints,
            Self::List => IconName::List,
        }
    }
}

/// Where everything is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub boxes: BTreeMap<Key, Rect>,
    /// The groups without a place for each Pod.
    pub tiles: BTreeSet<ObjectId>,
    /// How dense it is, as an index into `flow::FITS`.
    pub fit: usize,
    pub height: f32,
}

/// What the stage is about to show.
pub struct Picture {
    /// Things keep their identity as long as this stays the same.
    pub about: (u64, i128),
    /// Another one of the same `about` is the next moment.
    pub moment: i128,
    pub scene: Scene,
    pub tints: Tints,
    /// Greys out what a change leaves alone.
    pub is_overlay: bool,
    /// Bicuspid expects this, and nobody has seen it.
    pub is_expected: bool,
    pub review: Option<Arc<Review>>,
    pub events: Vec<Event>,
}

struct Bubble {
    key: Key,
    text: String,
    kind: EventKind,
    since: Instant,
}

/// Clients that went from one group to another.
struct Move {
    from: ObjectId,
    to: ObjectId,
    dots: usize,
}

pub struct Stage {
    about: Option<(u64, i128)>,
    moment: i128,
    tints: Tints,
    scene: Rc<Scene>,
    /// What was there before, to draw what is on its way out.
    old: Rc<Scene>,
    is_overlay: bool,
    is_expected: bool,
    review: Option<Arc<Review>>,
    pins: BTreeMap<Key, Vec<(usize, Level)>>,
    from: Shown,
    to: Frame,
    since: Instant,
    moves: Vec<Move>,
    events: usize,
    bubbles: Vec<Bubble>,
    width: f32,
    /// How high the picture may be without a need to scroll.
    room: f32,
    selected: Option<Key>,
    /// What is under the mouse.
    hovered: Option<Key>,
    opened: Instant,
}

/// What was on the screen when the present transition began.
#[derive(Debug, Clone, Default)]
struct Shown {
    boxes: BTreeMap<Key, (Rect, f32)>,
    counts: BTreeMap<String, f32>,
    height: f32,
}

const MOVE: Duration = Duration::from_millis(700);
/// Clients take their time, so that an eye can follow them.
const TRAVEL: Duration = Duration::from_millis(2200);
const BUBBLE: Duration = Duration::from_secs(6);
const FRAMES: f32 = 30.;

/// One moment of the picture, with everything a canvas needs to draw it.
pub struct Shot {
    pub scene: Rc<Scene>,
    old: Rc<Scene>,
    pub boxes: BTreeMap<Key, (Rect, f32)>,
    /// By Pod, on their way from the last count to this one.
    counts: BTreeMap<String, f32>,
    tiles: BTreeSet<ObjectId>,
    grain: floor::Grain,
    /// The Pods that belong to what somebody points at.
    lit: BTreeSet<String>,
    pub width: f32,
    pub height: f32,
    pub ink: Ink,
    tints: Tints,
    /// Seconds, for what never stands still.
    pub clock: f32,
    pub is_still: bool,
    pub is_overlay: bool,
    pub is_expected: bool,
    moves: Vec<(ObjectId, ObjectId, usize)>,
    /// 0 to 1.
    travel: f32,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.5 {
        4. * t * t * t
    } else {
        1. - (-2. * t + 2.).powi(3) / 2.
    }
}

fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

/// The groups that clients connect to, as far as they are counted.
fn counted(scene: &Scene) -> impl Iterator<Item = &Group> {
    let groups = scene.map.groups.iter();
    groups.filter(|group| group.is_measured && group.role != Role::Internal)
}

fn pods(scene: &Scene) -> impl Iterator<Item = (&Group, &Replica)> {
    let groups = scene.map.groups.iter();
    groups.flat_map(|group| group.pods.iter().map(move |pod| (group, pod)))
}

/// What is known of how much something holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Amount {
    Known(f32),
    /// Somebody should have counted, and nobody could.
    Unknown,
    NotCounted,
}

impl Shot {
    pub fn rect(&self, key: &Key) -> Option<Rect> {
        Some(self.boxes.get(key)?.0)
    }

    fn find<'a, T>(&'a self, find: impl Fn(&'a Scene) -> Option<T>) -> Option<T> {
        find(&self.scene).or_else(|| find(&self.old))
    }

    pub fn pod(&self, name: &str) -> Option<(&Group, &Replica)> {
        self.find(|scene| pods(scene).find(|(_, pod)| pod.name == name))
    }

    pub fn group(&self, id: &ObjectId) -> Option<&Group> {
        self.find(|scene| scene.map.group(id))
    }

    pub fn is_lit(&self, pod: &str) -> bool {
        self.lit.contains(pod)
    }

    /// Where a thing is and how visible, or the group that stands for it.
    fn place_of(&self, key: &Key) -> Option<(Rect, f32)> {
        self.boxes.get(key).copied().or_else(|| match key {
            Key::Pod(name) => {
                let group = self.pod(name)?.0.id.clone();
                self.boxes.get(&Key::Group(group)).copied()
            }
            _ => None,
        })
    }

    /// What a change does to a group whose Pods have no place of their own.
    fn tile_mark(&self, group: &Group) -> Option<Mark> {
        let pods = group.pods.iter().map(|pod| Key::Pod(pod.name.clone()));
        let keys = pods.chain([Key::Group(group.id.clone())]);
        keys.filter_map(|key| self.scene.mark(&key)).min()
    }

    pub fn entry(&self, id: &ObjectId) -> Option<&Entry> {
        self.find(|scene| scene.map.entries.iter().find(|entry| entry.id == *id))
    }

    /// What is counted, in words.
    pub fn told(&self, count: Option<u64>) -> String {
        let measure = self.scene.map.measure.as_deref();
        measure.map_or_else(String::new, |measure| told(measure, count))
    }

    pub fn amount(&self, pod: &str) -> Amount {
        match self.pod(pod) {
            Some((group, known)) if group.is_measured => known
                .load
                .and(self.counts.get(pod))
                .map_or(Amount::Unknown, |count| Amount::Known(*count)),
            _ => Amount::NotCounted,
        }
    }

    pub fn group_amount(&self, id: &ObjectId) -> Amount {
        let Some(group) = self.scene.map.group(id) else {
            return Amount::NotCounted;
        };
        let old = self.old.map.group(id).filter(|old| old.is_measured);
        if !(group.is_measured || group.pods.is_empty() && old.is_some()) {
            return Amount::NotCounted;
        }
        // Those on their way out still count until they are gone.
        let left = old.into_iter().flat_map(|old| &old.pods);
        let gone: f32 = left
            .filter(|pod| group.pods.iter().all(|now| now.name != pod.name))
            .filter_map(|pod| self.counts.get(&pod.name))
            .sum();
        group
            .pods
            .iter()
            .map(|pod| match self.amount(&pod.name) {
                Amount::Known(count) => Some(count),
                _ => None,
            })
            .sum::<Option<f32>>()
            .map_or(Amount::Unknown, |sum| Amount::Known(sum + gone))
    }

    /// The groups that clients connect to, and how many of them do. A group
    /// whose last Pods are just leaving is still one of them.
    fn amounts(&self) -> impl Iterator<Item = (&Group, Amount)> {
        let groups = self.scene.map.groups.iter();
        groups
            .filter(|group| group.role != Role::Internal)
            .map(|group| (group, self.group_amount(&group.id)))
            .filter(|(_, amount)| *amount != Amount::NotCounted)
    }

    /// All clients there are.
    pub fn total(&self) -> Amount {
        let mut groups = self.amounts().map(|(_, amount)| amount).peekable();
        if groups.peek().is_none() {
            return Amount::NotCounted;
        }
        groups
            .try_fold(0., |sum, amount| match amount {
                Amount::Known(count) => Some(sum + count),
                _ => None,
            })
            .map_or(Amount::Unknown, Amount::Known)
    }

    /// The same as it was counted, or `None` when nobody counts them. What is
    /// drawn may still be on its way there, but a number that nobody counted is
    /// never written.
    pub fn counted_all(&self) -> Option<Option<u64>> {
        let mut groups = counted(&self.scene).peekable();
        groups.peek()?;
        Some(groups.map(|group| group.load).sum())
    }

    /// The colour and the size of every group of clients.
    pub fn crowd(&self) -> impl Iterator<Item = (Hsla, f32)> {
        self.amounts().filter_map(|(group, amount)| match amount {
            Amount::Known(count) => {
                let key = Key::Group(group.id.clone());
                Some((self.tint(&key, &group.id), count))
            }
            _ => None,
        })
    }

    /// All that somebody counted, which is what widths are compared with. Some
    /// Pods may be missing from it, so it is never written as a total. What the
    /// inner Pods pass on is the same once more.
    pub fn scale(&self) -> f32 {
        let is_outer = |pod: &str| {
            self.pod(pod)
                .is_some_and(|(group, _)| group.role != Role::Internal)
        };
        let counts = self.counts.iter();
        let counts = counts.filter(|(pod, _)| is_outer(pod));
        counts.map(|(_, count)| count).sum::<f32>().max(1.)
    }

    /// The fullest Pod, before and after, so that levels can be compared.
    pub fn most(&self) -> f32 {
        self.scene
            .map
            .most_load()
            .max(self.old.map.most_load())
            .max(1) as f32
    }

    /// How visible a thing is: less when it comes or goes, or is not at issue.
    pub fn alpha(&self, key: &Key) -> f32 {
        let shown = self.place_of(key).map_or(0., |(_, alpha)| alpha);
        shown * if self.is_aside(key) { 0.45 } else { 1. }
    }

    pub fn is_aside(&self, key: &Key) -> bool {
        self.is_overlay
            && self.scene.mark(key).is_none()
            && match key {
                // New clients begin to go there, though nothing in it changes.
                Key::Group(id) => {
                    let is_turned_to = self.scene.map.entries.iter().any(|entry| {
                        entry.targets.contains(id)
                            && self.scene.turns.iter().any(|(from, _)| *from == entry.id)
                    });
                    !is_turned_to
                        && !self
                            .group(id)
                            .is_some_and(|group| group.pods.iter().any(|pod| self.is_marked(pod)))
                }
                Key::Clients | Key::Zone(_) => false,
                Key::Node(name) => !self.scene.map.groups.iter().any(|group| {
                    let is_group = self.scene.mark(&Key::Group(group.id.clone())).is_some();
                    group.pods.iter().any(|pod| {
                        pod.node.as_ref() == Some(name) && (self.is_marked(pod) || is_group)
                    })
                }),
                _ => true,
            }
    }

    fn is_marked(&self, pod: &Replica) -> bool {
        self.scene.mark(&Key::Pod(pod.name.clone())).is_some()
    }

    pub fn hue(&self, group: &ObjectId) -> Hsla {
        self.tints.of(&group.name, self.ink.is_dark)
    }

    /// The colour of a group, or grey when it is not at issue.
    pub fn tint(&self, key: &Key, group: &ObjectId) -> Hsla {
        let color = self.hue(group);
        if self.is_aside(key) {
            self.ink.mix(color, self.ink.faint, 0.75)
        } else {
            color
        }
    }

    /// The colour of its group, paler for a Pod of an earlier version.
    pub fn pod_hue(&self, name: &str) -> Hsla {
        let Some((group, pod)) = self.pod(name) else {
            return self.ink.faint;
        };
        let color = self.tint(&Key::Pod(name.to_owned()), &group.id);
        if pod.is_old {
            self.ink.mix(color, self.ink.faint, 0.6)
        } else {
            color
        }
    }

    /// The groups new clients go to, and whether any Pod there takes them.
    pub fn targets(&self, entry: &Entry) -> Vec<(&Group, bool)> {
        entry
            .targets
            .iter()
            .filter(|id| {
                !self
                    .scene
                    .turns
                    .contains(&(entry.id.clone(), (*id).clone()))
            })
            .filter_map(|id| self.group(id))
            .map(|group| (group, group.pods.iter().any(|pod| takes(pod.state))))
            .collect()
    }

    /// Dots that move along something: how far each of them is.
    pub fn stream(&self, count: usize, seconds: f32) -> Vec<f32> {
        let shift = if self.is_still {
            0.5
        } else {
            self.clock / seconds
        };
        (0..count)
            .map(|index| (index as f32 / count as f32 + shift).fract())
            .collect()
    }

    /// Clients on their way between groups: from, to, and how far each is.
    pub fn travellers(&self) -> Vec<(&ObjectId, &ObjectId, f32)> {
        self.moves
            .iter()
            .flat_map(|(from, to, dots)| {
                (0..*dots).filter_map(move |index| {
                    // One after the other, and all of them in time.
                    let start = index as f32 / *dots as f32 * 0.55;
                    let t = (self.travel - start) / 0.45;
                    (0. ..1.).contains(&t).then_some((from, to, ease(t)))
                })
            })
            .collect()
    }
}

/// Whether a Pod takes new clients. One that is replaced does until then, and
/// what that means is for the findings to say.
pub fn takes(state: State) -> bool {
    matches!(
        state,
        State::Ready | State::Planned(Fate::Keeps | Fate::Replaced | Fate::MayStop)
    )
}

pub fn state_color(state: State, ink: &Ink) -> Hsla {
    match state {
        State::Ready | State::Planned(Fate::Keeps) => ink.good,
        State::Starting | State::Missing => ink.info,
        State::Planned(Fate::Starts) => ink.good,
        State::Draining | State::Planned(Fate::Replaced | Fate::MayStop) => ink.warn,
        State::Problem | State::Planned(Fate::Stops) => ink.bad,
    }
}

pub fn mark_color(mark: Mark, ink: &Ink) -> Hsla {
    match mark {
        Mark::Adds => ink.good,
        Mark::Removes => ink.bad,
        Mark::Replaces => ink.warn,
        Mark::Redirects | Mark::Changes => ink.info,
        Mark::Unexplained => ink.unknown,
    }
}

impl Stage {
    pub fn new() -> Self {
        let nothing = Rc::new(Scene {
            map: Map {
                measure: None,
                is_rate: false,
                entries: Vec::new(),
                groups: Vec::new(),
            },
            front: BTreeSet::new(),
            links: BTreeSet::new(),
            nodes: bicuspid_core::live::Fetched::Known(Vec::new()),
            marks: BTreeMap::new(),
            elsewhere: Vec::new(),
            turns: BTreeSet::new(),
        });
        let now = Instant::now();
        Self {
            about: None,
            moment: 0,
            tints: Tints::default(),
            scene: nothing.clone(),
            old: nothing,
            is_overlay: false,
            is_expected: false,
            review: None,
            pins: BTreeMap::new(),
            from: Shown::default(),
            to: Frame::default(),
            since: now - TRAVEL,
            moves: Vec::new(),
            events: 0,
            bubbles: Vec::new(),
            width: 1060.,
            room: 560.,
            selected: None,
            hovered: None,
            opened: now,
        }
    }

    pub fn shows(&self, about: (u64, i128), moment: i128) -> bool {
        self.about == Some(about) && self.moment == moment
    }

    /// What the picture has counts of.
    pub fn measure(&self) -> Option<&str> {
        let map = &self.scene.map;
        let is_counted = map.groups.iter().any(|group| group.is_measured);
        map.measure.as_deref().filter(|_| is_counted)
    }

    pub fn show(&mut self, picture: Picture) {
        let is_next = self.about == Some(picture.about);
        self.from = self.shown();
        self.moves = if is_next {
            moves(&self.scene, &picture.scene)
        } else {
            Vec::new()
        };
        self.old = std::mem::replace(&mut self.scene, Rc::new(picture.scene));
        self.about = Some(picture.about);
        self.moment = picture.moment;
        self.tints = picture.tints;
        self.is_overlay = picture.is_overlay;
        self.is_expected = picture.is_expected;
        let now = Instant::now();
        if is_next && self.events <= picture.events.len() {
            for event in &picture.events[self.events..] {
                for key in spots(self.scene.named_in(&event.text)) {
                    self.bubbles.retain(|bubble| bubble.key != key);
                    self.bubbles.push(Bubble {
                        text: brief(&event.text),
                        key,
                        kind: event.kind,
                        since: now,
                    });
                }
            }
        } else {
            self.bubbles.clear();
        }
        self.events = picture.events.len();
        self.pins.clear();
        if let Some(review) = &picture.review {
            for (index, finding) in review.findings.iter().enumerate() {
                for key in fewer(&self.scene, self.scene.about(finding)) {
                    self.pins
                        .entry(key)
                        .or_default()
                        .push((index + 1, finding.level));
                }
            }
        }
        self.review = picture.review;
        if !is_next {
            self.old = self.scene.clone();
            self.selected = None;
            self.hovered = None;
            self.to.fit = 0;
        }
        self.since = if is_next { now } else { now - TRAVEL };
        self.arrange();
        // Nothing tells that the mouse left what is no longer there.
        self.selected = self.selected.take().filter(|key| self.knows(key));
        self.hovered = self.hovered.take().filter(|key| self.knows(key));
    }

    /// Whether a thing is in the picture, on its own or in its group.
    fn knows(&self, key: &Key) -> bool {
        self.to.boxes.contains_key(key)
            || matches!(key, Key::Pod(name) if pods(&self.scene).any(|(_, pod)| pod.name == *name))
    }

    /// No looser than before, so that the picture does not jump to and fro
    /// while Pods come and go.
    fn arrange(&mut self) {
        self.to = flow::arrange(&self.scene, self.width, self.room, self.to.fit);
    }

    /// Whether anything moved.
    fn resize(&mut self, width: f32, room: f32) -> bool {
        // A scroll bar that comes and goes is no reason to move everything.
        let is_same = (self.width - width).abs() < 1. && (self.room - room).abs() < 1.;
        if is_same || width < 200. {
            return false;
        }
        // A line of text more above the picture does not end what moves in it.
        if (self.width - width).abs() >= 1. {
            self.since = Instant::now() - TRAVEL;
        }
        (self.width, self.room) = (width, room);
        self.to.fit = 0;
        self.arrange();
        true
    }

    /// How high the part of the window is that the picture stands in.
    pub fn set_room(&mut self, room: f32) -> bool {
        self.resize(self.width, room.max(200.))
    }

    /// The Pods that belong to what the mouse is on, or to what is selected.
    fn lit(&self) -> BTreeSet<String> {
        let of = |key: &Key| -> BTreeSet<String> {
            pods(&self.scene)
                .filter(|(group, pod)| match key {
                    Key::Pod(name) => pod.name == *name,
                    Key::Node(node) => pod.node.as_ref() == Some(node),
                    Key::Group(id) => group.id == *id,
                    _ => false,
                })
                .map(|(_, pod)| pod.name.clone())
                .collect()
        };
        let keys = self.hovered.iter().chain(&self.selected);
        let mut lit = keys.map(of).filter(|pods| !pods.is_empty());
        lit.next().unwrap_or_default()
    }

    /// What is on the screen right now.
    fn shown(&self) -> Shown {
        let t = ease(self.since.elapsed().as_secs_f32() / MOVE.as_secs_f32());
        // Fast at first: the next count may come before this one is reached.
        let travel = ease_out(self.since.elapsed().as_secs_f32() / TRAVEL.as_secs_f32());
        let mut boxes: BTreeMap<Key, (Rect, f32)> = self
            .to
            .boxes
            .iter()
            .map(|(key, to)| {
                let place = match self.from.boxes.get(key) {
                    Some((from, alpha)) => (from.toward(*to, t), alpha + (1. - alpha) * t),
                    // Grows out of its middle.
                    None => (to.inset(8. * (1. - t)), t),
                };
                (key.clone(), place)
            })
            .collect();
        for (key, (from, alpha)) in &self.from.boxes {
            if !self.to.boxes.contains_key(key) && t < 1. {
                boxes.insert(key.clone(), (*from, alpha * (1. - t)));
            }
        }
        let mut counts: BTreeMap<String, f32> = pods(&self.scene)
            .filter_map(|(_, pod)| {
                let to = pod.load? as f32;
                let from = self.from.counts.get(&pod.name).copied().unwrap_or(to);
                Some((pod.name.clone(), from + (to - from) * travel))
            })
            .collect();
        for (pod, from) in &self.from.counts {
            if travel < 1. && !counts.contains_key(pod) {
                counts.insert(pod.clone(), from * (1. - travel));
            }
        }
        Shown {
            boxes,
            counts,
            height: if self.from.height > 0. {
                self.from.height + (self.to.height - self.from.height) * t
            } else {
                self.to.height
            },
        }
    }

    /// Where everything ends up.
    fn settled(&self) -> Shown {
        Shown {
            boxes: self
                .to
                .boxes
                .iter()
                .map(|(key, rect)| (key.clone(), (*rect, 1.)))
                .collect(),
            counts: pods(&self.scene)
                .filter_map(|(_, pod)| Some((pod.name.clone(), pod.load? as f32)))
                .collect(),
            height: self.to.height,
        }
    }

    fn shot(&self, cx: &App) -> Shot {
        let shown = if cx.reduce_motion() {
            self.settled()
        } else {
            self.shown()
        };
        Shot {
            scene: self.scene.clone(),
            old: self.old.clone(),
            boxes: shown.boxes,
            counts: shown.counts,
            tiles: self.to.tiles.clone(),
            grain: floor::Grain::of(self.to.fit),
            lit: self.lit(),
            width: self.width,
            height: shown.height,
            ink: Ink::of(cx),
            tints: self.tints.clone(),
            clock: self.opened.elapsed().as_secs_f32(),
            is_still: cx.reduce_motion(),
            is_overlay: self.is_overlay,
            is_expected: self.is_expected,
            moves: self
                .moves
                .iter()
                .map(|one| (one.from.clone(), one.to.clone(), one.dots))
                .collect(),
            travel: if cx.reduce_motion() {
                1.
            } else {
                self.since.elapsed().as_secs_f32() / TRAVEL.as_secs_f32()
            },
        }
    }

    pub fn select(&mut self, key: Option<Key>, cx: &mut Context<Self>) {
        self.selected = if self.selected == key { None } else { key };
        cx.notify();
    }

    fn hover(&mut self, key: &Key, is_over: bool, cx: &mut Context<Self>) {
        if is_over {
            self.hovered = Some(key.clone());
        } else if self.hovered.as_ref() == Some(key) {
            self.hovered = None;
        }
        cx.notify();
    }

    /// The picture is taken away from under the mouse.
    pub fn leave(&mut self) {
        self.hovered = None;
    }

    /// Opens what a finding is about, the first of them, if it is anywhere in
    /// the picture.
    pub fn point_at(&mut self, finding: usize, cx: &mut Context<Self>) -> bool {
        let mut pins = self.pins.iter();
        let found = pins.find(|(_, pins)| pins.iter().any(|(number, _)| *number == finding + 1));
        self.selected = found.map(|(key, _)| key.clone());
        cx.notify();
        self.selected.is_some()
    }
}

/// A finding about every Pod of a large group is about the group.
fn fewer(scene: &Scene, keys: Vec<Key>) -> Vec<Key> {
    let mut keys = keys;
    for group in &scene.map.groups {
        let all: Vec<Key> = group
            .pods
            .iter()
            .map(|pod| Key::Pod(pod.name.clone()))
            .collect();
        if all.len() > 3 && all.iter().all(|key| keys.contains(key)) {
            keys.retain(|key| !all.contains(key));
            keys.push(Key::Group(group.id.clone()));
        }
    }
    keys
}

/// Where to tell of an event: at the entry if that is what it is about, or else
/// at the group. A Pod shows on its own what happens to it.
fn spots(keys: Vec<Key>) -> Vec<Key> {
    let some =
        |is: fn(&Key) -> bool| -> Vec<Key> { keys.iter().filter(|key| is(key)).cloned().collect() };
    let entries = some(|key| matches!(key, Key::Entry(_)));
    if entries.is_empty() {
        some(|key| matches!(key, Key::Group(_)))
    } else {
        entries
    }
}

/// What a bubble next to the thing itself still has to say.
fn brief(text: &str) -> String {
    let text = text.strip_prefix("入口 ").unwrap_or(text);
    for cut in [" が", " の", " を", ": "] {
        if let Some((name, rest)) = text.split_once(cut)
            && name.is_ascii()
        {
            return rest.trim_start().to_owned();
        }
    }
    text.to_owned()
}

/// Which groups gained clients that other groups are losing.
fn moves<'a>(before: &'a Scene, after: &'a Scene) -> Vec<Move> {
    let count = |scene: &Scene, id: &ObjectId| scene.map.group(id)?.load;
    let mut moves = Vec::new();
    let outer = |scene: &'a Scene| {
        let groups = scene.map.groups.iter();
        groups.filter(|group| group.role != Role::Internal)
    };
    for to in outer(after) {
        let (Some(was), Some(now)) = (count(before, &to.id), to.load) else {
            continue;
        };
        if now <= was {
            continue;
        }
        // Clients also come from outside, so somebody has to be leaving.
        let from = outer(before).find(|from| {
            from.id != to.id
                && from.load > Some(0)
                && (count(after, &from.id) < from.load
                    || after.map.group(&from.id).is_some_and(|group| {
                        group.pods.iter().any(|pod| pod.state == State::Draining)
                    }))
        });
        if let Some(from) = from {
            moves.push(Move {
                from: from.id.clone(),
                to: to.id.clone(),
                dots: (now - was).min(48) as usize,
            });
        }
    }
    moves
}

/// What the Pods of a group carry together. What that is stands below the
/// clients and in the legend.
pub fn sum(group: &Group) -> Option<String> {
    let count = group.load.map(|load| load.to_string());
    (group.is_measured && !group.pods.is_empty())
        .then(|| format!("計 {}", count.unwrap_or_else(|| "?".to_owned())))
}

/// The Pods of a group, `3/4 台`, or how many there will be.
fn standing(group: &Group) -> String {
    let all = group.wanted();
    let is_new = |pod: &&Replica| pod.state == State::Planned(Fate::Starts);
    let now = group.pods.len() - group.pods.iter().filter(is_new).count();
    if all == 0 && group.pods.is_empty() {
        "0 台".to_owned()
    } else if group.pods.iter().any(|pod| is_planned(pod.state)) {
        if now == all {
            format!("{all} 台")
        } else {
            format!("{now} → {all} 台")
        }
    } else {
        format!("{}/{all} 台", group.ready())
    }
}

fn is_planned(state: State) -> bool {
    matches!(state, State::Planned(_))
}

/// What is counted for a Pod as a bare number, if it is counted at all.
pub fn number(group: &Group, pod: &Replica) -> Option<String> {
    group.is_measured.then(|| match (pod.load, pod.state) {
        (_, State::Missing | State::Planned(Fate::Starts)) => "–".to_owned(),
        (Some(count), _) => count.to_string(),
        (None, _) => "?".to_owned(),
    })
}

/// The name of a Pod, or its last part when there is no room for more.
pub fn called(pod: &Replica, wide: f32) -> String {
    let fits = pod.name.is_ascii() && pod.name.len() as f32 * 6.4 <= wide;
    if fits { &pod.name } else { &pod.short }.clone()
}

/// Something of the overlay at its place in the picture.
pub fn at(rect: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

/// A round sign at the corner of what a change touches.
pub fn badge(mark: Mark, ink: &Ink) -> Div {
    let color = mark_color(mark, ink);
    div()
        .size_5()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(color)
        .border_2()
        .border_color(ink.paper)
        .child(
            Icon::new(icons::mark(mark))
                .size_3()
                .text_color(if ink.is_dark { ink.paper } else { white() }),
        )
}

/// The sign of a Pod's state. What is under way turns.
pub fn sign(state: State, shot: &Shot) -> Icon {
    let color = state_color(state, &shot.ink);
    let icon = Icon::new(icons::state(state)).size_4().text_color(color);
    if state == State::Starting && !shot.is_still {
        icon.rotate(radians(shot.clock * std::f32::consts::TAU / 1.4))
    } else {
        icon
    }
}

/// A workload in small, with a light for every Pod.
pub fn tile(group: &Group, shot: &Shot, cx: &App) -> Div {
    let ink = &shot.ink;
    let mark = shot.tile_mark(group);
    let edge = match (group.problem(), mark) {
        (Some(_), _) => ink.bad,
        (None, Some(mark)) => mark_color(mark, ink),
        (None, None) => ink.line,
    };
    h_flex()
        .size_full()
        .px_2()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(edge)
        .when(mark == Some(Mark::Adds), |tile| tile.border_dashed())
        .bg(cx.theme().background)
        .child(
            div()
                .flex_shrink_0()
                .size_8()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(ink.fill)
                .child(Icon::new(icons::part(&group.id.name)).size_4()),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap_1()
                .child(
                    // Names differ in their last letters.
                    div()
                        .text_xs()
                        .truncate()
                        .text_ellipsis_start()
                        .child(group.name().to_owned()),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .children(group.pods.iter().take(8).map(|pod| {
                            let light = div().size_1p5().rounded_full();
                            match pod.state {
                                State::Ready => light.bg(ink.good),
                                // Left alone, like everything that is grey.
                                State::Planned(Fate::Keeps) => light.bg(ink.faint),
                                state => light.border_1().border_color(state_color(state, ink)),
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(10.))
                                .whitespace_nowrap()
                                .text_color(ink.faint)
                                .child(if group.role == Role::Stopped && group.pods.is_empty() {
                                    group.role.label().to_owned()
                                } else {
                                    standing(group)
                                }),
                        ),
                ),
        )
}

impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shot = Rc::new(self.shot(cx));
        if self.since.elapsed() < TRAVEL && !shot.is_still {
            window.request_animation_frame();
        }
        self.bubbles
            .retain(|bubble| bubble.since.elapsed() < BUBBLE);
        let labels = flow::labels(&shot, cx);
        let this = cx.entity().downgrade();
        let drawing = {
            let shot = shot.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let mut pen = Pen {
                        window,
                        origin: bounds.origin,
                    };
                    flow::paint(&shot, &mut pen);
                },
            )
            .absolute()
            .size_full()
        };
        // The larger ones first, so that what is in them stays on top.
        let mut keys: Vec<(&Key, Rect)> = shot
            .boxes
            .iter()
            .filter(|(key, _)| !matches!(key, Key::Zone(_)))
            .map(|(key, (rect, _))| (key, *rect))
            .collect();
        keys.sort_by(|(_, a), (_, b)| (b.w * b.h).total_cmp(&(a.w * a.h)));
        let hits: Vec<AnyElement> = keys
            .into_iter()
            .map(|(key, rect)| self.hit(key, rect, &shot, cx))
            .collect();
        let chips = floor::chips(&shot).into_iter();
        let chips: Vec<AnyElement> = chips
            .map(|(pod, rect)| self.chip(pod, rect, &shot, cx))
            .collect();
        // Several can be about one group, whose Pods have no place of their own.
        let mut spots = BTreeMap::<(i32, i32), (Rect, Vec<_>)>::new();
        for (key, pins) in &self.pins {
            if let Some((rect, _)) = shot.place_of(key) {
                let spot = spots.entry((rect.x as i32, rect.y as i32));
                spot.or_insert((rect, Vec::new())).1.extend(pins);
            }
        }
        let pins = spots.into_values().map(|(rect, mut pins)| {
            pins.sort_by_key(|(number, _)| *number);
            pins.dedup();
            at(Rect::new(rect.x - 7., rect.y - 9., 80., 20.))
                .flex()
                .gap_0p5()
                .children(pins.into_iter().take(4).map(|(number, level)| {
                    pin(number, level_color(level, cx))
                        .border_2()
                        .border_color(shot.ink.paper)
                        .text_size(px(10.))
                }))
                .into_any_element()
        });
        let pins: Vec<AnyElement> = pins.collect();
        let bubbles: Vec<AnyElement> = self
            .bubbles
            .iter()
            .filter_map(|bubble| {
                let rect = shot.rect(&bubble.key)?;
                let age = bubble.since.elapsed().as_secs_f32();
                let alpha = (age * 4.).min(1.).min((BUBBLE.as_secs_f32() - age) * 2.);
                let color = event_color(bubble.kind, cx);
                let is_below = matches!(bubble.key, Key::Entry(_));
                // Next to an entry stands what it leads to.
                let wide = if is_below {
                    (rect.w + 60.).min(230.)
                } else {
                    rect.w.max(230.)
                };
                let left = (rect.middle().0 - wide / 2.).clamp(2., shot.width - wide);
                let top = (rect.y - 3.).max(24.) - 60.;
                // Below an entry is nothing, and above it are the clients.
                let spot = if is_below {
                    at(Rect::new(rect.x, rect.bottom() + 4., wide, 60.)).items_start()
                } else {
                    at(Rect::new(left, top, wide, 60.))
                        .items_end()
                        .justify_center()
                };
                Some(
                    spot.flex()
                        .opacity(alpha.max(0.))
                        .child(
                            h_flex()
                                .max_w_full()
                                .items_start()
                                .gap_1p5()
                                .px_2()
                                .py_0p5()
                                .rounded_lg()
                                .border_1()
                                .border_color(color)
                                .bg(cx.theme().popover)
                                .shadow_md()
                                .text_size(px(11.))
                                .line_height(relative(1.3))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .mt_1()
                                        .size_1p5()
                                        .rounded_full()
                                        .bg(color),
                                )
                                .child(div().min_w_0().line_clamp(3).child(bubble.text.clone())),
                        )
                        .into_any_element(),
                )
            })
            .collect();
        let panel = self
            .selected
            .clone()
            .and_then(|key| self.panel(&key, &shot, cx));
        div()
            .id("stage")
            .relative()
            .w_full()
            .h(px(shot.height.max(120.)))
            .overflow_hidden()
            .on_prepaint(move |bounds, window, cx| {
                let width = bounds.size.width.into();
                this.update(cx, |this, cx| {
                    if this.resize(width, this.room) {
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                })
                .ok();
            })
            .child(drawing)
            .children(labels)
            .children(hits)
            .children(chips)
            .children(pins)
            .children(bubbles)
            .children(panel)
            .test_support()
            .with_animation(
                "clock",
                Animation::new(Duration::from_secs(60))
                    .repeat_synced()
                    .with_max_fps(FRAMES),
                |stage, _| stage,
            )
    }
}

impl Stage {
    /// All that the picture says about a thing with colours, marks and numbers.
    fn label(&self, key: &Key, shot: &Shot) -> SharedString {
        let (title, text) = self.about(key, shot);
        let marks = shot.scene.marks.get(key).into_iter().flatten();
        let findings = self.pins.get(key).map_or(0, Vec::len);
        [title, text]
            .into_iter()
            .chain(marks.map(|(mark, _)| mark.label().to_owned()))
            .chain((findings > 0).then(|| format!("注意 {findings} 件")))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .into()
    }

    fn hit(&self, key: &Key, rect: Rect, shot: &Shot, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_ref() == Some(key);
        let color = cx.theme().ring;
        let (chosen, under, pointed) = (key.clone(), key.clone(), key.clone());
        let stage = cx.weak_entity();
        // The picture goes on under a mouse that rests, and so do the words.
        let now = move |cx: &App| {
            let stage = stage.upgrade()?;
            let stage = stage.read(cx);
            Some(stage.label(&under, &stage.shot(cx)))
        };
        at(rect)
            .id(ElementId::Name(format!("{key:?}").into()))
            .rounded_lg()
            // A Pod lies on its group, and only what is on top is meant.
            .block_mouse_except_scroll()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|hit| hit.border_2().border_color(color))
            .role(gpui_kit::Role::Button)
            .aria_label(self.label(key, shot))
            .when(selected, |hit| hit.border_2().border_color(color))
            .hover(|hit| hit.border_1().border_color(color))
            .tooltip(move |window, cx| {
                let now = now.clone();
                Tooltip::element(move |_, cx| div().children(now(cx))).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(chosen.clone()), cx)))
            .on_hover(cx.listener(move |this, is_over, _, cx| this.hover(&pointed, *is_over, cx)))
            .test_support()
            .into_any_element()
    }

    /// A Pod on the floor. With the keyboard, one gets to it above.
    fn chip(&self, pod: String, rect: Rect, shot: &Shot, cx: &mut Context<Self>) -> AnyElement {
        let key = Key::Pod(pod);
        let label = self.label(&key, shot);
        let (chosen, pointed) = (key.clone(), key.clone());
        at(rect)
            .id(ElementId::Name(format!("on the floor {key:?}").into()))
            .rounded_sm()
            .block_mouse_except_scroll()
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(chosen.clone()), cx)))
            .on_hover(cx.listener(move |this, is_over, _, cx| this.hover(&pointed, *is_over, cx)))
            .into_any_element()
    }

    /// The name of a thing, and how it is.
    fn about(&self, key: &Key, shot: &Shot) -> (String, String) {
        let scene = &shot.scene;
        let (title, text) = match key {
            Key::Clients => {
                let count = shot.counted_all().map(|count| shot.told(count));
                ("接続元".to_owned(), count.unwrap_or_default())
            }
            Key::Entry(id) => {
                let text = shot.entry(id).map(|entry| {
                    let ports: Vec<String> = entry.ports.iter().map(ToString::to_string).collect();
                    format!("{}:{}", id.kind, ports.join(","))
                });
                (id.name.clone(), text.unwrap_or_default())
            }
            Key::Group(id) => {
                let text = shot.group(id).map(|group| {
                    let mut text = format!("{} {}", group.role.label(), standing(group));
                    if group.is_measured {
                        text += &format!(" {}", shot.told(group.load));
                    }
                    text
                });
                (id.name.clone(), text.unwrap_or_default())
            }
            Key::Pod(name) => {
                let text = shot.pod(name).map(|(group, pod)| {
                    let mut text = pod.state.label().to_owned();
                    if pod.is_old {
                        text += "（前の版）";
                    }
                    if group.is_measured && !(pod.state.is_coming() && pod.load.is_none()) {
                        text += &format!(" {}", shot.told(pod.load));
                    }
                    text
                });
                (name.clone(), text.unwrap_or_default())
            }
            Key::Node(name) => {
                let mut nodes = scene.nodes.known().into_iter().flatten();
                let text = nodes.find(|node| node.node == *name).map(|node| {
                    let ready = if node.ready {
                        ""
                    } else {
                        "（Ready ではない）"
                    };
                    format!("ノード{ready} {}", floor::holds(scene, node))
                });
                (name.clone(), text.unwrap_or_default())
            }
            Key::Zone(name) => (name.clone(), "ゾーン".to_owned()),
        };
        let is_guess = self.is_expected && !text.is_empty() && !matches!(key, Key::Zone(_));
        (
            title,
            if is_guess {
                format!("{text}（予想）")
            } else {
                text
            },
        )
    }

    /// Everything known about one thing, beside the picture.
    fn panel(&self, key: &Key, shot: &Shot, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ink = shot.ink;
        let (title, text) = self.about(key, shot);
        let scene = &self.scene;
        let mut facts: Vec<(SharedString, String)> = Vec::new();
        let measure = scene.map.measure.clone();
        let count = |is_measured: bool, count: Option<u64>| {
            let measure = measure.clone().filter(|_| is_measured)?;
            let count = count.map_or_else(|| "不明".to_owned(), |count| count.to_string());
            Some((SharedString::from(measure), count))
        };
        let mut problem = None;
        match key {
            Key::Clients => {
                facts.extend(scene.map.entries.iter().map(|entry| {
                    let key = Key::Entry(entry.id.clone());
                    ("入口".into(), self.about(&key, shot).0)
                }));
                facts.extend(self::counted(scene).filter_map(|group| {
                    let (measure, count) = count(true, group.load)?;
                    Some((measure, format!("{} に {count}", group.name())))
                }));
            }
            Key::Entry(id) => {
                let entry = shot.entry(id)?;
                let goes: Vec<&str> = shot
                    .targets(entry)
                    .into_iter()
                    .map(|(group, _)| group.name())
                    .collect();
                facts.push((
                    "行き先".into(),
                    if goes.is_empty() {
                        "ありません".to_owned()
                    } else {
                        goes.join(", ")
                    },
                ));
                let left = scene.turns.iter().filter(|(from, _)| from == id);
                let left: Vec<&str> = left.map(|(_, group)| group.name.as_str()).collect();
                if !left.is_empty() {
                    facts.push(("変更前の行き先".into(), left.join(", ")));
                }
                facts.extend(entry.hosts.iter().map(|host| ("名前".into(), host.clone())));
                facts.extend(
                    entry
                        .addresses
                        .iter()
                        .map(|address| ("外部 IP".into(), address.to_string())),
                );
            }
            Key::Group(id) => {
                let group = shot.group(id)?;
                facts.push(("種類".into(), id.kind.clone()));
                facts.push(("版".into(), group.tag.clone()));
                facts.push(("台数".into(), standing(group)));
                facts.extend(count(group.is_measured, group.load));
                let restarts: u64 = group.pods.iter().map(|pod| pod.restarts).sum();
                if restarts > 0 {
                    facts.push(("再起動".into(), format!("{restarts} 回")));
                }
                let nodes: BTreeSet<&str> = group
                    .pods
                    .iter()
                    .filter_map(|pod| pod.node.as_deref())
                    .collect();
                if !nodes.is_empty() {
                    let nodes: Vec<&str> = nodes.into_iter().collect();
                    facts.push(("ノード".into(), nodes.join(", ")));
                }
                problem = group.problem().map(str::to_owned);
            }
            Key::Pod(name) => {
                let (group, pod) = shot.pod(name)?;
                facts.push(("ワークロード".into(), group.id.to_string()));
                facts.push((
                    "版".into(),
                    if pod.is_old {
                        format!("{}（前の版）", pod.tag)
                    } else {
                        pod.tag.clone()
                    },
                ));
                facts.extend(count(group.is_measured, pod.load));
                facts.push((
                    "ノード".into(),
                    pod.node
                        .clone()
                        .unwrap_or_else(|| "まだ決まっていません".to_owned()),
                ));
                if pod.restarts > 0 {
                    facts.push(("再起動".into(), format!("{} 回", pod.restarts)));
                }
                if let Some(addresses) = &pod.addresses {
                    let list: Vec<String> = addresses.iter().map(ToString::to_string).collect();
                    facts.push((
                        "外部 IP".into(),
                        if list.is_empty() {
                            "まだありません".to_owned()
                        } else {
                            list.join(", ")
                        },
                    ));
                }
                problem = pod.problem.clone();
            }
            Key::Node(name) => {
                let node = scene
                    .nodes
                    .known()?
                    .iter()
                    .find(|node| node.node == *name)?;
                let or_unknown =
                    |text: &Option<String>| text.clone().unwrap_or_else(|| "不明".to_owned());
                facts.push(("プール".into(), or_unknown(&node.pool)));
                facts.push(("ゾーン".into(), or_unknown(&node.zone)));
                facts.push((
                    "状態".into(),
                    if node.ready {
                        "Ready"
                    } else {
                        "Ready ではない"
                    }
                    .to_owned(),
                ));
                facts.push(("Pod".into(), floor::holds(scene, node)));
            }
            Key::Zone(_) => return None,
        }
        let names = |keys: Vec<&Key>| -> Option<String> {
            let names: Vec<String> = keys
                .into_iter()
                .map(|key| self.about(key, shot).0)
                .collect();
            (!names.is_empty()).then(|| names.join(", "))
        };
        let links = &scene.links;
        let calls = links.iter().filter(|(from, _)| from == key);
        let called = links.iter().filter(|(_, to)| to == key);
        facts.extend(
            names(calls.map(|(_, to)| to).collect()).map(|names| ("呼び出す先".into(), names)),
        );
        facts.extend(
            names(called.map(|(from, _)| from).collect()).map(|names| ("呼び出す側".into(), names)),
        );
        let marks = scene.marks.get(key).cloned().unwrap_or_default();
        let rows = self.review.iter().flat_map(|review| &review.changes);
        let fields: Vec<_> = rows
            .filter(|row| marks.iter().any(|(_, target)| *target == row.target))
            .flat_map(|row| &row.fields)
            .take(12)
            .cloned()
            .collect();
        let findings: Vec<(usize, Level, String)> = self
            .pins
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|(number, level)| {
                let finding = self.review.as_ref()?.findings.get(number - 1)?;
                Some((*number, *level, finding.title.clone()))
            })
            .collect();
        let theme = cx.theme();
        // On the side where it covers less of what it is about.
        let is_right = shot
            .rect(key)
            .is_some_and(|rect| rect.middle().0 > self.width * 0.6);
        Some(
            v_flex()
                .id("panel")
                .role(gpui_kit::Role::Group)
                .aria_label(title.clone())
                .absolute()
                .top_2()
                .bottom_2()
                .when(is_right, |panel| panel.left_2())
                .when(!is_right, |panel| panel.right_2())
                .w(px(320.))
                .p_3()
                .gap_3()
                .overflow_y_scroll()
                .occlude()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_lg()
                .child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(
                            div()
                                .flex_shrink_0()
                                .p_1p5()
                                .rounded_md()
                                .bg(theme.muted)
                                .child(Icon::new(icons::key(key)).size_5()),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().font_semibold().child(title))
                                .child(muted(text, cx).text_xs()),
                        )
                        .child(
                            Button::new("close-panel")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Close)
                                .accessibility_label("閉じる")
                                .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
                        ),
                )
                .children(problem.map(|problem| {
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(ink.bad.opacity(0.12))
                        .text_xs()
                        .child(problem)
                }))
                .child(
                    v_flex()
                        .gap_1()
                        .children(facts.into_iter().map(|(name, value)| {
                            h_flex()
                                .items_start()
                                .gap_2()
                                .text_xs()
                                .child(muted(name, cx).text_xs().w(px(88.)).flex_shrink_0())
                                .child(mono(value, cx).flex_1().min_w_0())
                        })),
                )
                .when(!marks.is_empty(), |panel| {
                    panel.child(
                        v_flex()
                            .gap_1p5()
                            .children(marks.iter().map(|(mark, target)| {
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        h_flex().child(chip(mark.label(), mark_color(*mark, &ink))),
                                    )
                                    .child(mono(target.clone(), cx).text_color(ink.faint))
                            })),
                    )
                })
                .children(field_rows(&fields, cx))
                .children(findings.into_iter().map(|(number, level, title)| {
                    h_flex()
                        .items_start()
                        .gap_2()
                        .text_xs()
                        .child(chip(
                            format!("{number} {}", level.label()),
                            level_color(level, cx),
                        ))
                        .child(div().min_w_0().child(title))
                }))
                .test_support()
                .with_animation(
                    "panel-in",
                    Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                    |panel, t| panel.opacity(t),
                )
                .into_any_element(),
        )
    }
}

/// The middle of the top edge, for what arrives from above.
pub fn top_of(rect: Rect) -> At {
    At(rect.x + rect.w / 2., rect.y)
}

/// A scene the size of a stamp, to compare several at a glance.
pub fn thumb(scene: &Scene, tints: &Tints, cx: &App) -> impl IntoElement + use<> {
    const WIDE: f32 = 1100.;
    let ink = Ink::of(cx);
    let hue = |group: &Group| tints.of(group.name(), ink.is_dark);
    let frame = flow::brief(scene, WIDE);
    let most = scene.map.most_load().max(1) as f32;
    let is_overlay = !scene.marks.is_empty();
    // A level, or `None` when nobody could count.
    let boxes: Vec<(Rect, Option<f32>, Hsla, Hsla, bool)> = frame
        .boxes
        .iter()
        .filter_map(|(key, rect)| {
            let mark = scene.mark(key);
            let edge = mark.map_or(ink.line, |mark| mark_color(mark, &ink));
            let is_marked = mark.is_some();
            Some(match key {
                Key::Pod(name) => {
                    let (group, pod) = pods(scene).find(|(_, pod)| pod.name == *name)?;
                    let hue = if is_overlay && !is_marked {
                        ink.faint
                    } else {
                        hue(group)
                    };
                    let level = match pod.load {
                        _ if pod.state.is_coming() => Some(0.),
                        // All alike, so that no level is read from it.
                        _ if !group.is_measured => Some(1.),
                        count => count.map(|count| count as f32 / most),
                    };
                    let edge = if is_marked { edge } else { hue };
                    (*rect, level, hue, edge, is_marked)
                }
                Key::Group(id) if !frame.tiles.contains(id) => {
                    (*rect, Some(0.), ink.fill, ink.line, false)
                }
                Key::Entry(_) | Key::Group(_) => (*rect, Some(0.), ink.fill, edge, is_marked),
                _ => return None,
            })
        })
        .collect();
    let crowd: Option<(Rect, Vec<Hsla>)> = frame.boxes.get(&Key::Clients).map(|rect| {
        let total: u64 = counted(scene).filter_map(|group| group.load).sum();
        let dots = counted(scene).flat_map(|group| {
            // As few as show the shares.
            let share = group.load.unwrap_or(0) * total.min(24);
            let count = share.div_ceil(total.max(1)) as usize;
            std::iter::repeat_n(hue(group), count)
        });
        (*rect, dots.collect())
    });
    let ways: Vec<(Rect, Rect, Hsla)> = scene
        .map
        .entries
        .iter()
        .flat_map(|entry| entry.targets.iter().map(move |id| (entry, id)))
        .filter(|(entry, id)| !scene.turns.contains(&(entry.id.clone(), (*id).clone())))
        .filter_map(|(entry, id)| {
            Some((
                *frame.boxes.get(&Key::Entry(entry.id.clone()))?,
                *frame.boxes.get(&Key::Group(id.clone()))?,
                hue(scene.map.group(id)?),
            ))
        })
        .collect();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (wide, high): (f32, f32) = (bounds.size.width.into(), bounds.size.height.into());
            // It may be stretched: the columns matter here, not the shapes.
            let across = wide / WIDE;
            let down = (high / frame.height).min(across * 1.6);
            let top = (high - frame.height * down) / 2.;
            let small = |rect: Rect| {
                Rect::new(
                    rect.x * across,
                    top + rect.y * down,
                    rect.w * across,
                    rect.h * down,
                )
            };
            let mut pen = Pen {
                window,
                origin: bounds.origin,
            };
            for (rect, level, color, edge, is_marked) in &boxes {
                let rect = small(*rect);
                pen.plate(rect, 2., ink.paper);
                if let Some(level) = level {
                    let high = rect.h * level;
                    let filled = Rect::new(rect.x, rect.bottom() - high, rect.w, high);
                    pen.plate(filled, 2., color.opacity(0.6));
                } else {
                    let nobody = pattern_slash(ink.unknown.opacity(0.7), 1.5, 5.);
                    pen.plate(rect, 2., nobody);
                }
                pen.frame(rect, 2., if *is_marked { 2. } else { 1. }, *edge, false);
            }
            if let Some((rect, dots)) = &crowd {
                let rect = small(*rect);
                for (index, color) in dots.iter().enumerate() {
                    let spot = ink::heap(index, dots.len(), rect.h * 0.45);
                    let middle = rect.middle();
                    pen.dot(At(middle.0 + spot.0, middle.1 + spot.1), 1.8, *color);
                }
            }
            for (from, to, color) in &ways {
                let (from, to) = (small(*from), small(*to));
                pen.curve(
                    ink::Curve::level(from.right_middle(), to.left_middle()),
                    2.,
                    *color,
                    None,
                );
            }
        },
    )
    .size_full()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, reason = "test helpers")]
mod tests {
    use core::prelude::v1::test;

    use bicuspid_core::{live::Fetched, map::Place, recording::Recording};

    use super::*;

    const MOVED: &str = include_str!("../../core/tests/recordings/moved.jsonl");

    #[test]
    fn a_bubble_does_not_repeat_the_name_it_stands_next_to() {
        for (event, told) in [
            ("web-6f65df6fbc-cbzl2 が停止を開始", "停止を開始"),
            ("web の台数の指定が 3 から 0 へ", "台数の指定が 3 から 0 へ"),
            ("入口 shop の先が web から api へ", "先が web から api へ"),
            (
                "api-0: イメージを取得できません",
                "イメージを取得できません",
            ),
            (
                "Helm が revision 2 を適用（deployed）",
                "revision 2 を適用（deployed）",
            ),
        ] {
            assert_eq!(brief(event), told);
        }
    }

    /// The recorded cluster with `count` Pods in each lane, on nodes of their
    /// own, and with an entry more for every lane.
    fn scene(count: usize) -> Scene {
        let recording = Recording::parse(MOVED).unwrap();
        let mut scene = Scene::now(&recording.states[0]);
        let Fetched::Known(nodes) = &mut scene.nodes else {
            panic!("the nodes are in the recording")
        };
        for group in &mut scene.map.groups {
            if !scene.front.contains(&group.id) {
                continue;
            }
            let id = ObjectId::new("Ingress", group.name());
            scene.map.entries.push(Entry {
                id,
                targets: [group.id.clone()].into(),
                ..scene.map.entries[0].clone()
            });
            let first = group.pods[0].clone();
            group.pods = (0..count)
                .map(|index| {
                    let mut pod = first.clone();
                    pod.name = format!("{}-{index}", group.name());
                    // Every fourth one waits for its node, and some share one.
                    pod.node = (index % 4 != 3).then(|| match index % 5 {
                        4 => "node-shared".to_owned(),
                        _ => format!("node-{}", pod.name),
                    });
                    if let Some(node) = &pod.node
                        && nodes.iter().all(|one| one.node != *node)
                    {
                        nodes.push(Place {
                            node: node.clone(),
                            pool: None,
                            zone: Some(format!("zone-{}", index % 3)),
                            ready: true,
                            pods: vec![(pod.name.clone(), group.id.clone())],
                            free: false,
                            schedulable: true,
                        });
                    }
                    pod
                })
                .collect();
        }
        scene
    }

    fn meet(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    #[test]
    fn everything_has_a_place_of_its_own() {
        for count in [0, 1, 2, 5, 12, 40] {
            let scene = scene(count);
            // The narrowest window and a wide one, a low one and a high one.
            for (width, room) in [(780., 300.), (1100., 560.), (1340., 700.), (2200., 1200.)] {
                let frame = flow::arrange(&scene, width, room, 0);
                let case = format!("{count} Pods in {width}x{room}");
                // Whatever a change can mark, so that no mark gets lost. The
                // Pods of a tile are lights in it.
                let groups = scene.map.groups.iter().map(|group| &group.id);
                let entries = scene.map.entries.iter().map(|entry| &entry.id);
                let names = pods(&scene)
                    .filter(|(group, _)| !frame.tiles.contains(&group.id))
                    .map(|(_, pod)| Key::Pod(pod.name.clone()))
                    .chain(groups.map(|id| Key::Group(id.clone())))
                    .chain(entries.map(|id| Key::Entry(id.clone())))
                    .chain([Key::Clients]);
                for key in names {
                    assert!(frame.boxes.contains_key(&key), "{case}: no {key:?}");
                }
                for id in &scene.front {
                    assert!(!frame.tiles.contains(id), "{case}: {id} is at issue");
                }
                for (key, rect) in &frame.boxes {
                    assert!(
                        rect.x >= 0.
                            && rect.right() <= width + 0.5
                            && rect.y >= 0.
                            && rect.bottom() <= frame.height + 0.5,
                        "{case}: {key:?} is outside: {rect:?}"
                    );
                }
                let kinds: [fn(&Key) -> bool; 3] = [
                    |key| matches!(key, Key::Pod(_) | Key::Entry(_) | Key::Clients),
                    |key| matches!(key, Key::Group(_) | Key::Entry(_) | Key::Clients),
                    |key| matches!(key, Key::Group(_) | Key::Zone(_)),
                ];
                for is_kind in kinds {
                    let things: Vec<_> =
                        frame.boxes.iter().filter(|(key, _)| is_kind(key)).collect();
                    for (index, (key, rect)) in things.iter().enumerate() {
                        for (other, second) in &things[index + 1..] {
                            assert!(!meet(**rect, **second), "{case}: {key:?} covers {other:?}");
                        }
                    }
                }
            }
        }
    }

    /// Where the loosest arrangement is too high, a denser one is taken.
    #[test]
    fn the_picture_keeps_to_its_room() {
        let scene = scene(5);
        let of = |room| flow::arrange(&scene, 1100., room, 0);
        let loose = of(2000.);
        assert_eq!(loose.fit, 0);
        // Less than it needs without the air between the groups.
        let room = loose.height - 221.;
        let dense = of(room);
        assert!(dense.fit > 0 && dense.height <= room, "{}", dense.height);
        // And what is dense stays so, so that nothing jumps in a recording.
        assert_eq!(
            flow::arrange(&scene, 1100., 2000., dense.fit).fit,
            dense.fit
        );
    }

    /// Many groups that nothing connects take the free columns as well.
    #[test]
    fn many_groups_stand_side_by_side() {
        let mut scene = scene(1);
        let front = scene.front.first().unwrap();
        let first = scene.map.group(front).unwrap().clone();
        for index in 0..28 {
            let mut group = first.clone();
            group.id.name = format!("web-{index:02}");
            group.pods[0].name = format!("web-{index:02}-0");
            scene.map.groups.push(group);
        }
        let frame = flow::arrange(&scene, 1100., 560., 0);
        let mut columns = BTreeMap::<i32, usize>::new();
        for (key, rect) in &frame.boxes {
            if matches!(key, Key::Group(_)) {
                *columns.entry(rect.x as i32).or_default() += 1;
            }
        }
        assert_eq!(columns.values().sum::<usize>(), scene.map.groups.len());
        // What nothing outside calls keeps the last column.
        assert!(columns.values().all(|count| *count <= 15), "{columns:?}");
    }

    /// One reads the picture from the left to the right.
    #[test]
    fn who_calls_stands_before_what_is_called() {
        let scene = scene(2);
        let ids: Vec<ObjectId> = scene
            .map
            .groups
            .iter()
            .map(|group| group.id.clone())
            .collect();
        let group = |index: usize| Key::Group(ids[index].clone());
        let place = |links: &[(usize, usize)]| {
            let mut scene = scene.clone();
            scene.links = links.iter().map(|(a, b)| (group(*a), group(*b))).collect();
            let frame = flow::arrange(&scene, 1340., 700., 0);
            move |index: usize| frame.boxes[&group(index)].x
        };
        let x = place(&[(0, 1), (1, 2)]);
        assert!(x(0) < x(1) && x(1) < x(2));
        // Two that call each other have no order, but a place all the same.
        let x = place(&[(0, 1), (1, 0), (1, 2)]);
        assert!(x(0) < x(2) && x(1) < x(2));
    }

    #[test]
    fn a_finding_about_every_pod_points_at_the_group() {
        let scene = scene(5);
        let is_front = |group: &&Group| scene.front.contains(&group.id);
        let first = scene.map.groups.iter().find(is_front).unwrap();
        let keys: Vec<Key> = first
            .pods
            .iter()
            .map(|pod| Key::Pod(pod.name.clone()))
            .collect();
        assert_eq!(fewer(&scene, keys.clone()), [Key::Group(first.id.clone())]);
        assert_eq!(fewer(&scene, keys[..2].to_vec()), keys[..2]);
    }

    fn picture(moment: i128, scene: Scene) -> Picture {
        Picture {
            about: (1, 0),
            moment,
            scene,
            tints: Tints::default(),
            is_overlay: false,
            is_expected: false,
            review: None,
            events: Vec::new(),
        }
    }

    /// A tile has a light for each Pod, which is too small to tell of a change.
    #[gpui_kit::test]
    fn a_change_to_a_pod_shows_on_its_tile(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let mut scene = scene(1);
        let front = scene.front.clone();
        let groups = &scene.map.groups;
        let group = groups.iter().find(|group| !front.contains(&group.id));
        let group = group.unwrap().clone();
        let key = Key::Pod(group.pods[0].name.clone());
        scene.marks = [(key.clone(), vec![(Mark::Changes, String::new())])].into();
        let mut stage = Stage::new();
        stage.room = 200.;
        stage.show(Picture {
            is_overlay: true,
            ..picture(0, scene)
        });
        assert!(stage.to.tiles.contains(&group.id));
        let shot = cx.update(|cx| stage.shot(cx));
        assert_eq!(shot.tile_mark(&group), Some(Mark::Changes));
        assert!(shot.alpha(&key) > 0.99, "{}", shot.alpha(&key));
    }

    /// Only another width moves everything at once.
    #[test]
    fn what_moves_goes_on_when_the_text_above_grows() {
        let recording = Recording::parse(MOVED).unwrap();
        let mut stage = Stage::new();
        for moment in [3, 6] {
            stage.show(picture(
                moment as i128,
                Scene::now(&recording.states[moment]),
            ));
        }
        assert!(stage.set_room(stage.room - 30.));
        assert_ne!(stage.shown().counts, stage.settled().counts);
        assert!(stage.resize(stage.width - 30., stage.room));
        assert_eq!(stage.shown().counts, stage.settled().counts);
    }

    #[test]
    fn a_pod_that_goes_away_under_the_mouse_hides_no_selection() {
        let mut stage = Stage::new();
        stage.show(picture(0, scene(5)));
        let id = stage.scene.front.first().unwrap().clone();
        let last = |stage: &Stage| stage.scene.map.group(&id).unwrap().pods[4].name.clone();
        stage.selected = Some(Key::Group(id.clone()));
        stage.hovered = Some(Key::Pod(last(&stage)));
        assert_eq!(stage.lit().len(), 1);
        stage.show(picture(1, scene(4)));
        assert_eq!(stage.lit().len(), 4);
        // An entry has no Pods to light up.
        stage.hovered = Some(Key::Clients);
        assert_eq!(stage.lit().len(), 4);
    }

    #[gpui_kit::test]
    fn a_finding_without_a_place_says_so(cx: &mut TestAppContext) {
        let stage = cx.new(|_| Stage::new());
        stage.update(cx, |stage, cx| {
            stage.pins = [(Key::Clients, vec![(1, Level::Caution)])].into();
            assert!(stage.point_at(0, cx));
            assert_eq!(stage.selected, Some(Key::Clients));
            assert!(!stage.point_at(1, cx));
            assert_eq!(stage.selected, None);
        });
    }

    /// Nobody vanishes at once with the last Pod of a lane.
    #[gpui_kit::test]
    fn clients_leave_a_lane_one_after_the_other(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let recording = include_str!("../../core/tests/recordings/switch.jsonl");
        let recording = Recording::parse(recording).unwrap();
        let scenes: Vec<Scene> = recording.states.iter().map(Scene::now).collect();
        let blue = ObjectId::new("Deployment", "shop-web-blue");
        let is_empty = |scene: &Scene| scene.map.group(&blue).unwrap().pods.is_empty();
        let gone = scenes.iter().position(is_empty).unwrap();
        let mut stage = Stage::new();
        for (moment, scene) in scenes.into_iter().enumerate().take(gone + 1) {
            stage.since -= TRAVEL;
            stage.show(picture(moment as i128, scene));
        }
        let total = |stage: &Stage| cx.update(|cx| stage.shot(cx).total());
        let Amount::Known(before) = total(&stage) else {
            panic!("{:?}", total(&stage))
        };
        stage.since -= TRAVEL;
        let Amount::Known(after) = total(&stage) else {
            panic!("{:?}", total(&stage))
        };
        assert!(before > after + 20., "{before} {after}");
    }

    /// The picture may move on its own, but only between what was counted.
    #[test]
    fn what_moves_ends_at_what_was_counted() {
        let recording = Recording::parse(MOVED).unwrap();
        let picture =
            |moment: usize| picture(moment as i128, Scene::now(&recording.states[moment]));
        let mut stage = Stage::new();
        stage.show(picture(3));
        stage.show(picture(6));
        assert!(!stage.moves.is_empty());
        let before = stage.shown().counts.values().sum::<f32>();
        stage.since -= TRAVEL;
        let after: BTreeMap<String, f32> = stage.shown().counts;
        assert_eq!(after, stage.settled().counts);
        assert!(before > 0.);
        // Another recording is no next moment of this one.
        stage.show(Picture {
            about: (2, 0),
            ..picture(0)
        });
        assert!(stage.moves.is_empty());
        assert_eq!(stage.shown().counts, stage.settled().counts);
    }
}
