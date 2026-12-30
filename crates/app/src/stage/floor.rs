//! The floor under the picture: every zone with its nodes, and on each node the
//! Pods that run there. A Pod is small here, because it stands above as well.

use std::collections::BTreeMap;

use bicuspid_core::{
    map::{Place, Replica},
    scene::{Key, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, StyledExt as _, h_flex};
use gpui_kit::*;

use super::{
    Shot, at,
    flow::FITS,
    ink::{Pen, Rect},
    mark_color, pods, state_color,
};
use crate::draw::mono;

const UNKNOWN: &str = "ゾーン不明";
const UNREAD: &str = "ノードを読めていません";
/// Pods that no node has yet.
const NOWHERE: &str = "置き場所はこれから決まる";
const TITLE: f32 = 22.;
const HEAD: f32 = 22.;
const CHIP: f32 = 20.;
const GAP: f32 = 4.;
/// Empty nodes that a zone shows one by one.
const FREE: usize = 2;

/// How much is told of a node.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grain {
    /// Every Pod with its name.
    Pods,
    /// The nodes with theirs, and a Pod is a square.
    Nodes,
    /// Neither, so that a hundred of them find room.
    Bare,
}

impl Grain {
    pub fn of(fit: usize) -> Self {
        match FITS.len().saturating_sub(fit) {
            0 | 1 => Self::Bare,
            2 => Self::Nodes,
            _ => Self::Pods,
        }
    }

    /// Of a node, above its Pods.
    fn head(self) -> f32 {
        if self == Self::Bare { 6. } else { HEAD }
    }
}

/// What stands in one zone: nodes, and Pods whose node is not known.
#[derive(Default)]
struct Zone<'a> {
    nodes: Vec<&'a Place>,
    loose: Vec<&'a str>,
    /// Further nodes that could take a Pod, and those that could not.
    free: usize,
    rest: usize,
}

fn on_node<'a>(scene: &'a Scene, node: &str) -> Vec<&'a str> {
    pods(scene)
        .filter(|(_, pod)| pod.node.as_deref() == Some(node))
        .map(|(_, pod)| pod.name.as_str())
        .collect()
}

/// By name, the ones that stand for no zone at the end.
fn zones(scene: &Scene) -> BTreeMap<(u8, &str), Zone<'_>> {
    let known: &[Place] = scene.nodes.known().map_or(&[], Vec::as_slice);
    let mut zones: BTreeMap<(u8, &str), Zone> = BTreeMap::new();
    for node in known {
        let key = match &node.zone {
            Some(zone) => (0, zone.as_str()),
            None => (1, UNKNOWN),
        };
        let zone = zones.entry(key).or_default();
        let empty = zone.nodes.iter().filter(|node| node.free).count();
        if !on_node(scene, &node.node).is_empty() || !node.pods.is_empty() || !node.ready {
            zone.nodes.push(node);
        } else if !node.free {
            zone.rest += 1;
        } else if empty < FREE {
            zone.nodes.push(node);
        } else {
            zone.free += 1;
        }
    }
    let is_read = scene.nodes.known().is_some();
    for (_, pod) in pods(scene) {
        let key = match &pod.node {
            Some(node) if known.iter().any(|known| known.node == *node) => continue,
            None if is_read || pod.state.is_coming() => (2, NOWHERE),
            _ if !is_read => (3, UNREAD),
            _ => (1, UNKNOWN),
        };
        zones.entry(key).or_default().loose.push(&pod.name);
    }
    zones
}

/// Nodes on which nothing of the release runs or could run, in no zone that is
/// shown.
fn aside(zones: &BTreeMap<(u8, &str), Zone>) -> usize {
    let empty = |zone: &&Zone| zone.nodes.is_empty() && zone.loose.is_empty();
    zones.values().filter(empty).map(|zone| zone.rest).sum()
}

#[derive(Default)]
pub struct Floor {
    pub boxes: Vec<(Key, Rect)>,
    pub height: f32,
}

