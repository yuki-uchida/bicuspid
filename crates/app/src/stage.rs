//! The moving picture of the relays and what is around them. One scene, drawn
//! in several ways; whatever changes between two scenes moves to its new place.

mod flow;
pub mod ink;
mod place;
mod solid;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use cutover_core::{
    assess::{Fate, Level},
    map::{Group, Map, Relay, Role, Service, State},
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
    draw::{chip, event_color, field_rows, level_color, mono, muted, pin, short},
    icons,
};
use ink::{At, Ink, Pen, Rect};

/// The ways to draw a scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    /// From the clients through the address to the relays.
    #[default]
    Flow,
    /// Zones, their nodes, and what runs on them.
    Place,
    /// The same as `Place`, seen from above at an angle.
    Solid,
    List,
}

impl Look {
    pub const ALL: [Self; 4] = [Self::Flow, Self::Place, Self::Solid, Self::List];

    pub fn label(self) -> &'static str {
        match self {
            Self::Flow => "流れ",
            Self::Place => "配置",
            Self::Solid => "立体",
            Self::List => "一覧",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Flow => IconName::Waypoints,
            Self::Place => IconName::MapPinned,
            Self::Solid => IconName::Cuboid,
            Self::List => IconName::List,
        }
    }

    fn arrange(self, scene: &Scene, width: f32) -> Frame {
        match self {
            Self::Flow | Self::List => flow::arrange(scene, width),
            Self::Place => place::arrange(scene, width),
            Self::Solid => solid::arrange(scene, width),
        }
    }
}

/// Where everything is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub boxes: BTreeMap<Key, Rect>,
    pub height: f32,
}

/// What the stage is about to show.
pub struct Picture {
    /// Things keep their identity as long as this stays the same.
    pub about: (u64, i128),
    /// Another one of the same `about` is the next moment.
    pub moment: i128,
    pub scene: Scene,
    /// Greys out what a change leaves alone.
    pub is_overlay: bool,
    /// Cutover expects this, and nobody has seen it.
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
    from: String,
    to: String,
    dots: usize,
}

pub struct Stage {
    look: Look,
    about: Option<(u64, i128)>,
    moment: i128,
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
    selected: Option<Key>,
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
    /// Sessions by relay, on their way from the last count to this one.
    counts: BTreeMap<String, f32>,
    pub height: f32,
    pub ink: Ink,
    /// Seconds, for what never stands still.
    pub clock: f32,
    pub is_still: bool,
    pub is_overlay: bool,
    moves: Vec<(String, String, usize)>,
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

fn relays(scene: &Scene) -> impl Iterator<Item = (&Group, &Relay)> {
    scene
        .map
        .groups
        .iter()
        .flat_map(|group| group.relays.iter().map(move |relay| (group, relay)))
}

impl Shot {
    pub fn rect(&self, key: &Key) -> Option<Rect> {
        Some(self.boxes.get(key)?.0)
    }

    pub fn relay(&self, name: &str) -> Option<(&Group, &Relay)> {
        [&self.scene, &self.old]
            .into_iter()
            .find_map(|scene| relays(scene).find(|(_, relay)| relay.name == name))
    }

    pub fn group(&self, name: &str) -> Option<&Group> {
        [&self.scene, &self.old]
            .into_iter()
            .find_map(|scene| scene.map.groups.iter().find(|group| group.name == name))
    }

    pub fn part(&self, name: &str) -> Option<&Service> {
        [&self.scene, &self.old]
            .into_iter()
            .find_map(|scene| scene.parts.iter().find(|part| part.name == name))
    }

    /// `None` when nobody could count.
    pub fn count(&self, relay: &str) -> Option<f32> {
        let (_, known) = self.relay(relay)?;
        if self.scene.map.groups.iter().any(|group| {
            group
                .relays
                .iter()
                .any(|relay| relay.name == known.name && relay.sessions.is_none())
        }) {
            return None;
        }
        self.counts.get(relay).copied()
    }

