//! The flow: who connects on the left, the ways in, the workloads that matter
//! in a lane each, and what those call at the right. The columns never move, so
//! that before, during and after look alike.

use std::{collections::BTreeSet, f32::consts::PI};

use cutover_core::{
    map::{Entry, Group, Role, State},
    object::ObjectId,
    scene::{Key, Mark, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    Amount, Frame, Shot, at, badge, called, counted, drawn,
    ink::{At, Curve, Pen, Rect, heap},
    lanes, mark_color, number, sign, state_color, sum, takes, tile, tiles, top_of,
};
use crate::draw::{chip, mono};

const HEAD: f32 = 40.;
const GAP: f32 = 34.;
const PART: (f32, f32) = (148., 48.);
const GATE: f32 = 68.;
/// The widest a band of clients gets.
const BAND: f32 = 46.;

/// How high the vessels of a group are: lower when there are many, or when
/// there is no level to read.
fn tank(group: &Group) -> f32 {
    if group.pods.len() > 8 || !group.is_measured {
        72.
    } else {
        96.
    }
}

/// The tiles that a lane calls, and the others.
fn sides(scene: &Scene) -> (Vec<&Group>, Vec<&Group>) {
    let called: BTreeSet<Key> = scene
        .links
        .iter()
        .filter(|(from, _)| matches!(from, Key::Group(id) if scene.front.contains(id)))
        .map(|(_, to)| drawn(scene, to))
        .collect();
    tiles(scene).partition(|group| called.contains(&Key::Group(group.id.clone())))
}

/// Next to the lanes an entry is about: between them, so that no band of
/// clients crosses it. The only one is about them all, and does not move when
/// it turns from one to another.
fn beside(scene: &Scene, entry: &Entry, frame: &Frame) -> f32 {
    let is_only = scene.map.entries.len() == 1;
    let all = lanes(scene).filter(|_| is_only).map(|group| &group.id);
    let turned = scene
        .turns
        .iter()
        .filter(|(from, _)| *from == entry.id)
        .map(|(_, id)| id);
    let ids: BTreeSet<&ObjectId> = entry.targets.iter().chain(turned).chain(all).collect();
    let mut lanes: Vec<Rect> = ids
        .into_iter()
        .filter_map(|id| frame.boxes.get(&Key::Group(id.clone())).copied())
        .collect();
    lanes.sort_by(|a, b| a.y.total_cmp(&b.y));
    match lanes.len() {
        0 => f32::MAX,
        1 => lanes[0].bottom() - 14.,
        count => lanes[count.div_ceil(2) - 1].bottom() + GAP / 2.,
    }
}

pub fn arrange(scene: &Scene, width: f32) -> Frame {
    let mut frame = Frame::default();
    let (needed, others) = sides(scene);
    let is_open = !scene.map.entries.is_empty()
        || scene
            .map
            .groups
            .iter()
            .any(|group| group.role == Role::Serving);
    let left = if is_open {
        (width * 0.41).max(330.)
    } else {
        18.
    };
    let right = if needed.is_empty() {
        width - 12.
    } else {
        width - PART.0 - 80.
    };
    let inner = right - left - 24.;
    let mut y = 12.;
    for group in lanes(scene) {
        let count = group.pods.len();
        let gap = 10.;
        let across = count.min(((inner + gap) / (68. + gap)) as usize).max(1);
        let wide = ((inner - gap * (across - 1) as f32) / across as f32).min(168.);
        let (rows, high) = (count.div_ceil(across), tank(group));
        let row = high + 22.;
        let height = HEAD + if count == 0 { 44. } else { rows as f32 * row } + 8.;
        frame.boxes.insert(
            Key::Group(group.id.clone()),
            Rect::new(left, y, right - left, height),
        );
        for (index, pod) in group.pods.iter().enumerate() {
            frame.boxes.insert(
                Key::Pod(pod.name.clone()),
                Rect::new(
                    left + 12. + (index % across) as f32 * (wide + gap),
                    y + HEAD + (index / across) as f32 * row,
                    wide,
                    high,
                ),
            );
        }
        y += height + GAP;
    }
    let mut bottom = (y - GAP).max(200.);
    let radius = if counted(scene).next().is_some() {
        (width * 0.06).clamp(46., 66.)
    } else {
        36.
    };
    // The middles of the entries, from the top, each clear of the others.
    let mut gates: Vec<(f32, &Entry)> = scene
        .map
        .entries
        .iter()
        .map(|entry| (beside(scene, entry, &frame), entry))
        .collect();
    gates.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    let step = GATE + 10.;
    let mut limit = 12. + GATE / 2. + step * gates.len().saturating_sub(1) as f32;
    bottom = bottom.max(limit + GATE / 2.);
    limit = bottom - GATE / 2.;
    for (middle, _) in gates.iter_mut().rev() {
        *middle = middle.min(limit);
        limit = *middle - step;
    }
    let mut free = 12. + GATE / 2.;
    let from = 18. + radius * 2. + 34.;
    let wide = (left - from - 52.).clamp(112., 176.);
    let (count, mut sum) = (gates.len(), 0.);
    for (middle, entry) in gates {
        let middle = middle.max(free);
        free = middle + step;
        sum += middle;
        frame.boxes.insert(
            Key::Entry(entry.id.clone()),
            Rect::new(from, middle - GATE / 2., wide, GATE),
        );
    }
    if is_open {
        // Level with the entries, as far as the words below find room.
        let half = bottom / 2. + 6.;
        let middle = if count == 0 { half } else { sum / count as f32 };
        let middle = middle.clamp(half.min(12. + radius), half.max(bottom - radius - 44.));
        frame.boxes.insert(
            Key::Clients,
            Rect::new(18., middle - radius, radius * 2., radius * 2.),
        );
    }
    bottom = bottom.max(12. + needed.len() as f32 * (PART.1 + 12.));
    let step = (bottom - 12.) / needed.len().max(1) as f32;
    for (index, group) in needed.iter().enumerate() {
        frame.boxes.insert(
            Key::Group(group.id.clone()),
            Rect::new(
                width - PART.0 - 16.,
                12. + step * (index as f32 + 0.5) - PART.1 / 2.,
                PART.0,
                PART.1,
            ),
        );
    }
    frame.height = bottom + 12.;
    if !others.is_empty() {
        let across = (((width - 16.) / (PART.0 + 14.)) as usize).max(1);
        let top = bottom + 58.;
        for (index, group) in others.iter().enumerate() {
            frame.boxes.insert(
                Key::Group(group.id.clone()),
                Rect::new(
                    18. + (index % across) as f32 * (PART.0 + 14.),
                    top + (index / across) as f32 * (PART.1 + 12.),
                    PART.0,
                    PART.1,
                ),
            );
        }
        frame.height = top + others.len().div_ceil(across) as f32 * (PART.1 + 12.) + 4.;
    }
    frame
}

/// The band of clients of each lane, whose width is `None` when nobody could
/// count them. A lane that nobody counts has no band.
fn bands(shot: &Shot) -> Vec<(ObjectId, Curve, Option<f32>)> {
    let Some(clients) = shot.rect(&Key::Clients) else {
        return Vec::new();
    };
    let total = shot.scale();
    let lanes: Vec<(&Group, Amount, Rect)> = shot
        .amounts()
        .filter_map(|(group, amount)| {
            Some((group, amount, shot.rect(&Key::Group(group.id.clone()))?))
        })
        .collect();
    let last = lanes.len().saturating_sub(1) as f32 / 2.;
    let is_only = lanes.len() == 1;
    lanes
        .into_iter()
        .enumerate()
        .map(|(index, (group, amount, lane))| {
            let width = match amount {
                Amount::Known(count) if count > 0.05 => Some((count / total * BAND).max(2.)),
                Amount::Known(_) | Amount::NotCounted => Some(0.),
                Amount::Unknown => None,
            };
            // They leave the clients one above the other.
            let side = match is_only {
                // Around the entry, which is in the middle.
                true if lane.middle().1 > clients.middle().1 => 1.,
                true => -1.,
                false => (index as f32 - last) / last,
            };
            let from = At(
                clients.middle().0 + clients.w / 2. * (1. - side.abs() * 0.4),
                clients.middle().1 + side * clients.w * 0.36,
            );
            // Into the row of vessels, clear of the entry in the middle.
            let to = At(lane.x, lane.y + (HEAD + 46.).min(lane.h * 0.55));
            (group.id.clone(), Curve::level(from, to), width)
        })
        .collect()
}

fn door(lane: Rect, gate: Rect) -> At {
    // The side of the lane that is nearer to the entry.
    let near = if lane.middle().1 < gate.middle().1 {
        lane.bottom() - 16.
    } else {
        lane.y + 16.
    };
    At(lane.x - 5., near)
}

pub fn paint(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    links(shot, pen);
    let bands = bands(shot);
    for (id, curve, width) in &bands {
        let key = Key::Group(id.clone());
        let hue = shot.tint(&key, id);
        let alpha = shot.boxes.get(&key).map_or(0., |(_, alpha)| *alpha);
        match width {
            // Nobody knows how many, so no width may say so.
            None => pen.curve(*curve, 2., ink.unknown.opacity(0.8 * alpha), Some(5.)),
            Some(width) if *width > 0. => {
                pen.band(*curve, *width, *width, hue.opacity(0.2 * alpha));
                let count = (2. + width / 5.) as usize;
                for (index, t) in shot.stream(count, 5.).into_iter().enumerate() {
                    let at = curve.at(t);
                    // Spread over the band, always in the same places.
                    let spread = ((index * 37 % 11) as f32 / 10. - 0.5) * (width - 5.).max(0.);
                    let edge = (t * 8.).min((1. - t) * 8.).min(1.);
                    pen.dot(At(at.0, at.1 + spread), 2.2, hue.opacity(alpha * edge));
                }
            }
            Some(_) => {}
        }
    }
    gates(shot, pen);
    paint_lanes(shot, pen);
    clients(shot, pen);
    for (from, to, t) in shot.travellers() {
        let find = |id: &ObjectId| bands.iter().find(|(band, ..)| band == id);
        let (Some((_, back, _)), Some((_, on, _))) = (find(from), find(to)) else {
            continue;
        };
        // Back to where the client is, and then to the other group.
        let at = if t < 0.5 {
            back.at(1. - t * 2.)
        } else {
            on.at(t * 2. - 1.)
        };
        let color = ink.mix(shot.hue(from), shot.hue(to), (t - 0.35) * 3.3);
        pen.dot(at, 6.5, color.opacity(0.25));
        pen.dot(at, 3.6, color);
    }
}

fn links(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    let is_lane = |key: &Key| matches!(key, Key::Group(id) if shot.scene.front.contains(id));
    for (from, to) in &shot.scene.links {
        let (from, to) = (&drawn(&shot.scene, from), &drawn(&shot.scene, to));
        let (Some(a), Some(b)) = (shot.rect(from), shot.rect(to)) else {
            continue;
        };
        let curve = if is_lane(from) && b.x >= a.right() {
            Curve::level(a.right_middle(), At(b.x - 5., b.middle().1))
        } else if is_lane(to) && b.right() <= a.x {
            Curve::level(a.left_middle(), At(b.right() + 5., b.middle().1))
        } else if b.y >= a.bottom() {
            Curve::upright(At(a.middle().0, a.bottom()), At(b.middle().0, b.y - 5.))
        } else if a.y >= b.bottom() {
            Curve::upright(top_of(a), At(b.middle().0, b.bottom() + 5.))
        } else {
            // Neighbours in the row below: around the top.
            Curve::over(top_of(a), top_of(b), 18.)
        };
        let is_new = [from, to]
            .iter()
            .any(|key| shot.scene.mark(key) == Some(Mark::Adds));
        let color = if is_new { ink.good } else { ink.faint };
        let alpha = shot.alpha(from).min(shot.alpha(to));
        pen.curve(
            curve,
            1.2,
            color.opacity(0.55 * alpha),
            is_new.then_some(4.),
        );
        let (end, before) = (curve.at(1.), curve.at(0.94));
        let angle = (end.1 - before.1).atan2(end.0 - before.0);
        pen.head(end, angle, 6., color.opacity(0.8 * alpha));
    }
}

/// Where the entries send new connections.
fn gates(shot: &Shot, pen: &mut Pen) {
    for (key, (gate, alpha)) in &shot.boxes {
        if let Key::Entry(id) = key
            && let Some(entry) = shot.entry(id)
        {
            self::gate(shot, entry, *gate, *alpha, pen);
        }
    }
}

fn gate(shot: &Shot, entry: &Entry, gate: Rect, alpha: f32, pen: &mut Pen) {
    let ink = &shot.ink;
    if let Some(clients) = shot.rect(&Key::Clients) {
        let approach = Curve::level(
            At(clients.right() + 4., clients.middle().1),
            At(gate.x - 4., gate.middle().1),
        );
        pen.curve(approach, 1.6, ink.faint.opacity(0.7 * alpha), Some(4.));
    }
    let way = |lane: Rect| Curve::level(At(gate.right(), gate.middle().1), door(lane, gate));
    for (from, id) in &shot.scene.turns {
        if *from == entry.id
            && let Some(lane) = shot.rect(&Key::Group(id.clone()))
        {
            pen.curve(way(lane), 3., ink.faint.opacity(0.45), Some(6.));
        }
    }
    for (group, is_open) in shot.targets(entry) {
        let Some(lane) = shot.rect(&Key::Group(group.id.clone())) else {
            continue;
        };
        let way = way(lane);
        if is_open {
            let color = shot.hue(&group.id);
            pen.curve(way, 5., color.opacity(0.35 * alpha), None);
            for t in shot.stream(3, 1.6) {
                let (here, ahead) = (way.at(t), way.at((t + 0.03).min(1.)));
                let angle = (ahead.1 - here.1).atan2(ahead.0 - here.0);
                let fade = (t * 5.).min((1. - t) * 5.).min(1.);
                pen.head(here, angle, 9., color.opacity(alpha * fade));
            }
            let (end, before) = (way.at(1.), way.at(0.95));
            pen.head(
                end,
                (end.1 - before.1).atan2(end.0 - before.0),
                13.,
                color.opacity(alpha),
            );
        } else {
            // It leads there, but nobody answers.
            pen.curve(way, 3., ink.bad.opacity(0.8 * alpha), Some(6.));
            let stop = way.at(0.62);
            for turn in [PI / 4., -PI / 4.] {
                let (x, y) = (turn.cos() * 8., turn.sin() * 8.);
                pen.line(
                    &[At(stop.0 - x, stop.1 - y), At(stop.0 + x, stop.1 + y)],
                    3.,
                    ink.bad.opacity(alpha),
                    None,
                );
            }
        }
    }
}

fn paint_lanes(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (key, (rect, _)) in &shot.boxes {
        let Key::Group(id) = key else { continue };
        let Some(group) = shot.lane(id) else {
            continue;
        };
        let alpha = shot.alpha(key);
        let hue = shot.tint(key, id);
        let serves = group.role == Role::Serving;
        pen.plate(*rect, 12., ink.paper);
        pen.plate(
            *rect,
            12.,
            if serves {
                hue.opacity(0.08 * alpha)
            } else {
                ink.fill.opacity(0.35 * alpha)
            },
        );
        let edge = if serves { hue } else { ink.line };
        pen.frame(
            *rect,
            12.,
            if serves { 2. } else { 1. },
            edge.opacity(alpha),
            !matches!(group.role, Role::Serving | Role::Internal),
        );
    }
    for (key, (rect, _)) in &shot.boxes {
        let Key::Pod(name) = key else { continue };
        let Some((_, pod)) = shot.pod(name) else {
            continue;
        };
        vessel(shot, name, *rect, pen);
        if pod.state == State::Draining && !shot.is_still {
            // It empties toward the clients.
            for t in shot.stream(3, 1.2) {
                pen.dot(
                    At(rect.x - 2. - t * 12., rect.y + rect.h * 0.7),
                    2.,
                    ink.warn.opacity(1. - t),
                );
            }
        }
    }
}

/// A Pod as a vessel, as full as what is counted for it.
fn vessel(shot: &Shot, name: &str, rect: Rect, pen: &mut Pen) {
    let ink = &shot.ink;
    let Some((_, pod)) = shot.pod(name) else {
        return;
    };
    let (state, hue) = (pod.state, shot.pod_hue(name));
    let key = Key::Pod(name.to_owned());
    let alpha = shot.alpha(&key);
    pen.plate(rect, 9., ink.paper.opacity(alpha.max(0.6)));
    let (coming, leaving) = (state.is_coming(), state.is_leaving());
    match shot.amount(name) {
        Amount::Known(count) => {
            let phase = if shot.is_still {
                0.
            } else {
                shot.clock + rect.x * 0.05
            };
            let strength = if leaving { 0.3 } else { 0.42 };
            pen.liquid(
                rect.inset(3.),
                count / shot.most() * 0.92,
                phase,
                hue.opacity(strength * alpha),
            );
        }
        Amount::Unknown if !coming => pen.plate(
            rect.inset(3.),
            6.,
            pattern_slash(ink.unknown.opacity(0.35 * alpha), 1.5, 7.),
        ),
        Amount::Unknown => {}
        // Only whose it is, and of which version.
        Amount::NotCounted => {
            let strength = if coming || leaving { 0.06 } else { 0.18 };
            pen.plate(rect.inset(3.), 6., hue.opacity(strength * alpha));
        }
    }
    if leaving {
        pen.plate(
            rect.inset(3.),
            6.,
            pattern_slash(state_color(state, ink).opacity(0.22 * alpha), 1.5, 8.),
        );
    }
    let mark = shot.scene.mark(&key);
    let color = match (state, mark) {
        (State::Problem, _) => ink.bad,
        (_, Some(mark)) => mark_color(mark, ink),
        (State::Draining, _) => ink.warn,
        (State::Starting, _) => ink.info,
        _ => ink.line,
    };
    let strong = mark.is_some() || !matches!(state, State::Ready | State::Planned(_));
    pen.frame(
        rect,
        9.,
        if strong { 2. } else { 1. },
        color.opacity(alpha),
        coming || leaving,
    );
    if state == State::Problem && !shot.is_still {
        let beat = (shot.clock * 1.2).fract();
        let around = rect.inset(-beat * 9.);
        pen.frame(
            around,
            9. + beat * 9.,
            2.,
            ink.bad.opacity(1. - beat),
            false,
        );
    }
}

/// One dot for every client, or for a round number of them.
fn clients(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    let Some(rect) = shot.rect(&Key::Clients) else {
        return;
    };
    let (middle, radius) = (rect.middle(), rect.w / 2.);
    pen.dot(middle, radius, ink.paper);
    pen.dot(middle, radius, ink.fill.opacity(0.5));
    let total = match shot.total() {
        Amount::Known(total) => total,
        Amount::Unknown => return pen.ring(middle, radius, 2., ink.unknown),
        Amount::NotCounted => return pen.ring(middle, radius, 1., ink.line),
    };
    pen.ring(middle, radius, 1., ink.line);
    let per = per_dot(total);
    let dots: Vec<(Hsla, f32)> = shot.crowd().collect();
    let count = (dots.iter().map(|(_, count)| count).sum::<f32>() / per).round() as usize;
    let size = (radius * 0.72 / (count.max(1) as f32).sqrt()).clamp(1.6, 7.);
    let mut index = 0;
    let mut upto = 0.;
    for (color, share) in dots {
        upto += share / per;
        while index < count && (index as f32) < upto.round() {
            let spot = heap(index, count, radius - size - 5.);
            let sway = if shot.is_still {
                0.
            } else {
                (shot.clock * 1.3 + index as f32).sin() * 0.8
            };
            pen.dot(At(middle.0 + spot.0 + sway, middle.1 + spot.1), size, color);
            index += 1;
        }
    }
}

/// How many clients a dot stands for.
pub fn per_dot(total: f32) -> f32 {
    [1., 5., 10., 50., 100., 500., 1000., 10_000.]
        .into_iter()
        .find(|per| total / per <= 160.)
        .unwrap_or(100_000.)
}

pub fn labels(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let mut all: Vec<AnyElement> = Vec::new();
    if let Some(rect) = shot.rect(&Key::Clients) {
        all.extend(clients_label(shot, rect, rect, cx));
    }
    for (key, (rect, _)) in &shot.boxes {
        match key {
            Key::Entry(id) => all.extend(entry(shot, id, *rect, cx)),
            Key::Group(id) => {
                if let Some(group) = shot.lane(id) {
                    all.push(lane_head(shot, group, *rect, cx));
                } else if let Some(group) = shot.group(id) {
                    all.push(
                        at(*rect)
                            .opacity(shot.alpha(key))
                            .child(tile(group, shot, cx))
                            .children(corner(shot, key))
                            .into_any_element(),
                    );
                }
            }
            Key::Pod(name) => all.extend(vessel_label(shot, name, *rect, cx)),
            _ => {}
        }
    }
    let (needed, others) = sides(&shot.scene);
    let title = |text: &'static str, x: f32, y: f32| {
        at(Rect::new(x, y, 220., 16.))
            .flex()
            .text_xs()
            .text_color(ink.faint)
            // The lines pass behind it.
            .child(div().pr_1().bg(ink.paper).child(text))
            .into_any_element()
    };
    let first = |groups: &[&Group]| shot.rect(&Key::Group(groups.first()?.id.clone()));
    if let Some(rect) = first(&others) {
        all.push(title("ほかのワークロード", 18., rect.y - 22.));
    }
    if let Some(rect) = first(&needed) {
        all.push(title("呼び出し先", rect.x, rect.y - 20.));
    }
    if shot.scene.map.groups.is_empty() {
        all.push(title("動いているものはありません", 330., 90.));
    }
    all
}