/// Where the Pods stand in so much room, and how high that is.
fn spots(count: usize, x: f32, y: f32, wide: f32, grain: Grain) -> (Vec<Rect>, f32) {
    let (least, most) = if grain == Grain::Pods {
        (104., 170.)
    } else {
        (16., 20.)
    };
    let across = (((wide + GAP) / (least + GAP)) as usize).clamp(1, count.max(1));
    let chip = ((wide - GAP * (across - 1) as f32) / across as f32).min(most);
    let spot = |index: usize| {
        Rect::new(
            x + (index % across) as f32 * (chip + GAP),
            y + (index / across) as f32 * (CHIP + GAP),
            chip,
            CHIP,
        )
    };
    let rows = count.div_ceil(across).max(1) as f32;
    ((0..count).map(spot).collect(), rows * (CHIP + GAP))
}

pub fn arrange(scene: &Scene, width: f32, grain: Grain) -> Floor {
    let mut floor = Floor::default();
    let mut zones = zones(scene);
    zones.retain(|_, zone| !zone.nodes.is_empty() || !zone.loose.is_empty());
    if zones.is_empty() {
        return floor;
    }
    let gap = 10.;
    let across = (((width - 16. + gap) / (190. + gap)) as usize).clamp(1, zones.len());
    let wide = (width - 16. - gap * (across - 1) as f32) / across as f32;
    let inner = wide - 16.;
    let mut top = TITLE;
    let zones: Vec<_> = zones.into_iter().collect();
    for row in zones.chunks(across) {
        let mut tallest = 0f32;
        for (index, ((_, _), zone)) in row.iter().enumerate() {
            let x = 8. + index as f32 * (wide + gap);
            let mut y = top + TITLE;
            let least = if grain == Grain::Bare { 52. } else { 150. };
            let columns =
                (((inner + 8.) / (least + 8.)) as usize).clamp(1, zone.nodes.len().max(1));
            let cell = (inner - 8. * (columns - 1) as f32) / columns as f32;
            for nodes in zone.nodes.chunks(columns) {
                let high = |node: &&Place| {
                    let count = on_node(scene, &node.node).len();
                    grain.head() + spots(count, 0., 0., cell - 12., grain).1 + 2.
                };
                let high = nodes.iter().map(high).fold(0., f32::max);
                for (index, node) in nodes.iter().enumerate() {
                    let x = x + 8. + index as f32 * (cell + 8.);
                    let key = Key::Node(node.node.clone());
                    floor.boxes.push((key, Rect::new(x, y, cell, high)));
                }
                y += high + 8.;
            }
            if !zone.loose.is_empty() {
                y += spots(zone.loose.len(), 0., 0., inner, grain).1 + 4.;
            }
            tallest = tallest.max(y - top);
        }
        for (index, ((_, name), _)) in row.iter().enumerate() {
            floor.boxes.push((
                Key::Zone((*name).to_owned()),
                Rect::new(8. + index as f32 * (wide + gap), top, wide, tallest),
            ));
        }
        top += tallest + gap;
    }
    floor.height = top - gap + 4.;
    floor
}

/// Where each Pod stands on the floor right now.
pub fn chips(shot: &Shot) -> Vec<(String, Rect)> {
    let grain = shot.grain;
    let zones = zones(&shot.scene);
    let mut all = Vec::new();
    for (key, (rect, _)) in &shot.boxes {
        let (names, x, y, wide) = match key {
            Key::Node(node) => {
                let names = on_node(&shot.scene, node);
                (names, rect.x + 6., rect.y + grain.head(), rect.w - 12.)
            }
            Key::Zone(name) => {
                let mut zones = zones.iter();
                let Some((_, zone)) = zones.find(|((_, zone), _)| zone == name) else {
                    continue;
                };
                // Below the nodes, of which there are mostly none.
                let nodes = zone.nodes.iter();
                let nodes = nodes.filter_map(|node| shot.rect(&Key::Node(node.node.clone())));
                let y = nodes
                    .map(|node| node.bottom() + 8.)
                    .fold(rect.y + TITLE, f32::max);
                (zone.loose.clone(), rect.x + 8., y, rect.w - 16.)
            }
            _ => continue,
        };
        let (spots, _) = spots(names.len(), x, y, wide, grain);
        all.extend(names.into_iter().map(str::to_owned).zip(spots));
    }
    all
}

