//! The place: every zone with its nodes, and on each node what runs there. A
//! Pod shows its clients one by one, as far as there is room.

use std::collections::BTreeMap;

use cutover_core::{
    map::{Group, Place, Role, State},
    object::ObjectId,
    scene::{Key, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    Amount, Frame, Shot, at, badge, called,
    flow::{clients_label, corner, entry, is_target, per_dot},
    ink::{At, Curve, Pen, Rect, heap},
    lanes, mark_color, number, sign, standing, state_color, sum, tile, tiles, top_of,
};
use crate::{
    draw::{chip, mono},
    icons,
};

const UNKNOWN: &str = "ゾーン不明";
const OTHER: &str = "このリリースの Pod がないノード";
const UNREAD: &str = "ノードを読めていません";
/// Pods that no node has yet.
const NOWHERE: &str = "置き場所はこれから決まる";
const PARTS: &str = "ほかのワークロード";
/// The room for the lines between the entries and the zones.
const BELOW: f32 = 84.;
/// Another workload is a sign on its node, or a tile when it has none.
pub const SIGN: f32 = 20.;
pub const TILE: f32 = 48.;

/// What stands in one zone: nodes, and what has none that is known.
#[derive(Default)]
pub struct Zone<'a> {
    pub name: String,
    pub nodes: Vec<&'a Place>,
    pub loose: Vec<Key>,
}

pub fn zones(scene: &Scene) -> Vec<Zone<'_>> {
    let known: &[Place] = scene.nodes.known().map_or(&[], Vec::as_slice);
    let is_known = |node: &String| known.iter().any(|known| known.node == *node);
    let mut zones: BTreeMap<(u8, &str), Zone> = BTreeMap::new();
    for node in known {
        let is_used = node.free || !node.pods.is_empty();
        let key = match (&node.zone, is_used) {
            (Some(zone), _) => (0, zone.as_str()),
            (None, true) => (1, UNKNOWN),
            (None, false) => (2, OTHER),
        };
        zones.entry(key).or_default().nodes.push(node);
    }
    let is_read = scene.nodes.known().is_some();
    for pod in lanes(scene).flat_map(|group| &group.pods) {
        let key = match &pod.node {
            Some(node) if is_known(node) => continue,
            None if is_read || pod.state.is_coming() => (4, NOWHERE),
            _ if !is_read => (3, UNREAD),
            _ => (1, UNKNOWN),
        };
        let loose = &mut zones.entry(key).or_default().loose;
        loose.push(Key::Pod(pod.name.clone()));
    }
    for part in tiles(scene) {
        let mut nodes = part.pods.iter().filter_map(|pod| pod.node.as_ref());
        if !nodes.any(is_known) {
            let loose = &mut zones.entry((5, PARTS)).or_default().loose;
            loose.push(Key::Group(part.id.clone()));
        }
    }
    zones
        .into_iter()
        .map(|((_, name), zone)| Zone {
            name: name.to_owned(),
            ..zone
        })
        .collect()
}

/// The workloads on a node that have no lane.
pub fn parts_on<'a>(scene: &'a Scene, node: &'a str) -> impl Iterator<Item = &'a Group> {
    tiles(scene).filter(move |part| {
        part.pods
            .iter()
            .any(|pod| pod.node.as_deref() == Some(node))
    })
}

/// How wide the sign of a workload is: next to it goes the mark of a change.
pub fn slot(scene: &Scene, part: &Group) -> f32 {
    let is_marked = scene.mark(&Key::Group(part.id.clone())).is_some();
    if is_marked { SIGN * 2. } else { SIGN }
}

/// The signs of the workloads on a node. One may be on several nodes.
pub fn signs(shot: &Shot, node: &str) -> Div {
    h_flex()
        .flex_shrink_0()
        .children(parts_on(&shot.scene, node).map(|part| {
            div()
                .w(px(slot(&shot.scene, part)))
                .h(px(SIGN))
                .p(px(3.))
                .child(Icon::new(icons::part(part.name())).size_3p5())
        }))
}

/// What a node is to the lanes when none of their Pods is on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Free,
    /// Its Pod is replaced, and nobody knows where the new one goes.
    Left,
    Closed,
}