    /// The sessions of a group in the present scene, or `None`.
    pub fn group_count(&self, group: &str) -> Option<f32> {
        let named = self.scene.map.groups.iter().find(|one| one.name == group)?;
        // Those on their way out still count until they are gone.
        let gone: f32 = self
            .old
            .map
            .groups
            .iter()
            .filter(|one| one.name == group)
            .flat_map(|one| &one.relays)
            .filter(|relay| named.relays.iter().all(|now| now.name != relay.name))
            .filter_map(|relay| self.counts.get(&relay.name))
            .sum();
        named
            .relays
            .iter()
            .map(|relay| self.count(&relay.name))
            .sum::<Option<f32>>()
            .map(|sum| sum + gone)
    }

    pub fn total(&self) -> Option<f32> {
        self.scene
            .map
            .groups
            .iter()
            .map(|group| self.group_count(&group.name))
            .sum()
    }

    /// All sessions somebody counted, which is what widths are compared with.
    /// Some relays may be missing from it, so it is never written as a total.
    pub fn scale(&self) -> f32 {
        self.counts.values().sum::<f32>().max(1.)
    }

    /// So many relays that a name and a line for each would hide each other.
    pub fn is_crowded(&self) -> bool {
        relays(&self.scene).count() > 8
    }

    /// The sessions as they were counted. What is drawn may still be on its way
    /// there, but a number that nobody counted is never written.
    pub fn counted(&self, group: &str) -> Option<u64> {
        self.scene
            .map
            .groups
            .iter()
            .find(|one| one.name == group)?
            .sessions
    }

    pub fn counted_all(&self) -> Option<u64> {
        self.scene
            .map
            .groups
            .iter()
            .map(|group| group.sessions)
            .sum()
    }

    /// The fullest relay, before and after, so that levels can be compared.
    pub fn most(&self) -> f32 {
        self.scene
            .map
            .most_sessions()
            .max(self.old.map.most_sessions())
            .max(1) as f32
    }

    /// How visible a thing is: less when it comes or goes, or is not at issue.
    pub fn alpha(&self, key: &Key) -> f32 {
        let shown = self.boxes.get(key).map_or(0., |(_, alpha)| *alpha);
        shown * if self.is_aside(key) { 0.45 } else { 1. }
    }

    pub fn is_aside(&self, key: &Key) -> bool {
        self.is_overlay
            && self.scene.mark(key).is_none()
            && match key {
                // New clients begin to go there, though nothing in it changes.
                Key::Group(name) => !self.group(name).is_some_and(|group| {
                    self.scene.turns_from.is_some() && group.role == Role::Serving
                        || group.relays.iter().any(|relay| self.is_marked(relay))
                }),
                Key::Clients | Key::Zone(_) => false,
                Key::Node(name) => {
                    let mut relays = relays(&self.scene);
                    let mut parts = place::parts_on(&self.scene, name);
                    !relays.any(|(_, relay)| {
                        relay.node.as_ref() == Some(name) && self.is_marked(relay)
                    }) && !parts
                        .any(|part| self.scene.mark(&Key::Part(part.name.clone())).is_some())
                }
                _ => true,
            }
    }

    fn is_marked(&self, relay: &Relay) -> bool {
        self.scene.mark(&Key::Relay(relay.name.clone())).is_some()
    }

    /// The colour of a group, or grey when it is not at issue.
    pub fn tint(&self, key: &Key, group: &str) -> Hsla {
        let color = self.ink.group(group);
        if self.is_aside(key) {
            self.ink.mix(color, self.ink.faint, 0.75)
        } else {
            color
        }
    }