/// The sign of a change, at the top right.
pub fn corner(shot: &Shot, key: &Key) -> Option<Div> {
    let mark = shot.scene.mark(key)?;
    Some(
        div()
            .absolute()
            .right(px(-8.))
            .top(px(-9.))
            .child(badge(mark, &shot.ink)),
    )
}

/// What the circle of clients is, under `rect`. Where nothing is counted, it
/// has a sign instead of dots.
pub fn clients_label(shot: &Shot, circle: Rect, rect: Rect, cx: &App) -> Vec<AnyElement> {
    let total = shot.counted_all();
    let per = total.flatten().map_or(1., |total| per_dot(total as f32));
    let sign = total.is_none().then(|| {
        at(circle)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Users)
                    .size_6()
                    .text_color(shot.ink.faint),
            )
            .into_any_element()
    });
    let label = at(Rect::new(
        rect.middle().0 - 70.,
        rect.bottom() + 6.,
        140.,
        50.,
    ))
    .flex()
    .flex_col()
    .items_center()
    .child(
        h_flex()
            .gap_1()
            .when(total.is_some(), |row| {
                row.child(Icon::new(IconName::Users).size_3p5())
            })
            .child(div().text_xs().child("接続元")),
    )
    .children(total.map(|total| {
        div()
            .text_sm()
            .font_semibold()
            .whitespace_nowrap()
            .child(shot.told(total))
    }))
    .when(per > 1., |label| {
        label.child(
            div()
                .text_size(px(10.))
                .whitespace_nowrap()
                .text_color(cx.theme().muted_foreground)
                .child(format!("点 1 つが {per:.0}")),
        )
    })
    .into_any_element();
    sign.into_iter().chain([label]).collect()
}