impl Room {
    pub fn of(scene: &Scene, node: &Place) -> Self {
        let is_there = |name: &String| scene.map.pods().any(|pod| pod.name == *name);
        let mut lanes = node
            .pods
            .iter()
            .filter(|(_, group)| scene.front.contains(group))
            .peekable();
        let is_used = lanes.peek().is_some();
        if lanes.any(|(pod, _)| is_there(pod)) {
            Self::Left
        } else if node.free || is_used && node.ready && node.schedulable {
            Self::Free
        } else {
            Self::Closed
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "空き",
            Self::Left => "入れ替わる前にいた所",
            Self::Closed => "ほかの用途",
        }
    }
}

/// What a node holds, in words.
pub fn holds(scene: &Scene, node: &Place) -> String {
    let mut pods: Vec<&str> = on_node(scene, &node.node);
    pods.extend(parts_on(scene, &node.node).map(Group::name));
    if pods.is_empty() {
        Room::of(scene, node).label().to_owned()
    } else {
        pods.join(", ")
    }
}

/// The Pods with a place of their own on a node, in this scene and not when
/// the node was read.
pub fn on_node<'a>(scene: &'a Scene, node: &str) -> Vec<&'a str> {
    lanes(scene)
        .flat_map(|group| &group.pods)
        .filter(|pod| pod.node.as_deref() == Some(node))
        .map(|pod| pod.name.as_str())
        .collect()
}

/// How many Pods stand side by side in this much room, and in how many rows.
fn grid(pods: usize, wide: f32) -> (usize, usize) {
    let across = ((wide / 76.) as usize).clamp(1, pods.max(1));
    (across, pods.div_ceil(across).max(1))
}

pub fn arrange(scene: &Scene, width: f32) -> Frame {
    let mut frame = Frame::default();
    let above = head(scene, width, &mut frame);
    let zones = zones(scene);
    // Lower when there are many, so that they stay in one view.
    let most = zones
        .iter()
        .map(|zone| zone.nodes.len() + zone.loose.len())
        .max()
        .unwrap_or(0);
    let across = zones.len().clamp(1, ((width / 230.) as usize).max(1));
    let gap = 14.;
    let wide = (width - 16. - gap * (across - 1) as f32) / across as f32;
    let cells = |zone: &Zone| {
        let cells = zone.nodes.len() + zone.loose.len();
        let columns = ((wide - 10.) / 190.).floor().max(1.) as usize;
        let columns = columns.min(cells.max(1));
        let cell = (wide - 20. - 10. * (columns - 1) as f32) / columns as f32;
        (cells, columns, cell)
    };
    let rows = zones
        .iter()
        .flat_map(|zone| zone.nodes.iter().map(|node| (cells(zone).2, node)))
        .map(|(cell, node)| grid(on_node(scene, &node.node).len(), cell - 16.).1)
        .max()
        .unwrap_or(1);
    let block = match (rows, most) {
        (1, ..=3) => 102.,
        (1, _) => 68.,
        _ => 44.,
    };
    let high = 36. + rows as f32 * (block + 4.) - 4.;
    let mut top = above;
    for row in zones.chunks(across) {
        let mut tallest = 0f32;
        for (index, zone) in row.iter().enumerate() {
            let x = 8. + index as f32 * (wide + gap);
            let (cells, columns, cell) = cells(zone);
            let spot = |index: usize| {
                Rect::new(
                    x + 10. + (index % columns) as f32 * (cell + 10.),
                    top + 34. + (index / columns) as f32 * (high + 10.),
                    cell,
                    high,
                )
            };
            for (index, node) in zone.nodes.iter().enumerate() {
                let tile = spot(index);
                frame.boxes.insert(Key::Node(node.node.clone()), tile);
                let pods = on_node(scene, &node.node);
                let (across, _) = grid(pods.len(), tile.w - 16.);
                let part = (tile.w - 16.) / across as f32;
                for (index, pod) in pods.into_iter().enumerate() {
                    frame.boxes.insert(
                        Key::Pod(pod.to_owned()),
                        Rect::new(
                            tile.x + 8. + (index % across) as f32 * part,
                            tile.y + 28. + (index / across) as f32 * (block + 4.),
                            part - 2.,
                            block,
                        ),
                    );
                }
                // The signs at the right end of its name.
                let parts = parts_on(scene, &node.node);
                let wide: f32 = parts.map(|part| slot(scene, part)).sum();
                let mut x = tile.right() - 8. - wide;
                for part in parts_on(scene, &node.node) {
                    let place = Rect::new(x, tile.y + 4., slot(scene, part), SIGN);
                    x = place.right();
                    let key = Key::Group(part.id.clone());
                    frame.boxes.entry(key).or_insert(place);
                }
            }
            for (index, key) in zone.loose.iter().enumerate() {
                let tile = spot(zone.nodes.len() + index);
                let high = match key {
                    Key::Group(_) => TILE,
                    _ => block,
                };
                frame.boxes.insert(
                    key.clone(),
                    Rect::new(tile.x + 8., tile.y + 28., tile.w - 16., high),
                );
            }
            let rows = cells.div_ceil(columns) as f32;
            tallest = tallest.max(44. + rows * (high + 10.));
        }
        for (index, zone) in row.iter().enumerate() {
            frame.boxes.insert(
                Key::Zone(zone.name.clone()),
                Rect::new(8. + index as f32 * (wide + gap), top, wide, tallest),
            );
        }
        top += tallest + gap;
    }
    frame.height = top;
    frame
}