/// What a node is to the release when none of its Pods is on it.
fn room(scene: &Scene, node: &Place) -> &'static str {
    let is_there = |name: &String| scene.map.pods().any(|pod| pod.name == *name);
    if !node.ready {
        "Ready ではない"
    } else if node.pods.iter().any(|(pod, _)| is_there(pod)) {
        // Its Pod is replaced, and nobody knows where the new one goes.
        "入れ替わる前にいた所"
    } else if node.free || !node.pods.is_empty() && node.schedulable {
        "空き"
    } else {
        "ほかの用途"
    }
}

/// What a node holds, in words.
pub fn holds(scene: &Scene, node: &Place) -> String {
    let pods = on_node(scene, &node.node);
    if pods.is_empty() {
        room(scene, node).to_owned()
    } else {
        pods.join(", ")
    }
}

fn place<'a>(shot: &'a Shot, name: &str) -> Option<&'a Place> {
    let mut nodes = shot.scene.nodes.known()?.iter();
    nodes.find(|node| node.node == name)
}

pub fn paint(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (key, (rect, alpha)) in &shot.boxes {
        if let Key::Zone(name) = key {
            pen.plate(*rect, 10., ink.fill.opacity(0.4 * alpha));
            let is_guess = matches!(name.as_str(), UNKNOWN | UNREAD | NOWHERE);
            pen.frame(*rect, 10., 1., ink.line.opacity(*alpha), is_guess);
        }
    }
    for (key, (rect, _)) in &shot.boxes {
        let Key::Node(name) = key else { continue };
        let alpha = shot.alpha(key);
        let is_ready = place(shot, name).is_some_and(|node| node.ready);
        pen.plate(*rect, 7., ink.paper.opacity(alpha.max(0.5)));
        let edge = if is_ready { ink.line } else { ink.bad };
        pen.frame(*rect, 7., 1., edge.opacity(alpha), false);
    }
    for (name, rect) in chips(shot) {
        let Some((group, pod)) = shot.pod(&name) else {
            continue;
        };
        chip(
            shot,
            &shot.tint(&Key::Pod(name.clone()), &group.id),
            pod,
            rect,
            pen,
        );
    }
}

fn chip(shot: &Shot, hue: &Hsla, pod: &Replica, rect: Rect, pen: &mut Pen) {
    let ink = &shot.ink;
    let key = Key::Pod(pod.name.clone());
    let alpha = shot.alpha(&key).max(0.4);
    let (coming, leaving) = (pod.state.is_coming(), pod.state.is_leaving());
    let mark = shot.scene.mark(&key);
    let is_quiet = mark.is_none() && !coming && !leaving && pod.problem.is_none();
    let edge = match mark {
        Some(mark) => mark_color(mark, ink),
        None if is_quiet => *hue,
        None => state_color(pod.state, ink),
    };
    let strength = if coming || leaving { 0.05 } else { 0.14 };
    pen.plate(rect, 5., hue.opacity(strength * alpha));
    let edge = edge.opacity(if is_quiet { 0.45 } else { 1. } * alpha);
    pen.frame(rect, 5., 1., edge, coming || leaving);
    if rect.w > 40. {
        let bar = Rect::new(rect.x, rect.y + 3., 3., rect.h - 6.);
        pen.plate(bar, 1.5, hue.opacity(alpha));
    }
    if shot.is_lit(&pod.name) {
        pen.frame(rect.inset(-2.), 7., 2., ink.focus, false);
    }
}

/// What the names of all groups begin with. Nobody has to read it on every Pod.
fn stem(scene: &Scene) -> usize {
    let mut names = scene.map.groups.iter().map(|group| group.name());
    let Some(first) = names.next() else { return 0 };
    let shared = names.fold(first, |shared, name| {
        let same = shared.bytes().zip(name.bytes()).take_while(|(a, b)| a == b);
        // Names of objects are ASCII.
        shared.get(..same.count()).unwrap_or("")
    });
    if shared.len() == first.len() && scene.map.groups.len() == 1 {
        return 0;
    }
    shared.rfind('-').map_or(0, |end| end + 1)
}

