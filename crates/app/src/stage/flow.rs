//! The picture: who connects on the left, the ways in, and then the workloads,
//! each to the right of what calls it. Below stands where all of it runs. As
//! far as it can, everything keeps to the room on the screen, and a thing is in
//! the same place before, during and after a change.

use std::{collections::BTreeSet, f32::consts::PI};

use bicuspid_core::{
    assess::Fate,
    map::{Entry, Group, Replica, Role, State},
    object::ObjectId,
    scene::{Key, Mark, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    Amount, Frame, Shot, at, badge, called,
    floor::{self, Grain},
    ink::{At, Curve, Pen, Rect, heap},
    mark_color, number, sign, standing, state_color, sum, tile, top_of,
};
use crate::draw::mono;

/// Above everything, for what is said of the picture as a whole.
const TOP: f32 = 30.;
const HEAD: f32 = 46.;
const GAP: f32 = 26.;
const GATE: f32 = 62.;
const TILE: f32 = 48.;
/// Between the Pods of a group.
const SLIT: f32 = 6.;
/// Less than this has no room for words.
const WORDS: f32 = 30.;
/// The widest a band of clients gets.
const BAND: f32 = 36.;
/// The narrowest column.
const COLUMN: f32 = 140.;
/// So many groups stand below each other while there is room beside them.
const STACK: usize = 6;

/// How high a Pod is, in the groups at issue and in the others. Without a
/// height, a group is a tile with a light for every Pod. The first one that
/// fits the screen is taken. In the last one the nodes lose their names.
pub const FITS: [(f32, Option<f32>); 6] = [
    (92., Some(60.)),
    (66., Some(46.)),
    (46., Some(46.)),
    (46., None),
    (20., None),
    (20., None),
];

/// The groups in columns, each to the right of those that call it.
fn columns(scene: &Scene, most: usize) -> Vec<Vec<&Group>> {
    let groups = &scene.map.groups;
    let count = groups.len();
    let find = |key: &Key| {
        groups.iter().position(|group| match key {
            Key::Group(id) => group.id == *id,
            Key::Pod(name) => group.pods.iter().any(|pod| pod.name == *name),
            _ => false,
        })
    };
    let mut calls = vec![Vec::new(); count];
    for (from, to) in &scene.links {
        if let (Some(from), Some(to)) = (find(from), find(to))
            && from != to
        {
            calls[from].push(to);
        }
    }
    // Callers before what they call. Of a circle, one call goes back.
    let mut order = Vec::new();
    let mut seen = vec![false; count];
    for start in 0..count {
        let mut path = vec![(start, 0)];
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        while let Some((group, next)) = path.last_mut() {
            if let Some(to) = calls[*group].get(*next).copied() {
                *next += 1;
                if !std::mem::replace(&mut seen[to], true) {
                    path.push((to, 0));
                }
            } else {
                order.push(*group);
                path.pop();
            }
        }
    }
    order.reverse();
    let mut turn = vec![0; count];
    for (index, group) in order.iter().enumerate() {
        turn[*group] = index;
    }
    let mut rank = vec![0usize; count];
    let mut is_called = vec![false; count];
    for from in &order {
        for to in calls[*from].iter().filter(|to| turn[**to] > turn[*from]) {
            rank[*to] = rank[*to].max(rank[*from] + 1);
            is_called[*to] = true;
        }
    }
    let last = rank.iter().copied().max().unwrap_or(0);
    // What works on its own stands next to what it calls, or behind the rest.
    let has_way_in = !scene.map.entries.is_empty();
    for index in (0..count).filter(|index| !is_called[*index]) {
        if groups[index].role == Role::Internal && has_way_in {
            let nearest = calls[index].iter().map(|to| rank[*to]).min();
            rank[index] = nearest
                .map_or(last, |nearest| nearest.saturating_sub(1))
                .max(1);
        }
    }
    let mut columns = vec![Vec::new(); most.max(1)];
    let is_flat = rank.iter().all(|rank| *rank == 0) && !has_way_in;
    for (index, rank) in rank.into_iter().enumerate() {
        let column = if is_flat { index } else { rank.min(most - 1) };
        columns[column % most].push(index);
    }
    columns.retain(|column| !column.is_empty());
    // Level with its callers, so that few lines cross.
    let mut height = vec![1.; count];
    for column in &mut columns {
        column.sort_by(|a, b| {
            let level = |index: usize| {
                let callers = (0..count).filter(|from| calls[*from].contains(&index));
                let levels: Vec<f32> = callers
                    .filter(|from| turn[*from] < turn[index])
                    .map(|from| height[from])
                    .collect();
                match levels.len() {
                    0 => 1.,
                    count => levels.iter().sum::<f32>() / count as f32,
                }
            };
            level(*a).total_cmp(&level(*b)).then(a.cmp(b))
        });
        let count = column.len() as f32;
        for (index, group) in column.iter().enumerate() {
            height[*group] = (index as f32 + 0.5) / count;
        }
    }
    // As low as the free columns allow.
    let parts = |size: usize| columns.iter().map(move |all| all.len().div_ceil(size));
    let size = (STACK..count).find(|size| parts(*size).sum::<usize>() <= most);
    let size = size.unwrap_or(count.max(STACK));
    let columns = columns.iter().flat_map(|column| column.chunks(size));
    let group = |index: &usize| &groups[*index];
    columns
        .map(|column| column.iter().map(group).collect())
        .collect()
}

/// How the Pods of a group stand: how many side by side, and how large.
struct Grid {
    across: usize,
    wide: f32,
    high: f32,
}

fn grid(scene: &Scene, group: &Group, fit: usize, wide: f32) -> Option<Grid> {
    let (front, others) = FITS[fit];
    let high = if scene.front.contains(&group.id) {
        front
    } else {
        others?
    };
    let (least, most) = if high < WORDS {
        (20., 28.)
    } else {
        (55., 170.)
    };
    let inner = wide - 20.;
    let across = ((inner + SLIT) / (least + SLIT)) as usize;
    let across = across.min(group.pods.len()).max(1);
    let wide = ((inner - SLIT * (across - 1) as f32) / across as f32).min(most);
    Some(Grid { across, wide, high })
}

fn height(group: &Group, grid: Option<&Grid>) -> f32 {
    match grid {
        None => TILE,
        Some(_) if group.pods.is_empty() => HEAD + 26.,
        Some(grid) => {
            let rows = group.pods.len().div_ceil(grid.across) as f32;
            HEAD + rows * (grid.high + SLIT) + 4.
        }
    }
}

/// Next to the groups an entry is about: between them, so that no band of
/// clients crosses it. The only one is about them all, and does not move when
/// it turns from one to another.
fn beside(scene: &Scene, entry: &Entry, frame: &Frame) -> f32 {
    let all: &[Entry] = &scene.map.entries;
    let is_only = all.len() == 1;
    let outer = scene.map.groups.iter();
    let outer = outer.filter(|group| is_only && group.role != Role::Internal);
    let turned = scene
        .turns
        .iter()
        .filter(|(from, _)| *from == entry.id)
        .map(|(_, id)| id);
    let mut ids: Vec<&ObjectId> = entry.targets.iter().chain(turned).collect();
    ids.extend(outer.map(|group| &group.id));
    ids.sort();
    ids.dedup();
    let mut lanes: Vec<Rect> = ids
        .into_iter()
        .filter_map(|id| frame.boxes.get(&Key::Group(id.clone())).copied())
        .collect();
    lanes.sort_by(|a, b| a.y.total_cmp(&b.y));
    match lanes.len() {
        0 => f32::MAX,
        1 => lanes[0].bottom() + 8.,
        count => lanes[count.div_ceil(2) - 1].bottom() + GAP / 2.,
    }
}

/// The densest arrangement that is needed for `room`, beginning with `fit`.
pub fn arrange(scene: &Scene, width: f32, room: f32, fit: usize) -> Frame {
    let mut frame = Frame::default();
    for fit in fit.min(FITS.len() - 1)..FITS.len() {
        frame = lay(scene, width, room, fit, true);
        if frame.height <= room {
            break;
        }
    }
    frame
}

/// Only the groups and how one reaches them.
pub fn brief(scene: &Scene, width: f32) -> Frame {
    lay(scene, width, 0., 3, false)
}

fn lay(scene: &Scene, width: f32, room: f32, fit: usize, has_floor: bool) -> Frame {
    let mut frame = Frame {
        fit,
        ..Frame::default()
    };
    let is_open = !scene.map.entries.is_empty()
        || scene
            .map
            .groups
            .iter()
            .any(|group| group.role == Role::Serving);
    let across = (width * 0.1).clamp(72., 108.);
    let gate = (width * 0.145).clamp(112., 158.);
    let from = 8. + across + 30.;
    let left = if is_open {
        from + gate + (width * 0.095).clamp(48., 106.)
    } else {
        8.
    };
    let inner = width - left - 8.;
    let gap = (width * 0.04).clamp(28., 46.);
    let columns = columns(scene, (((inner + gap) / (COLUMN + gap)) as usize).max(1));
    let count = columns.len().max(1) as f32;
    let wide = ((inner - gap * (count - 1.)) / count).min(380.);
    let gap = ((inner - wide * count) / (count - 1.).max(1.)).min(120.);
    let grids: Vec<Vec<(&Group, Option<Grid>)>> = columns
        .into_iter()
        .map(|column| {
            let grid = |group| (group, grid(scene, group, fit, wide));
            column.into_iter().map(grid).collect()
        })
        .collect();
    let tall = |column: &[(&Group, Option<Grid>)]| {
        let all = column
            .iter()
            .map(|(group, grid)| height(group, grid.as_ref()));
        all.sum::<f32>() + GAP * (column.len().max(1) - 1) as f32
    };
    let step = GATE + 12.;
    let gates = scene.map.entries.len();
    let mut region = grids.iter().map(|column| tall(column)).fold(150., f32::max);
    region = region.max(step * gates as f32);
    if is_open {
        region = region.max(across + 60.);
    }
    let floor = if has_floor {
        floor::arrange(scene, width, Grain::of(fit))
    } else {
        floor::Floor::default()
    };
    let needed = TOP + region + 24. + floor.height;
    // Airy when there is room for it, but one picture and not two.
    region += (room - needed).clamp(0., 220.);
    let low = TOP + region;
    for (index, column) in grids.iter().enumerate() {
        let x = left + index as f32 * (wide + gap);
        let mut y = TOP + (region - tall(column)) / 2.;
        for (group, grid) in column {
            let high = height(group, grid.as_ref());
            let card = Rect::new(x, y, wide, high);
            y += high + GAP;
            frame.boxes.insert(Key::Group(group.id.clone()), card);
            let Some(grid) = grid else {
                frame.tiles.insert(group.id.clone());
                continue;
            };
            for (index, pod) in group.pods.iter().enumerate() {
                frame.boxes.insert(
                    Key::Pod(pod.name.clone()),
                    Rect::new(
                        x + 10. + (index % grid.across) as f32 * (grid.wide + SLIT),
                        card.y + HEAD + (index / grid.across) as f32 * (grid.high + SLIT),
                        grid.wide,
                        grid.high,
                    ),
                );
            }
        }
    }
    // The middles of the entries, from the top, each clear of the others.
    let mut middles: Vec<(f32, &Entry)> = scene
        .map
        .entries
        .iter()
        .map(|entry| (beside(scene, entry, &frame), entry))
        .collect();
    middles.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    let mut limit = low - GATE / 2.;
    for (middle, _) in middles.iter_mut().rev() {
        *middle = middle.min(limit);
        limit = *middle - step;
    }
    let mut free = TOP + GATE / 2.;
    let mut sum = 0.;
    for (middle, entry) in middles {
        let middle = middle.max(free);
        free = middle + step;
        sum += middle;
        frame.boxes.insert(
            Key::Entry(entry.id.clone()),
            Rect::new(from, middle - GATE / 2., gate, GATE),
        );
    }
    if is_open {
        // Level with the entries, as far as the words below find room.
        let radius = across / 2.;
        let middle = if gates == 0 {
            TOP + region / 2.
        } else {
            sum / gates as f32
        };
        let middle = middle.min(low - radius - 50.).max(TOP + radius);
        frame
            .boxes
            .insert(Key::Clients, Rect::new(8., middle - radius, across, across));
    }
    frame.height = low + 24. + floor.height;
    for (key, rect) in floor.boxes {
        let rect = Rect::new(rect.x, rect.y + low + 24., rect.w, rect.h);
        frame.boxes.insert(key, rect);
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
                // Around the entry, which is below.
                true if lane.middle().1 > clients.bottom() => 1.,
                true => -1.,
                false => (index as f32 - last) / last,
            };
            // Out of the circle, and at once clear of the entry in the middle.
            let from = At(
                clients.middle().0,
                clients.middle().1 + side * clients.w * 0.31,
            );
            let row = (lane.h - HEAD).min(92.) * 0.45;
            let to = At(lane.x, lane.y + HEAD + row);
            (group.id.clone(), Curve::soon(from, to), width)
        })
        .collect()
}