/// Clients, entries and lanes above the zones. Tells where the zones begin.
fn head(scene: &Scene, width: f32, frame: &mut Frame) -> f32 {
    frame
        .boxes
        .insert(Key::Clients, Rect::new(112., 8., 78., 78.));
    let from = 236.;
    let high = 66.;
    for (index, entry) in scene.map.entries.iter().enumerate() {
        frame.boxes.insert(
            Key::Entry(entry.id.clone()),
            Rect::new(from, 14. + index as f32 * (high + 8.), 190., high),
        );
    }
    let left = from + 220.;
    let room = width - left - 8.;
    let count = lanes(scene).count().max(1);
    let across = count.min(((room / 130.) as usize).max(1));
    let wide = (room / across as f32 - 10.).min(300.);
    for (index, group) in lanes(scene).enumerate() {
        frame.boxes.insert(
            Key::Group(group.id.clone()),
            Rect::new(
                left + (index % across) as f32 * (wide + 10.),
                14. + (index / across) as f32 * (high + 8.),
                wide,
                high,
            ),
        );
    }
    let rows = scene.map.entries.len().max(count.div_ceil(across)).max(1);
    BELOW + rows as f32 * (high + 8.)
}

pub fn paint(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (key, (rect, alpha)) in &shot.boxes {
        if let Key::Zone(name) = key {
            pen.plate(*rect, 12., ink.fill.opacity(0.4 * alpha));
            pen.frame(
                *rect,
                12.,
                1.,
                ink.line.opacity(*alpha),
                matches!(name.as_str(), UNKNOWN | OTHER | UNREAD | NOWHERE | PARTS),
            );
        }
    }
    for (key, (rect, _)) in &shot.boxes {
        let Key::Node(name) = key else { continue };
        let alpha = shot.alpha(key);
        let node = shot
            .scene
            .nodes
            .known()
            .and_then(|nodes| nodes.iter().find(|node| node.node == *name));
        let is_ready = node.is_some_and(|node| node.ready);
        pen.plate(*rect, 9., ink.paper.opacity(alpha.max(0.5)));
        pen.frame(
            *rect,
            9.,
            1.,
            if is_ready { ink.line } else { ink.bad }.opacity(alpha),
            false,
        );
        if on_node(&shot.scene, name).is_empty() {
            let slot = Rect::new(rect.x + 8., rect.y + 28., rect.w - 16., rect.h - 36.);
            let is_closed = node.is_none_or(|node| Room::of(&shot.scene, node) == Room::Closed);
            pen.frame(slot, 7., 1., ink.faint.opacity(0.5 * alpha), true);
            if is_closed {
                pen.plate(
                    slot,
                    7.,
                    pattern_slash(ink.faint.opacity(0.18 * alpha), 1., 8.),
                );
            }
        }
    }
    if let Some(clients) = shot.rect(&Key::Clients) {
        for (key, (gate, _)) in &shot.boxes {
            if matches!(key, Key::Entry(_)) {
                let way = Curve::level(clients.right_middle(), gate.left_middle());
                pen.curve(way, 1.6, ink.faint.opacity(0.6), Some(4.));
            }
        }
    }
    ways(shot, pen, 26., top_of, |zone, share, ends| {
        zone.map_or(ends[0], |zone| At(zone.x + zone.w * share, zone.y))
    });
    for (key, (rect, _)) in &shot.boxes {
        if let Key::Pod(name) = key {
            block(shot, name, *rect, pen);
        }
    }
    crowd(shot, pen);
    travel(shot, pen, |rect| rect.middle());
}