pub fn labels(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let scene = &shot.scene;
    let mut all = Vec::new();
    let small = |text: String| div().min_w_0().truncate().text_size(px(10.5)).child(text);
    let zones = zones(scene);
    let top = shot
        .boxes
        .iter()
        .filter_map(|(key, (rect, _))| matches!(key, Key::Zone(_)).then_some(rect.y));
    let top = top.fold(f32::MAX, f32::min);
    if top < f32::MAX {
        let more = match (scene.nodes.reason(), aside(&zones)) {
            (Some(reason), _) => format!("{UNREAD}: {reason}"),
            (None, 0) => String::new(),
            (None, rest) => format!("ほかに、このリリースを置けないノードが {rest} つ"),
        };
        all.push(
            at(Rect::new(8., top - TITLE, shot.width - 16., TITLE - 4.))
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_color(ink.faint)
                        .child(Icon::new(IconName::MapPinned).size_3p5().flex_shrink_0())
                        .child(small("動いている場所".to_owned()).flex_shrink_0())
                        .child(small(more)),
                )
                .into_any_element(),
        );
    }
    for (key, (rect, alpha)) in &shot.boxes {
        match key {
            Key::Zone(name) => {
                let zone = zones.iter().find(|((_, zone), _)| zone == name);
                let more: Vec<String> = zone
                    .into_iter()
                    .flat_map(|(_, zone)| [("空き", zone.free), ("ほか", zone.rest)])
                    .filter(|(_, count)| *count > 0)
                    .map(|(word, count)| format!("{word} {count} ノード"))
                    .collect();
                all.push(
                    at(Rect::new(rect.x, rect.y, rect.w, TITLE))
                        .opacity(*alpha)
                        .child(
                            h_flex()
                                .h_full()
                                .px_2()
                                .gap_2()
                                .child(small(name.clone()).font_semibold())
                                .child(small(more.join("・")).text_color(ink.faint)),
                        )
                        .into_any_element(),
                );
            }
            Key::Node(name) if shot.grain < Grain::Bare => {
                let node = place(shot, name);
                let is_ready = node.is_some_and(|node| node.ready);
                let word = node
                    .filter(|_| on_node(scene, name).is_empty())
                    .map(|node| room(scene, node));
                all.push(
                    at(*rect)
                        .opacity(shot.alpha(key))
                        .px_2()
                        .child(
                            h_flex()
                                .h(px(HEAD))
                                .gap_1()
                                .text_color(if is_ready { ink.faint } else { ink.bad })
                                .child(
                                    Icon::new(if is_ready {
                                        IconName::Server
                                    } else {
                                        IconName::ServerOff
                                    })
                                    .size_3()
                                    .flex_shrink_0(),
                                )
                                .child(
                                    mono(name.clone(), cx)
                                        .text_size(px(10.))
                                        .min_w_0()
                                        .truncate()
                                        .text_ellipsis_start(),
                                ),
                        )
                        .children(
                            word.map(|word| {
                                small(word.to_owned()).text_color(ink.faint).text_center()
                            }),
                        )
                        .into_any_element(),
                );
            }
            _ => {}
        }
    }
    let stem = stem(scene);
    for (name, rect) in chips(shot).into_iter().filter(|(_, rect)| rect.w > 40.) {
        let Some((group, pod)) = shot.pod(&name) else {
            continue;
        };
        let whose = group.name().get(stem..).unwrap_or(group.name());
        all.push(
            at(rect)
                .opacity(shot.alpha(&Key::Pod(name)).max(0.6))
                .child(
                    h_flex()
                        .h_full()
                        .pl_2()
                        .pr_1()
                        .gap_1p5()
                        .child(small(whose.to_owned()).text_size(px(10.)))
                        .child(
                            mono(pod.short.clone(), cx)
                                .text_size(px(10.))
                                .flex_shrink_0()
                                .text_color(ink.faint),
                        ),
                )
                .into_any_element(),
        );
    }
    all
}