    /// The groups new clients go to, and whether any relay there takes them.
    pub fn targets(&self) -> Vec<(&Group, bool)> {
        self.scene
            .map
            .groups
            .iter()
            .filter(|group| self.scene.turns_from.as_ref() != Some(&group.name))
            .filter(|group| {
                group.role == Role::Serving
                    || self
                        .scene
                        .map
                        .shared
                        .as_ref()
                        .is_some_and(|shared| shared.target.as_ref() == Some(&group.name))
            })
            .map(|group| (group, group.relays.iter().any(|relay| takes(relay.state))))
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
    pub fn travellers(&self) -> Vec<(&str, &str, f32)> {
        self.moves
            .iter()
            .flat_map(|(from, to, dots)| {
                (0..*dots).filter_map(move |index| {
                    // One after the other, and all of them in time.
                    let start = index as f32 / *dots as f32 * 0.55;
                    let t = (self.travel - start) / 0.45;
                    (0. ..1.)
                        .contains(&t)
                        .then_some((from.as_str(), to.as_str(), ease(t)))
                })
            })
            .collect()
    }
}

/// Whether a relay takes new clients.
pub fn takes(state: State) -> bool {
    matches!(state, State::Ready | State::Planned(Fate::Keeps))
}

pub fn state_color(state: State, ink: &Ink) -> Hsla {
    match state {
        State::Ready | State::Planned(Fate::Keeps) => ink.good,
        State::Starting | State::Missing => ink.info,
        State::Planned(Fate::Starts) => ink.good,
        State::Draining | State::Planned(Fate::Restarts) => ink.warn,
        State::Problem | State::Planned(Fate::Drains) => ink.bad,
    }
}

pub fn mark_color(mark: Mark, ink: &Ink) -> Hsla {
    match mark {
        Mark::Adds => ink.good,
        Mark::Removes => ink.bad,
        Mark::Restarts => ink.warn,
        Mark::Redirects | Mark::Changes => ink.info,
        Mark::Unexplained => ink.unknown,
    }
}

impl Stage {
    pub fn new(look: Look) -> Self {
        let nothing = Rc::new(Scene {
            map: Map {
                shared: None,
                groups: Vec::new(),
            },
            parts: Vec::new(),
            links: BTreeSet::new(),
            nodes: cutover_core::live::Fetched::Known(Vec::new()),
            marks: BTreeMap::new(),
            elsewhere: Vec::new(),
            turns_from: None,
        });
        let now = Instant::now();
        Self {
            look,
            about: None,
            moment: 0,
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
            selected: None,
            opened: now,
        }
    }

    pub fn shows(&self, about: (u64, i128), moment: i128) -> bool {
        self.about == Some(about) && self.moment == moment
    }

    pub fn set_look(&mut self, look: Look) {
        if self.look != look {
            self.from = self.shown();
            self.look = look;
            self.old = self.scene.clone();
            self.moves.clear();
            self.since = Instant::now();
            self.arrange();
        }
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
        }
        self.since = if is_next { now } else { now - TRAVEL };
        self.arrange();
        if self
            .selected
            .as_ref()
            .is_some_and(|key| !self.to.boxes.contains_key(key))
        {
            self.selected = None;
        }
    }

    fn arrange(&mut self) {
        self.to = self.look.arrange(&self.scene, self.width);
    }

    fn resize(&mut self, width: f32) -> bool {
        // A scroll bar that comes and goes is no reason to move everything.
        if (self.width - width).abs() < 1. || width < 200. {
            return false;
        }
        self.width = width;
        self.since = Instant::now() - TRAVEL;
        self.arrange();
        true
    }