/// Clients of the groups as a heap of dots, at the top left.
pub fn crowd(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    let Some(rect) = shot.rect(&Key::Clients) else {
        return;
    };
    let (middle, radius) = (rect.middle(), rect.w / 2.);
    pen.dot(middle, radius, ink.paper);
    pen.dot(middle, radius, ink.fill.opacity(0.6));
    let total = match shot.total() {
        Amount::Known(total) => total,
        Amount::Unknown => return pen.ring(middle, radius, 2., ink.unknown),
        Amount::NotCounted => return pen.ring(middle, radius, 1., ink.line),
    };
    pen.ring(middle, radius, 1., ink.line);
    let per = per_dot(total);
    let count = (total / per).round() as usize;
    let size = (radius * 0.7 / (count.max(1) as f32).sqrt()).clamp(1.4, 6.);
    let (mut index, mut upto) = (0, 0.);
    for (color, share) in shot.crowd() {
        upto += share / per;
        while index < count && (index as f32) < upto.round() {
            let spot = heap(index, count, radius - size - 4.);
            pen.dot(At(middle.0 + spot.0, middle.1 + spot.1), size, color);
            index += 1;
        }
    }
}

/// The lines from the clients and from the entries to the Pods. In a crowd,
/// one line for each group and zone stands for all, because so many lines would
/// cover the names: it ends where `gather` says, given the zone, how far the
/// group is among the groups, and the ends it stands for.
pub fn ways(
    shot: &Shot,
    pen: &mut Pen,
    thick: f32,
    aim: impl Fn(Rect) -> At,
    gather: impl Fn(Option<Rect>, f32, &[At]) -> At,
) {
    let ink = &shot.ink;
    let Some(clients) = shot.rect(&Key::Clients) else {
        return;
    };
    let zones = if shot.is_crowded() {
        zones(&shot.scene)
    } else {
        Vec::new()
    };
    let mut bundles: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (key, (rect, alpha)) in &shot.boxes {
        let Key::Pod(name) = key else { continue };
        let Some((group, pod)) = shot.pod(name) else {
            continue;
        };
        let zone = zones.iter().find(|zone| {
            zone.loose.contains(key)
                || zone
                    .nodes
                    .iter()
                    .any(|node| Some(&node.node) == pod.node.as_ref())
        });
        let bundle = zone.map_or(name, |zone| &zone.name);
        bundles
            .entry((&group.id, bundle))
            .or_default()
            .push((pod, aim(*rect), *alpha));
    }
    let total = shot.scale();
    let lanes: Vec<&ObjectId> = lanes(&shot.scene).map(|group| &group.id).collect();
    for ((id, bundle), pods) in bundles {
        let alpha = pods.iter().map(|(_, _, alpha)| *alpha).fold(0., f32::max);
        let ends: Vec<At> = pods.iter().map(|(_, end, _)| *end).collect();
        let end = if let [end] = ends[..] {
            end
        } else {
            let index = lanes.iter().position(|one| *one == id);
            let share = (index.unwrap_or(0) + 1) as f32 / (lanes.len() + 1) as f32;
            gather(shot.rect(&Key::Zone(bundle.clone())), share, &ends)
        };
        let from = At(clients.middle().0, clients.bottom() - 4.);
        let way = Curve::upright(from, end);
        let color = shot.hue(id);
        let is_inside = shot
            .group(id)
            .is_none_or(|group| group.role == Role::Internal);
        let amounts: Vec<Amount> = pods
            .iter()
            .filter(|_| !is_inside)
            .map(|(pod, _, _)| match shot.amount(&pod.name) {
                Amount::Unknown if pod.state.is_coming() => Amount::NotCounted,
                amount => amount,
            })
            .collect();
        let count: f32 = amounts
            .iter()
            .map(|amount| match amount {
                Amount::Known(count) => *count,
                _ => 0.,
            })
            .sum();
        if count > 0.05 {
            let width = (count / total * thick).max(1.5);
            pen.curve(way, width, color.opacity(0.2 * alpha), None);
            for t in shot.stream((2. + width / 6.) as usize, 4.) {
                let edge = (t * 6.).min((1. - t) * 6.).min(1.);
                pen.dot(way.at(t), 2.2, color.opacity(alpha * edge));
            }
        }
        if amounts.contains(&Amount::Unknown) {
            pen.curve(way, 1.6, ink.unknown.opacity(0.7 * alpha), Some(5.));
        }
        for (key, (gate, _)) in &shot.boxes {
            let Key::Entry(entry) = key else { continue };
            let Some(entry) = shot.entry(entry) else {
                continue;
            };
            if !pods
                .iter()
                .any(|(pod, _, _)| is_target(shot, entry, id, pod.state))
            {
                continue;
            }
            let way = Curve::upright(
                At(gate.middle().0, gate.bottom() + 2.),
                At(end.0 + 12., end.1 - 5.),
            );
            pen.curve(way, 1.8, color.opacity(0.75 * alpha), Some(5.));
            for t in shot.stream(2, 2.2) {
                pen.dot(way.at(t), 3., color.opacity(alpha * (1. - t).min(t) * 2.));
            }
            let (end, before) = (way.at(1.), way.at(0.93));
            pen.head(
                end,
                (end.1 - before.1).atan2(end.0 - before.0),
                8.,
                color.opacity(alpha),
            );
        }
    }
}

