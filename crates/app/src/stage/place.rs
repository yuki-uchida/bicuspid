//! The place: every zone with its nodes, and on each node what runs there. A
//! relay shows its clients one by one, as far as there is room.

use std::collections::BTreeMap;

use cutover_core::{
    assess::Fate,
    map::{Place, Role, State},
    scene::{Key, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    Frame, Shot, at,
    flow::{address, clients_label, corner, is_target, per_dot},
    ink::{At, Curve, Pen, Rect, heap},
    mark_color, sign, state_color, top_of,
};
use crate::{
    draw::{chip, mono, short},
    icons,
};

/// Relays that no node has yet.
pub const NOWHERE: &str = "置き場所はこれから決まる";
const UNKNOWN: &str = "ゾーン不明";
const OTHER: &str = "リレーを置かないノード";
const TOP: f32 = 158.;

/// What stands in one zone: nodes, and relays without one.
pub struct Zone<'a> {
    pub name: String,
    pub nodes: Vec<&'a Place>,
    pub loose: Vec<&'a str>,
}

pub fn zones(scene: &Scene) -> Vec<Zone<'_>> {
    let known: &[Place] = scene.nodes.known().map_or(&[], Vec::as_slice);
    let mut zones: BTreeMap<(u8, &str), Vec<&Place>> = BTreeMap::new();
    for node in known {
        let is_used = node.free
            || !node.relays.is_empty()
            || scene
                .parts
                .iter()
                .any(|part| part.nodes.contains(&node.node));
        let key = match (&node.zone, is_used) {
            (Some(zone), _) => (0, zone.as_str()),
            (None, true) => (1, UNKNOWN),
            (None, false) => (2, OTHER),
        };
        zones.entry(key).or_default().push(node);
    }
    let mut zones: Vec<Zone> = zones
        .into_iter()
        .map(|((_, name), nodes)| Zone {
            name: name.to_owned(),
            nodes,
            loose: Vec::new(),
        })
        .collect();
    let loose: Vec<&str> = scene
        .map
        .groups
        .iter()
        .flat_map(|group| &group.relays)
        .filter(|relay| {
            relay
                .node
                .as_ref()
                .is_none_or(|node| known.iter().all(|known| known.node != *node))
        })
        .map(|relay| relay.name.as_str())
        .collect();
    if !loose.is_empty() {
        zones.push(Zone {
            name: NOWHERE.to_owned(),
            nodes: Vec::new(),
            loose,
        });
    }
    zones
}

/// The relays on a node, in this scene and not when it was read.
pub fn on_node<'a>(scene: &'a Scene, node: &str) -> Vec<&'a str> {
    scene
        .map
        .groups
        .iter()
        .flat_map(|group| &group.relays)
        .filter(|relay| relay.node.as_deref() == Some(node))
        .map(|relay| relay.name.as_str())
        .collect()
}