/// A way in: what people type, what it is in the cluster, and its address.
pub fn entry(shot: &Shot, id: &ObjectId, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let entry = shot.entry(id)?;
    let key = Key::Entry(id.clone());
    let is_open = shot.targets(entry).iter().any(|(_, is_open)| *is_open);
    let edge = if let Some(mark) = shot.scene.mark(&key) {
        mark_color(mark, ink)
    } else if is_open {
        ink.line
    } else {
        ink.bad
    };
    let name = match &entry.hosts[..] {
        [] => id.name.clone(),
        [host] => host.clone(),
        [host, more @ ..] => format!("{host} ほか {}", more.len()),
    };
    let ports: Vec<String> = entry.ports.iter().map(ToString::to_string).collect();
    Some(
        at(rect)
            .opacity(shot.alpha(&key))
            .child(
                v_flex()
                    .size_full()
                    .justify_center()
                    .px_3()
                    .gap_0p5()
                    .rounded_xl()
                    .border_2()
                    .border_color(edge)
                    .bg(cx.theme().background)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(
                                Icon::new(if entry.is_outside {
                                    IconName::Globe
                                } else {
                                    IconName::LogIn
                                })
                                .size_4()
                                .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_semibold()
                                    .child(name),
                            ),
                    )
                    .child(
                        mono(format!("{}:{}", id.kind, ports.join(",")), cx)
                            .text_size(px(10.))
                            .truncate()
                            .text_color(ink.faint),
                    )
                    .children(entry.addresses.first().map(|address| {
                        mono(address.to_string(), cx)
                            .text_size(px(10.))
                            .truncate()
                            .text_color(ink.faint)
                    })),
            )
            .children(corner(shot, &key))
            .into_any_element(),
    )
}