/// A Pod on its node, with a dot for every client.
fn block(shot: &Shot, name: &str, rect: Rect, pen: &mut Pen) {
    let ink = &shot.ink;
    let Some((_, pod)) = shot.pod(name) else {
        return;
    };
    let (state, hue) = (pod.state, shot.pod_hue(name));
    let key = Key::Pod(name.to_owned());
    let alpha = shot.alpha(&key);
    let (coming, leaving) = (state.is_coming(), state.is_leaving());
    pen.plate(rect, 7., ink.paper.opacity(alpha));
    pen.plate(
        rect,
        7.,
        hue.opacity(if coming || leaving { 0.06 } else { 0.14 } * alpha),
    );
    if leaving {
        pen.plate(
            rect,
            7.,
            pattern_slash(state_color(state, ink).opacity(0.2 * alpha), 1.5, 8.),
        );
    }
    let mark = shot.scene.mark(&key);
    let edge = match (state, mark) {
        (State::Problem, _) => ink.bad,
        (_, Some(mark)) => mark_color(mark, ink),
        (State::Draining, _) => ink.warn,
        (State::Starting, _) => ink.info,
        _ => hue,
    };
    pen.frame(rect, 7., 1.5, edge.opacity(alpha), coming || leaving);
    let count = match shot.amount(name) {
        Amount::Known(count) => count,
        // Not empty: nobody could count.
        Amount::Unknown if !coming => {
            let nobody = pattern_slash(ink.unknown.opacity(0.45 * alpha), 1.5, 7.);
            return pen.plate(rect.inset(3.), 6., nobody);
        }
        _ => return,
    };
    let field = Rect::new(rect.x + 8., rect.y + 46., rect.w - 16., rect.h - 52.);
    if field.h < 3. {
        return;
    }
    let per = per_dot(shot.scale());
    let dots = (count / per).ceil() as usize;
    // As large as they can be and still all fit.
    let step = (3..=14)
        .rev()
        .map(|step| step as f32)
        .find(|step| {
            (field.w / step).floor().max(1.) * (field.h / step).floor().max(1.) >= dots as f32
        })
        .unwrap_or(3.);
    let across = (field.w / step).floor().max(1.) as usize;
    for index in 0..dots {
        let part = (count / per - index as f32).clamp(0., 1.);
        pen.dot(
            At(
                field.x + step * ((index % across) as f32 + 0.5),
                field.y + step * ((index / across) as f32 + 0.5),
            ),
            step * 0.36 * part,
            hue.opacity(alpha * if leaving { 0.6 } else { 1. }),
        );
    }
}