pub fn arrange(scene: &Scene, width: f32) -> Frame {
    let mut frame = Frame::default();
    head(scene, width, &mut frame);
    let zones = zones(scene);
    // Lower when there are many, so that they stay in one view.
    let most = zones
        .iter()
        .map(|zone| zone.nodes.len() + zone.loose.len())
        .max()
        .unwrap_or(0);
    let high = if most > 3 { 104. } else { 138. };
    let across = zones.len().clamp(1, ((width / 230.) as usize).max(1));
    let gap = 14.;
    let wide = (width - 16. - gap * (across - 1) as f32) / across as f32;
    let mut top = TOP;
    for row in zones.chunks(across) {
        let mut tallest = 0f32;
        for (index, zone) in row.iter().enumerate() {
            let x = 8. + index as f32 * (wide + gap);
            let cells = zone.nodes.len() + zone.loose.len();
            let columns = ((wide - 10.) / 190.).floor().max(1.) as usize;
            let columns = columns.min(cells.max(1));
            let cell = (wide - 20. - 10. * (columns - 1) as f32) / columns as f32;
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
                let relays = on_node(scene, &node.node);
                let part = (tile.w - 16.) / relays.len().max(1) as f32;
                for (index, relay) in relays.into_iter().enumerate() {
                    frame.boxes.insert(
                        Key::Relay(relay.to_owned()),
                        Rect::new(
                            tile.x + 8. + index as f32 * part,
                            tile.y + 28.,
                            part - 2.,
                            high - 36.,
                        ),
                    );
                }
            }
            for (index, relay) in zone.loose.iter().enumerate() {
                let tile = spot(zone.nodes.len() + index);
                frame.boxes.insert(
                    Key::Relay((*relay).to_owned()),
                    Rect::new(tile.x + 8., tile.y + 28., tile.w - 16., high - 36.),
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

/// Clients, address and groups above the zones.
fn head(scene: &Scene, width: f32, frame: &mut Frame) {
    frame
        .boxes
        .insert(Key::Clients, Rect::new(112., 8., 78., 78.));
    let from = 236.;
    if scene.map.shared.is_some() {
        frame
            .boxes
            .insert(Key::Address, Rect::new(from, 14., 190., 66.));
    }
    let count = scene.map.groups.len().max(1) as f32;
    let left = from + 220.;
    let wide = ((width - left - 8.) / count - 10.).min(250.);
    for (index, group) in scene.map.groups.iter().enumerate() {
        frame.boxes.insert(
            Key::Group(group.name.clone()),
            Rect::new(left + index as f32 * (wide + 10.), 14., wide, 66.),
        );
    }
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
                matches!(name.as_str(), NOWHERE | UNKNOWN | OTHER),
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
            let is_free = node.is_some_and(|node| node.free || !node.relays.is_empty());
            pen.frame(slot, 7., 1., ink.faint.opacity(0.5 * alpha), true);
            if !is_free {
                pen.plate(
                    slot,
                    7.,
                    pattern_slash(ink.faint.opacity(0.18 * alpha), 1., 8.),
                );
            }
        }
    }
    if let (Some(clients), Some(gate)) = (shot.rect(&Key::Clients), shot.rect(&Key::Address)) {
        let way = Curve::level(clients.right_middle(), gate.left_middle());
        pen.curve(way, 1.6, ink.faint.opacity(0.6), Some(4.));
    }
    ways(shot, pen, 26., top_of, |zone, share, ends| {
        zone.map_or(ends[0], |zone| At(zone.x + zone.w * share, zone.y))
    });
    for (key, (rect, _)) in &shot.boxes {
        let Key::Relay(name) = key else { continue };
        let Some((group, relay)) = shot.relay(name) else {
            continue;
        };
        block(
            shot,
            key,
            name,
            *rect,
            relay.state,
            shot.tint(key, &group.name),
            pen,
        );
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
    let Some(total) = shot.total() else {
        pen.ring(middle, radius, 2., ink.unknown);
        return;
    };
    pen.ring(middle, radius, 1., ink.line);
    let per = per_dot(total);
    let count = (total / per).round() as usize;
    let size = (radius * 0.7 / (count.max(1) as f32).sqrt()).clamp(1.4, 6.);
    let (mut index, mut upto) = (0, 0.);
    for group in &shot.scene.map.groups {
        upto += shot.group_count(&group.name).unwrap_or(0.) / per;
        let color = shot.tint(&Key::Group(group.name.clone()), &group.name);
        while index < count && (index as f32) < upto.round() {
            let spot = heap(index, count, radius - size - 4.);
            pen.dot(At(middle.0 + spot.0, middle.1 + spot.1), size, color);
            index += 1;
        }
    }
}

/// The lines from the clients and from the address to the relays. In a crowd,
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
    let gate = shot.rect(&Key::Address);
    let zones = if shot.is_crowded() {
        zones(&shot.scene)
    } else {
        Vec::new()
    };
    let mut bundles: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (key, (rect, alpha)) in &shot.boxes {
        let Key::Relay(name) = key else { continue };
        let Some((group, relay)) = shot.relay(name) else {
            continue;
        };
        let zone = zones.iter().find(|zone| {
            zone.loose.contains(&name.as_str())
                || zone
                    .nodes
                    .iter()
                    .any(|node| Some(&node.node) == relay.node.as_ref())
        });
        let bundle = zone.map_or(name, |zone| &zone.name);
        bundles
            .entry((&group.name, bundle))
            .or_default()
            .push((relay, aim(*rect), *alpha));
    }
    let total = shot.scale();
    let groups = &shot.scene.map.groups;
    for ((group, bundle), relays) in bundles {
        let alpha = relays.iter().map(|(_, _, alpha)| *alpha).fold(0., f32::max);
        let ends: Vec<At> = relays.iter().map(|(_, end, _)| *end).collect();
        let end = if let [end] = ends[..] {
            end
        } else {
            let index = groups.iter().position(|one| one.name == *group);
            let share = (index.unwrap_or(0) + 1) as f32 / (groups.len() + 1) as f32;
            gather(shot.rect(&Key::Zone(bundle.clone())), share, &ends)
        };
        let from = At(clients.middle().0, clients.bottom() - 4.);
        let way = Curve::upright(from, end);
        let color = ink.group(group);
        let counts = relays.iter().map(|(relay, _, _)| shot.count(&relay.name));
        let count: f32 = counts.flatten().sum();
        if count > 0.05 {
            let width = (count / total * thick).max(1.5);
            pen.curve(way, width, color.opacity(0.2 * alpha), None);
            for t in shot.stream((2. + width / 6.) as usize, 4.) {
                let edge = (t * 6.).min((1. - t) * 6.).min(1.);
                pen.dot(way.at(t), 2.2, color.opacity(alpha * edge));
            }
        }
        if relays.iter().any(|(relay, _, _)| {
            shot.count(&relay.name).is_none()
                && !matches!(relay.state, State::Missing | State::Starting)
        }) {
            pen.curve(way, 1.6, ink.unknown.opacity(0.7 * alpha), Some(5.));
        }
        if let Some(gate) = gate
            && relays
                .iter()
                .any(|(relay, _, _)| is_target(shot, group, relay.state))
        {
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

/// A relay on its node, with a dot for every client.
fn block(shot: &Shot, key: &Key, name: &str, rect: Rect, state: State, hue: Hsla, pen: &mut Pen) {
    let ink = &shot.ink;
    let alpha = shot.alpha(key);
    let coming = matches!(
        state,
        State::Starting | State::Missing | State::Planned(Fate::Starts)
    );
    let leaving = matches!(state, State::Draining | State::Planned(Fate::Drains));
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
    let mark = shot.scene.mark(key);
    let edge = match (state, mark) {
        (State::Problem, _) => ink.bad,
        (_, Some(mark)) => mark_color(mark, ink),
        (State::Draining, _) => ink.warn,
        (State::Starting, _) => ink.info,
        _ => hue,
    };
    pen.frame(rect, 7., 1.5, edge.opacity(alpha), coming || leaving);
    let Some(count) = shot.count(name) else {
        return;
    };
    let per = per_dot(shot.scale());
    let dots = (count / per).ceil() as usize;
    let field = Rect::new(rect.x + 8., rect.y + 46., rect.w - 16., rect.h - 52.);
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

/// Clients that move, from a relay of the old group to one of the new.
pub fn travel(shot: &Shot, pen: &mut Pen, aim: impl Fn(Rect) -> At) {
    let ink = &shot.ink;
    let spots = |group: &str| -> Vec<At> {
        shot.boxes
            .iter()
            .filter_map(|(key, (rect, _))| match key {
                Key::Relay(name) if shot.relay(name)?.0.name == group => Some(aim(*rect)),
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
        let color = ink.mix(ink.group(from), ink.group(to), t);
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
            Key::Relay(name) => all.extend(relay(shot, name, *rect, cx)),
            _ => {}
        }
    }
    if let Some(reason) = shot.scene.nodes.reason() {
        all.push(
            at(Rect::new(8., TOP - 26., 700., 20.))
                .text_xs()
                .text_color(ink.unknown)
                .child(format!("ノードを読めていません: {reason}"))
                .into_any_element(),
        );
    }
    all
}

/// Clients, address and groups, the same in both pictures of places.
pub fn heads(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let mut all = Vec::new();
    if let Some(rect) = shot.rect(&Key::Clients) {
        // Beside them, because the lines leave at the bottom.
        let side = Rect::new(56., rect.y - 56., 0., rect.h);
        all.push(clients_label(shot, side, cx));
    }
    if let (Some(shared), Some(rect)) = (&shot.scene.map.shared, shot.rect(&Key::Address)) {
        all.push(address(shot, shared, rect, cx).into_any_element());
    }
    for (key, (rect, _)) in &shot.boxes {
        let Key::Group(name) = key else { continue };
        let Some(group) = shot.group(name) else {
            continue;
        };
        let serves = group.role == Role::Serving;
        let hue = shot.tint(key, name);
        let count = shot.counted(name).map_or_else(
            || "セッション数は不明".to_owned(),
            |count| format!("{count} セッション"),
        );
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
                                        .child(name.clone()),
                                )
                                .child(chip(
                                    group.role.label(),
                                    if serves { hue } else { ink.faint },
                                )),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .child(
                                    mono(short(&group.tag), cx)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(ink.faint),
                                )
                                .child(div().flex_shrink_0().child(count)),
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
    let parts: Vec<&str> = shot
        .scene
        .parts
        .iter()
        .filter(|part| part.nodes.iter().any(|node| node == name))
        .map(|part| part.name.as_str())
        .collect();
    let word = match known {
        Some(node) if !node.ready => Some(("Ready ではない", ink.bad)),
        // Whoever was there is leaving, and then it is free.
        Some(node) if is_empty && (node.free || !node.relays.is_empty()) => {
            Some(("空き", ink.good))
        }
        Some(_) if is_empty => Some(("リレーは置けない", ink.faint)),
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
                .children(parts.into_iter().map(|part| {
                    Icon::new(icons::part(part))
                        .size_3p5()
                        .flex_shrink_0()
                        .text_color(ink.text)
                })),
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

fn relay(shot: &Shot, name: &str, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let key = Key::Relay(name.to_owned());
    let (_, relay) = shot.relay(name)?;
    let count = match (relay.sessions, relay.state) {
        (_, State::Missing | State::Planned(Fate::Starts)) => String::new(),
        (Some(count), _) => format!("{count} セッション"),
        (None, _) => "セッション数は不明".to_owned(),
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
                            .child(Icon::new(IconName::RadioTower).size_3p5().flex_shrink_0())
                            .child(
                                mono(relay.name.clone(), cx)
                                    .text_size(px(10.5))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_start(),
                            )
                            .child(sign(relay.state, shot).flex_shrink_0()),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .text_size(px(10.5))
                            .child(div().font_semibold().child(count))
                            .child(div().text_color(ink.faint).child(relay.state.label())),
                    ),
            )
            .children(corner(shot, &key, rect))
            .into_any_element(),
    )
}