/// Where an entry's ways to the groups part, when it has more than one.
fn fork(gate: Rect) -> At {
    At(gate.right() + 14., gate.middle().1)
}

fn way(gate: Rect, lane: Rect) -> Curve {
    // The side of the lane that is nearer to the entry.
    let near = if lane.middle().1 < gate.middle().1 {
        lane.bottom() - 16.
    } else {
        lane.y + 16.
    };
    Curve::level(fork(gate), At(lane.x - 5., near))
}

/// What nobody has seen yet lies on squared paper.
fn blueprint(shot: &Shot, pen: &mut Pen) {
    let color = shot.ink.info;
    let step = 26.;
    let (columns, rows) = ((shot.width / step) as usize, (shot.height / step) as usize);
    for index in 1..=columns {
        let x = index as f32 * step;
        pen.plate(Rect::new(x, 0., 1., shot.height), 0., color.opacity(0.06));
    }
    for index in 1..=rows {
        let y = index as f32 * step;
        pen.plate(Rect::new(0., y, shot.width, 1.), 0., color.opacity(0.06));
    }
    let edge = Rect::new(1., 1., shot.width - 2., shot.height - 2.);
    pen.frame(edge, 10., 1.5, color.opacity(0.7), true);
}

pub fn paint(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    if shot.is_expected {
        blueprint(shot, pen);
    }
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
    floor::paint(shot, pen);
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
    // A Pod that is called by its own name stands for its group.
    let home = |key: &Key| match key {
        Key::Pod(name) => shot
            .pod(name)
            .map_or_else(|| key.clone(), |(group, _)| Key::Group(group.id.clone())),
        _ => key.clone(),
    };
    let links = shot.scene.links.iter();
    let links: BTreeSet<(Key, Key)> = links.map(|(from, to)| (home(from), home(to))).collect();
    for (from, to) in links.iter().filter(|(from, to)| from != to) {
        let (Some(a), Some(b)) = (shot.rect(from), shot.rect(to)) else {
            continue;
        };
        let curve = if b.x >= a.right() {
            Curve::level(a.right_middle(), At(b.x - 5., b.middle().1))
        } else if b.right() <= a.x {
            Curve::level(a.left_middle(), At(b.right() + 5., b.middle().1))
        } else if b.y >= a.y {
            Curve::upright(At(a.middle().0, a.bottom()), At(b.middle().0, b.y - 5.))
        } else {
            Curve::upright(top_of(a), At(b.middle().0, b.bottom() + 5.))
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
    let start = fork(gate);
    let color = if shot.scene.mark(&Key::Entry(entry.id.clone())).is_some() {
        ink.info
    } else {
        ink.faint
    };
    pen.line(
        &[gate.right_middle(), start],
        3.,
        color.opacity(alpha),
        None,
    );
    for (from, id) in &shot.scene.turns {
        if *from == entry.id
            && let Some(lane) = shot.rect(&Key::Group(id.clone()))
        {
            pen.curve(way(gate, lane), 3., ink.bad.opacity(0.7 * alpha), Some(6.));
        }
    }
    for (group, is_open) in shot.targets(entry) {
        let Some(lane) = shot.rect(&Key::Group(group.id.clone())) else {
            continue;
        };
        let way = way(gate, lane);
        if is_open {
            // Grey as well, when neither it nor the group is at issue.
            let color = if shot.is_aside(&Key::Entry(entry.id.clone())) {
                shot.tint(&Key::Group(group.id.clone()), &group.id)
            } else {
                shot.hue(&group.id)
            };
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
    // Like the points of a railway.
    if shot.scene.turns.iter().any(|(from, _)| *from == entry.id) {
        pen.dot(start, 7., ink.paper);
        pen.ring(start, 7., 2.5, color.opacity(alpha));
        pen.dot(start, 2.5, color.opacity(alpha));
    }
}

fn paint_lanes(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (key, (rect, _)) in &shot.boxes {
        let Key::Group(id) = key else { continue };
        let Some(group) = shot.group(id).filter(|_| !shot.tiles.contains(id)) else {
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
        vessel(shot, name, *rect, pen);
        if shot.is_lit(name) {
            pen.frame(rect.inset(-3.), 11., 2., ink.focus, false);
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
    let (corner, slit) = if rect.h < WORDS { (4., 2.) } else { (8., 3.) };
    pen.plate(rect, corner, ink.paper.opacity(alpha.max(0.6)));
    let inside = rect.inset(slit);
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
                inside,
                count / shot.most() * 0.92,
                phase,
                hue.opacity(strength * alpha),
            );
        }
        Amount::Unknown if !coming => pen.plate(
            inside,
            corner - 2.,
            pattern_slash(ink.unknown.opacity(0.35 * alpha), 1.5, 7.),
        ),
        Amount::Unknown => {}
        // Only whose it is, and of which version.
        Amount::NotCounted => {
            let strength = if coming || leaving { 0.06 } else { 0.18 };
            pen.plate(inside, corner - 2., hue.opacity(strength * alpha));
        }
    }
    if leaving {
        pen.plate(
            inside,
            corner - 2.,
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
        corner,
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
fn per_dot(total: f32) -> f32 {
    [1., 5., 10., 50., 100., 500., 1000., 10_000.]
        .into_iter()
        .find(|per| total / per <= 160.)
        .unwrap_or(100_000.)
}

pub fn labels(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let mut all: Vec<AnyElement> = Vec::new();
    if let Some(rect) = shot.rect(&Key::Clients) {
        all.extend(clients_label(shot, rect, cx));
    }
    for (key, (rect, _)) in &shot.boxes {
        match key {
            Key::Entry(id) => all.extend(entry(shot, id, *rect, cx)),
            Key::Group(id) => {
                let Some(group) = shot.group(id) else {
                    continue;
                };
                if shot.tiles.contains(id) {
                    all.push(
                        at(*rect)
                            .opacity(shot.alpha(key))
                            .child(tile(group, shot, cx))
                            .children(corner(shot, shot.tile_mark(group)))
                            .into_any_element(),
                    );
                } else {
                    all.push(lane_head(shot, group, *rect, cx));
                }
            }
            Key::Pod(name) => all.extend(vessel_label(shot, name, *rect, cx)),
            _ => {}
        }
    }
    all.extend(floor::labels(shot, cx));
    for (from, to) in &shot.scene.turns {
        let entry = shot.entry(from).into_iter();
        let ways = entry.flat_map(|entry| {
            let on = shot.targets(entry).into_iter();
            on.map(|(group, _)| (&group.id, "変更後", ink.info))
        });
        for (id, word, color) in ways.chain([(to, "変更前", ink.bad)]) {
            let ends = (
                shot.rect(&Key::Entry(from.clone())),
                shot.rect(&Key::Group(id.clone())),
            );
            let (Some(gate), Some(lane)) = ends else {
                continue;
            };
            let middle = way(gate, lane).at(0.5);
            all.push(
                at(Rect::new(middle.0 - 19., middle.1 - 8., 38., 16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(color)
                    .bg(ink.paper)
                    .text_size(px(9.5))
                    .child(word)
                    .into_any_element(),
            );
        }
    }
    if shot.is_expected {
        all.push(
            at(Rect::new(8., 6., 260., 20.))
                .flex()
                .child(
                    h_flex()
                        .gap_1()
                        .px_2()
                        .rounded_full()
                        .border_1()
                        .border_dashed()
                        .border_color(ink.info)
                        .bg(ink.paper)
                        .text_size(px(11.))
                        .font_semibold()
                        .child(Icon::new(IconName::Hourglass).size_3().text_color(ink.info))
                        .child("予想図。まだ起きていません"),
                )
                .into_any_element(),
        );
    }
    if shot.scene.map.groups.is_empty() {
        all.push(
            at(Rect::new(330., 90., 260., 20.))
                .text_xs()
                .text_color(ink.faint)
                .child("動いているものはありません")
                .into_any_element(),
        );
    }
    all
}

/// The sign of a change, at the top right.
fn corner(shot: &Shot, mark: Option<Mark>) -> Option<Div> {
    let mark = mark?;
    Some(
        div()
            .absolute()
            .right(px(-8.))
            .top(px(-9.))
            .child(badge(mark, &shot.ink)),
    )
}

/// What the circle of clients is. Where nothing is counted, it has a sign
/// instead of dots.
fn clients_label(shot: &Shot, circle: Rect, cx: &App) -> Vec<AnyElement> {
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
    // A band may pass behind it.
    let words = v_flex()
        .items_center()
        .px_1()
        .rounded_md()
        .bg(shot.ink.paper.opacity(0.85))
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
        });
    let wide = circle.right() + 24.;
    let label = at(Rect::new(0., circle.bottom() + 6., wide, 50.))
        .flex()
        .justify_center()
        .items_start()
        .child(words)
        .into_any_element();
    sign.into_iter().chain([label]).collect()
}

/// A way in: what people type, what it is in the cluster, and its address.
fn entry(shot: &Shot, id: &ObjectId, rect: Rect, cx: &App) -> Option<AnyElement> {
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
                    .px_2()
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
            .children(corner(shot, shot.scene.mark(&key)))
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
    let small = |text: String| div().flex_shrink_0().text_size(px(10.5)).child(text);
    at(rect)
        .opacity(shot.alpha(&key))
        .child(
            v_flex()
                .h(px(HEAD))
                .px(px(10.))
                .pt_1()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(div().flex_shrink_0().size_2p5().rounded_sm().bg(hue))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                // Names differ in their last letters.
                                .text_ellipsis_start()
                                .text_sm()
                                .font_semibold()
                                .child(group.name().to_owned()),
                        )
                        .children(sum(group).map(|sum| small(sum).font_semibold())),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_color(ink.faint)
                        .child(
                            mono(group.tag.clone(), cx)
                                .text_size(px(10.5))
                                .min_w_0()
                                .truncate(),
                        )
                        .child(small(standing(group)))
                        .child(div().flex_1())
                        // Where there is no room, the arrow tells it.
                        .when(!serves || rect.w > 170., |row| {
                            row.child(
                                small(group.role.label().to_owned())
                                    .when(serves, |role| role.text_color(hue).font_semibold()),
                            )
                        }),
                ),
        )
        .when(group.pods.is_empty() && !is_emptying, |lane| {
            lane.child(
                div()
                    .px(px(10.))
                    .text_xs()
                    .text_color(ink.faint)
                    .child("Pod はありません"),
            )
        })
        .children(corner(shot, shot.scene.mark(&key)))
        .into_any_element()
}

/// What there is to say of a Pod that its sign does not.
fn note(group: &Group, pod: &Replica) -> Option<String> {
    let is_quiet = matches!(pod.state, State::Ready | State::Planned(Fate::Keeps));
    let is_mixed = group.pods.iter().any(|pod| pod.is_old);
    match (is_quiet, is_mixed) {
        (false, _) => Some(pod.state.label().to_owned()),
        (true, true) => Some(pod.tag.clone()),
        (true, false) => None,
    }
}

fn vessel_label(shot: &Shot, name: &str, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let key = Key::Pod(name.to_owned());
    let (group, pod) = shot.pod(name)?;
    let is_low = rect.h < 60.;
    let count = number(group, pod);
    let line = |text: String| {
        div()
            .max_w_full()
            .truncate()
            .text_size(px(9.5))
            .line_height(relative(1.2))
            .text_color(ink.faint)
            .child(text)
    };
    let words = (rect.h >= WORDS).then(|| {
        let note = note(group, pod).filter(|_| !is_low || count.is_none());
        let head = h_flex()
            .w_full()
            .gap_0p5()
            .child(
                mono(called(pod, rect.w - 30.), cx)
                    .text_size(px(10.))
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .child(sign(pod.state, shot).size_3p5().flex_shrink_0());
        let size: f32 = if is_low { 14. } else { 19. };
        v_flex()
            .size_full()
            .px(px(5.))
            .py(px(3.))
            .items_center()
            .justify_between()
            .child(head)
            .children(count.map(|count| {
                // As large as the number fits.
                let digits = count.chars().count().max(1) as f32;
                div()
                    .text_size(px(size.min((rect.w - 10.) / (digits * 0.64))))
                    .whitespace_nowrap()
                    .line_height(relative(1.1))
                    .font_semibold()
                    .child(count)
            }))
            .child(line(note.unwrap_or_default()))
    });
    Some(
        at(rect)
            .opacity(shot.alpha(&key))
            .children(words)
            .into_any_element(),
    )
}