/// Clients that move, from a Pod of the old group to one of the new.
pub fn travel(shot: &Shot, pen: &mut Pen, aim: impl Fn(Rect) -> At) {
    let ink = &shot.ink;
    let spots = |id: &ObjectId| -> Vec<At> {
        shot.boxes
            .iter()
            .filter_map(|(key, (rect, _))| match key {
                Key::Pod(name) if shot.pod(name)?.0.id == *id => Some(aim(*rect)),
                _ => None,
            })
            .collect()
    };
    for (index, (from, to, t)) in shot.travellers().into_iter().enumerate() {
        let (starts, ends) = (spots(from), spots(to));
        if starts.is_empty() || ends.is_empty() {
            continue;
        }
        let way = Curve::over(
            starts[index % starts.len()],
            ends[index / starts.len() % ends.len()],
            46.,
        );
        let color = ink.mix(shot.hue(from), shot.hue(to), t);
        pen.dot(way.at(t), 6.5, color.opacity(0.25));
        pen.dot(way.at(t), 3.6, color);
    }
}

pub fn labels(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let mut all = heads(shot, cx);
    for (key, (rect, alpha)) in &shot.boxes {
        match key {
            Key::Zone(name) => all.push(
                at(Rect::new(rect.x, rect.y, rect.w, 32.))
                    .opacity(*alpha)
                    .child(
                        h_flex()
                            .h_full()
                            .px_3()
                            .gap_1p5()
                            .child(Icon::new(IconName::MapPin).size_3p5().text_color(ink.faint))
                            .child(div().text_xs().font_semibold().child(name.clone())),
                    )
                    .into_any_element(),
            ),
            Key::Node(name) => all.push(node(shot, key, name, *rect, cx)),
            Key::Pod(name) => all.extend(pod(shot, name, *rect, cx)),
            Key::Group(id) => all.extend(part(shot, id, *rect, cx)),
            _ => {}
        }
    }
    all
}

/// The sign of a change on another workload, or all of it when it has no node.
pub fn part(shot: &Shot, id: &ObjectId, rect: Rect, cx: &App) -> Option<AnyElement> {
    let group = shot.group(id).filter(|_| shot.lane(id).is_none())?;
    let key = Key::Group(id.clone());
    let place = at(rect).opacity(shot.alpha(&key));
    let place = if rect.h > SIGN {
        place
            .child(tile(group, shot, cx))
            .children(corner(shot, &key, rect))
    } else {
        let mark = shot.scene.mark(&key)?;
        place.child(div().absolute().right_0().child(badge(mark, &shot.ink)))
    };
    Some(place.into_any_element())
}