    /// What is on the screen right now.
    fn shown(&self) -> Shown {
        let t = ease(self.since.elapsed().as_secs_f32() / MOVE.as_secs_f32());
        let travel = ease(self.since.elapsed().as_secs_f32() / TRAVEL.as_secs_f32());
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
        let mut counts: BTreeMap<String, f32> = relays(&self.scene)
            .filter_map(|(_, relay)| {
                let to = relay.sessions? as f32;
                let from = self.from.counts.get(&relay.name).copied().unwrap_or(to);
                Some((relay.name.clone(), from + (to - from) * travel))
            })
            .collect();
        for (relay, from) in &self.from.counts {
            if travel < 1. && !counts.contains_key(relay) {
                counts.insert(relay.clone(), from * (1. - travel));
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
            counts: relays(&self.scene)
                .filter_map(|(_, relay)| Some((relay.name.clone(), relay.sessions? as f32)))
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
            height: shown.height,
            ink: Ink::of(cx),
            clock: self.opened.elapsed().as_secs_f32(),
            is_still: cx.reduce_motion(),
            is_overlay: self.is_overlay,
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
}

/// A finding about every relay of a large group is about the group.
fn fewer(scene: &Scene, keys: Vec<Key>) -> Vec<Key> {
    let mut keys = keys;
    for group in &scene.map.groups {
        let all: Vec<Key> = group
            .relays
            .iter()
            .map(|relay| Key::Relay(relay.name.clone()))
            .collect();
        if all.len() > 3 && all.iter().all(|key| keys.contains(key)) {
            keys.retain(|key| !all.contains(key));
            keys.push(Key::Group(group.name.clone()));
        }
    }
    keys
}

/// Where to tell of an event: at the address if that is what it is about, or
/// else at the smallest things it names.
fn spots(keys: Vec<Key>) -> Vec<Key> {
    let some = |is: fn(&Key) -> bool| -> Option<Vec<Key>> {
        let some: Vec<Key> = keys.iter().filter(|key| is(key)).cloned().collect();
        (!some.is_empty()).then_some(some)
    };
    some(|key| *key == Key::Address)
        .or_else(|| some(|key| matches!(key, Key::Relay(_) | Key::Part(_))))
        .unwrap_or(keys)
}

/// What a bubble next to the thing itself still has to say.
fn brief(text: &str) -> String {
    for cut in [" が ", " の", " を", ": "] {
        if let Some((name, rest)) = text.split_once(cut)
            && name.is_ascii()
        {
            return match cut {
                " の" => rest.to_owned(),
                " を" => rest.to_owned(),
                _ => rest.trim_start().to_owned(),
            };
        }
    }
    text.to_owned()
}

/// Which groups gained clients that other groups are losing.
fn moves(before: &Scene, after: &Scene) -> Vec<Move> {
    let count = |scene: &Scene, name: &str| -> Option<u64> {
        scene
            .map
            .groups
            .iter()
            .find(|group| group.name == name)?
            .sessions
    };
    let mut moves = Vec::new();
    for to in &after.map.groups {
        let (Some(was), Some(now)) = (count(before, &to.name), to.sessions) else {
            continue;
        };
        if now <= was {
            continue;
        }
        // Clients also come from outside, so somebody has to be leaving.
        let from = before.map.groups.iter().find(|from| {
            from.name != to.name
                && from.sessions > Some(0)
                && (count(after, &from.name) < from.sessions
                    || after.map.groups.iter().any(|group| {
                        group.name == from.name
                            && group
                                .relays
                                .iter()
                                .any(|relay| relay.state == State::Draining)
                    }))
        });
        if let Some(from) = from {
            moves.push(Move {
                from: from.name.clone(),
                to: to.name.clone(),
                dots: (now - was).min(48) as usize,
            });
        }
    }
    moves
}

pub fn sessions(count: Option<u64>) -> String {
    count.map_or_else(
        || "セッション数は不明".to_owned(),
        |count| format!("{count} セッション"),
    )
}

/// The clients of a relay as a bare number.
pub fn number(relay: &Relay) -> String {
    match (relay.sessions, relay.state) {
        (_, State::Missing | State::Planned(Fate::Starts)) => "–".to_owned(),
        (Some(count), _) => count.to_string(),
        (None, _) => "?".to_owned(),
    }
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

/// The sign of a relay's state. What is under way turns.
pub fn sign(state: State, shot: &Shot) -> Icon {
    let color = state_color(state, &shot.ink);
    let icon = Icon::new(icons::state(state)).size_4().text_color(color);
    if state == State::Starting && !shot.is_still {
        icon.rotate(radians(shot.clock * std::f32::consts::TAU / 1.4))
    } else {
        icon
    }
}

/// A workload that is no relay, as a tile with a light for every Pod.
pub fn tile(service: &Service, shot: &Shot, cx: &App) -> Div {
    let ink = &shot.ink;
    let key = Key::Part(service.name.clone());
    let mark = shot.scene.mark(&key);
    let edge = match (&service.problem, mark) {
        (Some(_), _) => ink.bad,
        (None, Some(mark)) => mark_color(mark, ink),
        (None, None) => ink.line,
    };
    let lights = service.wanted.min(8);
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
                .child(Icon::new(icons::part(&service.name)).size_4()),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap_1()
                .child(div().text_xs().truncate().child(service.name.clone()))
                .child(
                    h_flex()
                        .gap_1()
                        .children((0..lights).map(|index| {
                            let light = div().size_1p5().rounded_full();
                            if index < service.ready {
                                light.bg(ink.good)
                            } else {
                                light.border_1().border_color(if service.problem.is_some() {
                                    ink.bad
                                } else {
                                    ink.warn
                                })
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(ink.faint)
                                .child(format!("{}/{} 台", service.ready, service.wanted)),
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
        let look = self.look;
        let labels = match look {
            Look::Flow | Look::List => flow::labels(&shot, cx),
            Look::Place => place::labels(&shot, cx),
            Look::Solid => solid::labels(&shot, cx),
        };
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
                    match look {
                        Look::Flow | Look::List => flow::paint(&shot, &mut pen),
                        Look::Place => place::paint(&shot, &mut pen),
                        Look::Solid => solid::paint(&shot, &mut pen),
                    }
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
        let pins: Vec<AnyElement> = self
            .pins
            .iter()
            .filter_map(|(key, pins)| {
                let rect = shot.rect(key)?;
                // Above a small sign, which it would hide.
                let up = if rect.h > place::SIGN { 9. } else { 17. };
                Some(
                    at(Rect::new(rect.x - 7., rect.y - up, 80., 20.))
                        .flex()
                        .gap_0p5()
                        .children(pins.iter().take(4).map(|(number, level)| {
                            pin(*number, level_color(*level, cx))
                                .border_2()
                                .border_color(shot.ink.paper)
                                .text_size(px(10.))
                        }))
                        .into_any_element(),
                )
            })
            .collect();
        let bubbles: Vec<AnyElement> = self
            .bubbles
            .iter()
            .filter_map(|bubble| {
                let rect = shot.rect(&bubble.key)?;
                let age = bubble.since.elapsed().as_secs_f32();
                let alpha = (age * 4.).min(1.).min((BUBBLE.as_secs_f32() - age) * 2.);
                let color = event_color(bubble.kind, cx);
                // Under a relay, because its group's name is above, and as wide,
                // so that neighbours do not collide. Above anything else.
                let is_relay = matches!(bubble.key, Key::Relay(_));
                let (wide, top) = if is_relay {
                    let top = (rect.bottom() + 3.).min(shot.height - 60.);
                    (rect.w + 6., top)
                } else {
                    (rect.w.max(230.), (rect.y - 3.).max(24.) - 60.)
                };
                let left = (rect.middle().0 - wide / 2.).max(2.);
                Some(
                    at(Rect::new(left, top, wide, 60.))
                        .flex()
                        .when(!is_relay, |spot| spot.items_end())
                        .when(is_relay, |spot| spot.items_start())
                        .justify_center()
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
                    if this.resize(width) {
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                })
                .ok();
            })
            .child(drawing)
            .children(labels)
            .children(hits)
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
        let (chosen, under) = (key.clone(), key.clone());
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
            // A relay lies on its group, and only what is on top is meant.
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
            .test_support()
            .into_any_element()
    }

    /// The name of a thing, and how it is.
    fn about(&self, key: &Key, shot: &Shot) -> (String, String) {
        let scene = &shot.scene;
        let (title, text) = match key {
            Key::Clients => ("クライアント".to_owned(), sessions(shot.counted_all())),
            Key::Address => {
                let shared = scene.map.shared.as_ref();
                let text = shared.map(|shared| format!("{}:{}", shared.service, shared.port));
                ("共有アドレス".to_owned(), text.unwrap_or_default())
            }
            Key::Group(name) => {
                let text = shot.group(name).map(|group| {
                    let count = sessions(group.sessions);
                    format!("{} {count}", group.role.label())
                });
                (name.clone(), text.unwrap_or_default())
            }
            Key::Relay(name) => {
                let text = shot.relay(name).map(|(_, relay)| {
                    let state = relay.state.label();
                    if relay.state.is_coming() && relay.sessions.is_none() {
                        state.to_owned()
                    } else {
                        format!("{state} {}", sessions(relay.sessions))
                    }
                });
                (name.clone(), text.unwrap_or_default())
            }
            Key::Part(name) => {
                let text = shot
                    .part(name)
                    .map(|part| format!("{} / {} 台", part.ready, part.wanted));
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
                    format!("ノード{ready} {}", place::holds(scene, node))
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
        let mut facts: Vec<(&'static str, String)> = Vec::new();
        let sessions =
            |count: Option<u64>| count.map_or_else(|| "不明".to_owned(), |count| count.to_string());
        let mut problem = None;
        match key {
            Key::Clients => facts.extend(scene.map.groups.iter().map(|group| {
                (
                    "つながり先",
                    format!("{} に {}", group.name, sessions(group.sessions)),
                )
            })),
            Key::Address => {
                let shared = scene.map.shared.as_ref()?;
                facts.push((
                    "行き先",
                    shared
                        .target
                        .clone()
                        .unwrap_or_else(|| "全グループ".to_owned()),
                ));
                if let Some(from) = &scene.turns_from {
                    facts.push(("変更前の行き先", from.clone()));
                }
                facts.extend(
                    shared
                        .addresses
                        .iter()
                        .map(|address| ("外部 IP", address.to_string())),
                );
            }
            Key::Group(name) => {
                let group = shot.group(name)?;
                facts.push(("イメージ", short(&group.tag)));
                facts.push(("台数", group.relays.len().to_string()));
                facts.push(("セッション", sessions(group.sessions)));
            }
            Key::Relay(name) => {
                let (group, relay) = shot.relay(name)?;
                facts.push(("グループ", group.name.clone()));
                facts.push(("イメージ", short(&relay.tag)));
                facts.push(("セッション", sessions(relay.sessions)));
                facts.push((
                    "ノード",
                    relay
                        .node
                        .clone()
                        .unwrap_or_else(|| "まだ決まっていません".to_owned()),
                ));
                if let Some(host) = &relay.host {
                    facts.push(("公開名", host.clone()));
                }
                if let Some(addresses) = &relay.addresses {
                    let list: Vec<String> = addresses.iter().map(ToString::to_string).collect();
                    facts.push((
                        "外部 IP",
                        if list.is_empty() {
                            "まだありません".to_owned()
                        } else {
                            list.join(", ")
                        },
                    ));
                }
                problem = relay.problem.clone();
            }
            Key::Part(name) => {
                let part = shot.part(name)?;
                facts.push(("イメージ", short(&part.tag)));
                facts.push(("再起動", format!("{} 回", part.restarts)));
                if !part.nodes.is_empty() {
                    facts.push(("ノード", part.nodes.join(", ")));
                }
                problem = part.problem.clone();
            }
            Key::Node(name) => {
                let node = scene
                    .nodes
                    .known()?
                    .iter()
                    .find(|node| node.node == *name)?;
                facts.push((
                    "プール",
                    node.pool.clone().unwrap_or_else(|| "不明".to_owned()),
                ));
                facts.push((
                    "ゾーン",
                    node.zone.clone().unwrap_or_else(|| "不明".to_owned()),
                ));
                facts.push((
                    "状態",
                    if node.ready {
                        "Ready"
                    } else {
                        "Ready ではない"
                    }
                    .to_owned(),
                ));
                facts.push(("リレー", place::holds(scene, node)));
            }
            Key::Zone(_) => return None,
        }
        let calls: Vec<String> = scene
            .links
            .iter()
            .filter(|(from, _)| from == key)
            .map(|(_, to)| self.about(to, shot).0)
            .collect();
        if !calls.is_empty() {
            facts.push(("呼び出す先", calls.join(", ")));
        }
        let called: Vec<String> = scene
            .links
            .iter()
            .filter(|(_, to)| to == key)
            .map(|(from, _)| self.about(from, shot).0)
            .collect();
        if !called.is_empty() {
            facts.push(("呼び出す側", called.join(", ")));
        }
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
pub fn thumb(scene: &Scene, cx: &App) -> impl IntoElement + use<> {
    const WIDE: f32 = 1000.;
    let ink = Ink::of(cx);
    let frame = flow::arrange(scene, WIDE);
    let most = scene.map.most_sessions().max(1) as f32;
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
                Key::Relay(name) => {
                    let (group, relay) = relays(scene).find(|(_, relay)| relay.name == *name)?;
                    let hue = if is_overlay && !is_marked {
                        ink.faint
                    } else {
                        ink.group(&group.name)
                    };
                    let level = match relay.sessions {
                        None if relay.state.is_coming() => Some(0.),
                        count => count.map(|count| count as f32 / most),
                    };
                    let edge = if is_marked { edge } else { hue };
                    (*rect, level, hue, edge, is_marked)
                }
                Key::Group(_) => (*rect, Some(0.), ink.fill, ink.line, false),
                Key::Address | Key::Part(_) => (*rect, Some(0.), ink.fill, edge, is_marked),
                _ => return None,
            })
        })
        .collect();
    let total = scene
        .map
        .groups
        .iter()
        .map(|group| group.sessions)
        .sum::<Option<u64>>();
    let crowd: Option<(Rect, Vec<Hsla>)> =
        frame
            .boxes
            .get(&Key::Clients)
            .zip(total)
            .map(|(rect, total)| {
                let dots = scene.map.groups.iter().flat_map(|group| {
                    // As few as show the shares.
                    let share = group.sessions.unwrap_or(0) * total.min(24);
                    let count = share.div_ceil(total.max(1)) as usize;
                    std::iter::repeat_n(ink.group(&group.name), count)
                });
                (*rect, dots.collect())
            });
    let ways: Vec<(Rect, Rect, Hsla)> = scene
        .map
        .groups
        .iter()
        .filter(|group| group.role == Role::Serving)
        .filter_map(|group| {
            Some((
                *frame.boxes.get(&Key::Address)?,
                *frame.boxes.get(&Key::Group(group.name.clone()))?,
                ink.group(&group.name),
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

    use cutover_core::{live::Fetched, map::Place, recording::Recording};

    use super::*;

    /// The recorded cluster with `count` relays in each group, on nodes of
    /// their own.
    fn scene(count: usize) -> Scene {
        let recording =
            Recording::parse(include_str!("../../core/tests/recordings/moved.jsonl")).unwrap();
        let mut scene = Scene::now(&recording.states[0]);
        let Fetched::Known(nodes) = &mut scene.nodes else {
            panic!("the nodes are in the recording")
        };
        for group in &mut scene.map.groups {
            let first = group.relays[0].clone();
            group.relays = (0..count)
                .map(|index| {
                    let mut relay = first.clone();
                    relay.name = format!("{}-{index}", group.workload);
                    // Every fourth one waits for its node.
                    relay.node = (index % 4 != 3).then(|| format!("node-{}", relay.name));
                    if let Some(node) = &relay.node {
                        nodes.push(Place {
                            node: node.clone(),
                            pool: None,
                            zone: Some(format!("zone-{}", index % 3)),
                            ready: true,
                            relays: vec![(relay.name.clone(), group.name.clone())],
                            free: false,
                            schedulable: true,
                        });
                    }
                    relay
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
            for look in [Look::Flow, Look::Place, Look::Solid] {
                // The narrowest window, and a wide one.
                for width in [780., 1100., 2200.] {
                    let frame = look.arrange(&scene, width);
                    let case = format!("{} with {count} relays at {width}", look.label());
                    // Whatever a change can mark, so that no mark gets lost.
                    let names = relays(&scene)
                        .map(|(_, relay)| Key::Relay(relay.name.clone()))
                        .chain(scene.parts.iter().map(|part| Key::Part(part.name.clone())))
                        .chain(
                            scene
                                .map
                                .groups
                                .iter()
                                .map(|group| Key::Group(group.name.clone())),
                        )
                        .chain([Key::Address, Key::Clients]);
                    for key in names {
                        assert!(frame.boxes.contains_key(&key), "{case}: no {key:?}");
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
                    if look == Look::Solid {
                        continue;
                    }
                    let relays: Vec<(&Key, Rect)> = frame
                        .boxes
                        .iter()
                        .filter(|(key, _)| {
                            matches!(key, Key::Relay(_) | Key::Address | Key::Clients)
                        })
                        .map(|(key, rect)| (key, *rect))
                        .collect();
                    for (index, (key, rect)) in relays.iter().enumerate() {
                        for (other, second) in &relays[index + 1..] {
                            assert!(!meet(*rect, *second), "{case}: {key:?} covers {other:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_finding_about_every_relay_points_at_the_group() {
        let scene = scene(5);
        let main = &scene.map.groups[0];
        let keys: Vec<Key> = main
            .relays
            .iter()
            .map(|relay| Key::Relay(relay.name.clone()))
            .collect();
        assert_eq!(fewer(&scene, keys.clone()), [Key::Group(main.name.clone())]);
        assert_eq!(fewer(&scene, keys[..2].to_vec()), keys[..2]);
    }

    /// The picture may move on its own, but only between what was counted.
    #[test]
    fn what_moves_ends_at_what_was_counted() {
        let recording =
            Recording::parse(include_str!("../../core/tests/recordings/moved.jsonl")).unwrap();
        let picture = |moment: usize| Picture {
            about: (1, 0),
            moment: moment as i128,
            scene: Scene::now(&recording.states[moment]),
            is_overlay: false,
            is_expected: false,
            review: None,
            events: Vec::new(),
        };
        let mut stage = Stage::new(Look::Flow);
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