fn lane_head(shot: &Shot, group: &Group, rect: Rect, cx: &App) -> AnyElement {
    let ink = &shot.ink;
    let key = Key::Group(group.id.clone());
    let hue = shot.tint(&key, &group.id);
    let serves = group.role == Role::Serving;
    let old = shot.old.map.group(&group.id).into_iter();
    let is_emptying = old
        .flat_map(|old| &old.pods)
        .any(|pod| shot.boxes.contains_key(&Key::Pod(pod.name.clone())));
    at(rect)
        .opacity(shot.alpha(&key))
        .child(
            h_flex()
                .h(px(HEAD - 4.))
                .px_3()
                .gap_2()
                .child(div().flex_shrink_0().size_2p5().rounded_sm().bg(hue))
                .child(
                    div()
                        .min_w(px(40.))
                        .truncate()
                        .text_sm()
                        .font_semibold()
                        .child(group.name().to_owned()),
                )
                .child(
                    mono(group.tag.clone(), cx)
                        .min_w_0()
                        .truncate()
                        .text_color(ink.faint),
                )
                .child(div().flex_1())
                .children(sum(group).map(|sum| div().flex_shrink_0().text_xs().child(sum)))
                .child(chip(
                    group.role.label(),
                    if serves { hue } else { ink.faint },
                )),
        )
        .when(group.pods.is_empty() && !is_emptying, |lane| {
            lane.child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(ink.faint)
                    .child("Pod はありません"),
            )
        })
        .into_any_element()
}