/// Clients, address and groups, the same in both pictures of places.
pub fn heads(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let mut all = Vec::new();
    if let Some(reason) = shot.scene.nodes.reason() {
        let top = shot
            .boxes
            .iter()
            .filter(|(key, _)| matches!(key, Key::Zone(_)));
        let top = top.map(|(_, (rect, _))| rect.y).fold(f32::MAX, f32::min);
        all.push(
            at(Rect::new(8., top - 26., 700., 20.))
                .flex()
                .text_xs()
                .text_color(ink.unknown)
                // The lines pass behind it.
                .child(
                    div()
                        .px_1()
                        .rounded_sm()
                        .truncate()
                        .bg(ink.paper)
                        .child(format!("ノードを読めていません: {reason}")),
                )
                .into_any_element(),
        );
    }
    if let Some(rect) = shot.rect(&Key::Clients) {
        // Beside them, because the lines leave at the bottom.
        let side = Rect::new(56., rect.y - 56., 0., rect.h);
        all.extend(clients_label(shot, rect, side, cx));
    }
    for (key, (rect, _)) in &shot.boxes {
        let id = match key {
            Key::Entry(id) => {
                all.extend(entry(shot, id, *rect, cx));
                continue;
            }
            Key::Group(id) => id,
            _ => continue,
        };
        let Some(group) = shot.lane(id) else {
            continue;
        };
        let serves = group.role == Role::Serving;
        let hue = shot.tint(key, id);
        let count = sum(group).unwrap_or_else(|| standing(group));
        all.push(
            at(*rect)
                .opacity(shot.alpha(key))
                .child(
                    v_flex()
                        .size_full()
                        .justify_center()
                        .px_3()
                        .gap_1()
                        .rounded_xl()
                        .border_1()
                        .border_color(if serves { hue } else { ink.line })
                        .when(!serves, |chip| chip.border_dashed())
                        .bg(cx.theme().background)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_shrink_0().size_2p5().rounded_sm().bg(hue))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_semibold()
                                        .child(group.name().to_owned()),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .child(
                                    mono(group.tag.clone(), cx)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(ink.faint),
                                )
                                // The Pods below say it too.
                                .when(rect.w >= 220., |row| {
                                    row.child(div().flex_shrink_0().child(count))
                                })
                                .child(chip(
                                    group.role.label(),
                                    if serves { hue } else { ink.faint },
                                )),
                        ),
                )
                .children(corner(shot, key, *rect))
                .into_any_element(),
        );
    }
    all
}

fn node(shot: &Shot, key: &Key, name: &str, rect: Rect, cx: &App) -> AnyElement {
    let ink = &shot.ink;
    let known = shot
        .scene
        .nodes
        .known()
        .and_then(|nodes| nodes.iter().find(|node| node.node == name));
    let is_empty = on_node(&shot.scene, name).is_empty();
    let word = match known {
        Some(node) if !node.ready => Some(("Ready ではない", ink.bad)),
        Some(node) if is_empty => {
            let room = Room::of(&shot.scene, node);
            Some((
                room.label(),
                if room == Room::Free {
                    ink.good
                } else {
                    ink.faint
                },
            ))
        }
        _ => None,
    };
    at(rect)
        .opacity(shot.alpha(key))
        .child(
            h_flex()
                .h(px(28.))
                .px_2()
                .gap_1p5()
                .child(
                    Icon::new(if known.is_some_and(|node| node.ready) {
                        IconName::Server
                    } else {
                        IconName::ServerOff
                    })
                    .size_3p5()
                    .flex_shrink_0()
                    .text_color(ink.faint),
                )
                .child(
                    mono(name.to_owned(), cx)
                        .text_size(px(10.5))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start(),
                )
                .child(signs(shot, name)),
        )
        .children(word.map(|(word, color)| {
            div()
                .h(px(rect.h - 44.))
                .flex()
                .items_center()
                .justify_center()
                .child(chip(word, color))
        }))
        .into_any_element()
}

fn pod(shot: &Shot, name: &str, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let key = Key::Pod(name.to_owned());
    let (group, pod) = shot.pod(name)?;
    let is_low = rect.h < 46.;
    let state = if pod.is_old {
        format!("{}・前の版", pod.state.label())
    } else {
        pod.state.label().to_owned()
    };
    Some(
        at(rect)
            .opacity(shot.alpha(&key))
            .child(
                v_flex()
                    .px_2()
                    .py_1()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .when(rect.w > 120., |head| {
                                head.child(
                                    Icon::new(IconName::Container).size_3p5().flex_shrink_0(),
                                )
                            })
                            .child(
                                mono(called(pod, rect.w - 64.), cx)
                                    .text_size(px(10.5))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(sign(pod.state, shot).flex_shrink_0()),
                    )
                    .when(!is_low, |label| {
                        label.child(
                            h_flex()
                                .gap_2()
                                .text_size(px(10.5))
                                .whitespace_nowrap()
                                .children(
                                    number(group, pod)
                                        .map(|count| div().font_semibold().child(count)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(ink.faint)
                                        .child(state),
                                ),
                        )
                    }),
            )
            .children(corner(shot, &key, rect))
            .into_any_element(),
    )
}