fn vessel_label(shot: &Shot, name: &str, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let key = Key::Pod(name.to_owned());
    let (group, pod) = shot.pod(name)?;
    let count = number(group, pod);
    let is_open = pod.state.is_coming() || shot.scene.nodes.known().is_some();
    let node = pod.node.clone().unwrap_or_else(|| {
        if is_open {
            "ノード未定"
        } else {
            "ノード不明"
        }
        .to_owned()
    });
    let small = rect.w < 90.;
    let state = pod.state.label();
    let line = |text: String| {
        div()
            .max_w_full()
            .truncate()
            .text_size(px(10.))
            .text_color(ink.faint)
            .child(text)
    };
    let body = v_flex().flex_1().min_w_0().items_center().justify_center();
    let body = match &count {
        Some(count) => {
            // As large as the number fits.
            let digits = count.chars().count().max(1) as f32;
            let size = ((rect.w - 14.) / (digits * 0.64)).min(rect.h * 0.27);
            body.child(
                div()
                    .text_size(px(size))
                    .whitespace_nowrap()
                    .line_height(relative(1.1))
                    .font_semibold()
                    .child(count.clone()),
            )
            .child(line(state.to_owned()))
        }
        None => body.child(div().text_xs().whitespace_nowrap().child(state)),
    };
    Some(
        at(Rect::new(rect.x, rect.y, rect.w, rect.h + 20.))
            .opacity(shot.alpha(&key))
            .child(
                v_flex()
                    .h(px(rect.h))
                    .px_2()
                    .py_1p5()
                    .child(
                        h_flex()
                            .gap_1()
                            .when(!small, |head| {
                                head.child(
                                    Icon::new(IconName::Container).size_3p5().flex_shrink_0(),
                                )
                            })
                            .child(
                                mono(called(pod, rect.w - 58.), cx)
                                    .text_size(px(10.5))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(sign(pod.state, shot).flex_shrink_0()),
                    )
                    .child(body.when(pod.is_old, |body| {
                        body.child(line(format!("前の版 {}", pod.tag)))
                    })),
            )
            .child(
                h_flex()
                    .h(px(20.))
                    .gap_1()
                    .text_color(ink.faint)
                    .child(Icon::new(IconName::Server).size_3().flex_shrink_0())
                    .child(
                        mono(node, cx)
                            .text_size(px(10.))
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_start(),
                    ),
            )
            .children(corner(shot, &key))
            .into_any_element(),
    )
}

/// Used by the other looks as well: whether an arrow may point there.
pub fn is_target(shot: &Shot, entry: &Entry, id: &ObjectId, state: State) -> bool {
    takes(state)
        && shot
            .targets(entry)
            .iter()
            .any(|(target, _)| target.id == *id)
}
