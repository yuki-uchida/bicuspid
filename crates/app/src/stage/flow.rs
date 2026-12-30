//! The flow: clients on the left, the address in the middle, the relays of each
//! group in a lane of their own, and what they depend on at the right. The
//! columns never move, so that before, during and after look alike.

use std::{collections::BTreeSet, f32::consts::PI};

use cutover_core::{
    assess::Fate,
    map::{Role, State},
    scene::{Key, Mark, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    Frame, Shot, at, badge,
    ink::{At, Curve, Pen, Rect, heap},
    mark_color, sign, state_color, takes, tile, top_of,
};
use crate::draw::{chip, mono, short};

const HEAD: f32 = 40.;
const GAP: f32 = 34.;
const PART: (f32, f32) = (148., 48.);
/// The widest a band of clients gets.
const BAND: f32 = 46.;

/// How high the vessels of a group are: lower when there are many.
fn tank(relays: usize) -> f32 {
    if relays > 8 { 72. } else { 96. }
}

/// The workloads the relays call, and the others.
fn sides(scene: &Scene) -> (Vec<&str>, Vec<&str>) {
    let called: BTreeSet<&Key> = scene
        .links
        .iter()
        .filter(|(from, _)| matches!(from, Key::Group(_)))
        .map(|(_, to)| to)
        .collect();
    scene
        .parts
        .iter()
        .map(|part| part.name.as_str())
        .partition(|name| called.contains(&Key::Part((*name).to_owned())))
}

pub fn arrange(scene: &Scene, width: f32) -> Frame {
    let mut frame = Frame::default();
    let (needed, others) = sides(scene);
    let left = (width * 0.41).max(330.);
    let right = if needed.is_empty() {
        width - 12.
    } else {
        width - PART.0 - 72.
    };
    let inner = right - left - 24.;
    let mut y = 12.;
    for group in &scene.map.groups {
        let count = group.relays.len();
        let gap = 10.;
        let across = count.min(((inner + gap) / (68. + gap)) as usize).max(1);
        let wide = ((inner - gap * (across - 1) as f32) / across as f32).min(168.);
        let (rows, high) = (count.div_ceil(across), tank(count));
        let row = high + 22.;
        let height = HEAD + if count == 0 { 44. } else { rows as f32 * row } + 8.;
        frame.boxes.insert(
            Key::Group(group.name.clone()),
            Rect::new(left, y, right - left, height),
        );
        for (index, relay) in group.relays.iter().enumerate() {
            frame.boxes.insert(
                Key::Relay(relay.name.clone()),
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
    let bottom = (y - GAP).max(200.);
    let middle = bottom / 2. + 6.;
    let radius = (width * 0.06).clamp(46., 66.);
    frame.boxes.insert(
        Key::Clients,
        Rect::new(18., middle - radius, radius * 2., radius * 2.),
    );
    if scene.map.shared.is_some() {
        // Between the lanes, so that no band of clients crosses it.
        let gate = match scene.map.groups.len() {
            0 | 1 => bottom * 0.82,
            count => {
                let above = &scene.map.groups[count.div_ceil(2) - 1];
                frame.boxes[&Key::Group(above.name.clone())].bottom() + GAP / 2.
            }
        };
        let from = 18. + radius * 2. + 34.;
        let wide = (left - from - 52.).clamp(112., 176.);
        frame
            .boxes
            .insert(Key::Address, Rect::new(from, gate - 34., wide, 68.));
    }
    let step = (bottom - 12.) / needed.len().max(1) as f32;
    for (index, name) in needed.iter().enumerate() {
        frame.boxes.insert(
            Key::Part((*name).to_owned()),
            Rect::new(
                width - PART.0 - 8.,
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
        for (index, name) in others.iter().enumerate() {
            frame.boxes.insert(
                Key::Part((*name).to_owned()),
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

/// The band of clients of each group, from the clients to its lane.
fn bands(shot: &Shot) -> Vec<(String, Curve, Option<f32>)> {
    let Some(clients) = shot.rect(&Key::Clients) else {
        return Vec::new();
    };
    let total = shot.scale();
    let lanes: Vec<(&str, Rect)> = shot
        .scene
        .map
        .groups
        .iter()
        .filter_map(|group| {
            let rect = shot.rect(&Key::Group(group.name.clone()))?;
            Some((group.name.as_str(), rect))
        })
        .collect();
    let last = lanes.len().saturating_sub(1) as f32 / 2.;
    lanes
        .iter()
        .enumerate()
        .map(|(index, (name, lane))| {
            let width = shot.group_count(name).map(|count| {
                if count > 0.05 {
                    (count / total * BAND).max(2.)
                } else {
                    0.
                }
            });
            // They leave the clients one above the other.
            let side = (index as f32 - last) / last.max(0.5);
            let from = At(
                clients.middle().0 + clients.w / 2. * (1. - side.abs() * 0.4),
                clients.middle().1 + side * clients.w * 0.36,
            );
            // Into the row of vessels, clear of the address in the middle.
            let to = At(lane.x, lane.y + (HEAD + 46.).min(lane.h * 0.55));
            ((*name).to_owned(), Curve::level(from, to), width)
        })
        .collect()
}

fn door(lane: Rect, gate: Rect) -> At {
    // The side of the lane that is nearer to the address.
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
    for (name, curve, width) in &bands {
        let key = Key::Group(name.clone());
        let hue = shot.tint(&key, name);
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
    gate(shot, pen);
    lanes(shot, pen);
    clients(shot, pen);
    for (from, to, t) in shot.travellers() {
        let find = |name: &str| bands.iter().find(|(band, ..)| band == name);
        let (Some((_, back, _)), Some((_, on, _))) = (find(from), find(to)) else {
            continue;
        };
        // Back to where the client is, and then to the other relay.
        let at = if t < 0.5 {
            back.at(1. - t * 2.)
        } else {
            on.at(t * 2. - 1.)
        };
        let color = ink.mix(ink.group(from), ink.group(to), (t - 0.35) * 3.3);
        pen.dot(at, 6.5, color.opacity(0.25));
        pen.dot(at, 3.6, color);
    }
}

fn links(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (from, to) in &shot.scene.links {
        let (Some(a), Some(b)) = (shot.rect(from), shot.rect(to)) else {
            continue;
        };
        let curve = if matches!(from, Key::Group(_)) {
            Curve::level(a.right_middle(), At(b.x - 5., b.middle().1))
        } else if b.y < a.y - 60. {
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

/// Where the shared address sends new clients.
fn gate(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    let (Some(clients), Some(gate)) = (shot.rect(&Key::Clients), shot.rect(&Key::Address)) else {
        return;
    };
    let alpha = shot
        .boxes
        .get(&Key::Address)
        .map_or(0., |(_, alpha)| *alpha);
    let approach = Curve::level(
        At(clients.right() + 4., clients.middle().1),
        At(gate.x - 4., gate.middle().1),
    );
    pen.curve(approach, 1.6, ink.faint.opacity(0.7 * alpha), Some(4.));
    if let Some(from) = &shot.scene.turns_from
        && let Some(lane) = shot.rect(&Key::Group(from.clone()))
    {
        let old = Curve::level(At(gate.right(), gate.middle().1), door(lane, gate));
        pen.curve(old, 3., ink.faint.opacity(0.45), Some(6.));
    }
    for (group, is_open) in shot.targets() {
        let Some(lane) = shot.rect(&Key::Group(group.name.clone())) else {
            continue;
        };
        let way = Curve::level(At(gate.right(), gate.middle().1), door(lane, gate));
        let color = if is_open {
            ink.group(&group.name)
        } else {
            ink.bad
        };
        if is_open {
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
            pen.curve(way, 3., color.opacity(0.8 * alpha), Some(6.));
            let stop = way.at(0.62);
            for turn in [PI / 4., -PI / 4.] {
                let (x, y) = (turn.cos() * 8., turn.sin() * 8.);
                pen.line(
                    &[At(stop.0 - x, stop.1 - y), At(stop.0 + x, stop.1 + y)],
                    3.,
                    color.opacity(alpha),
                    None,
                );
            }
        }
    }
}

fn lanes(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (key, (rect, _)) in &shot.boxes {
        let Key::Group(name) = key else { continue };
        let Some(group) = shot.group(name) else {
            continue;
        };
        let alpha = shot.alpha(key);
        let hue = shot.tint(key, name);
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
            !serves,
        );
    }
    for (key, (rect, _)) in &shot.boxes {
        let Key::Relay(name) = key else { continue };
        let Some((group, relay)) = shot.relay(name) else {
            continue;
        };
        let hue = shot.tint(key, &group.name);
        vessel(shot, key, *rect, relay.state, hue, pen);
        if relay.state == State::Draining && !shot.is_still {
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

/// A relay as a vessel, as full as it has clients.
pub fn vessel(shot: &Shot, key: &Key, rect: Rect, state: State, hue: Hsla, pen: &mut Pen) {
    let ink = &shot.ink;
    let Key::Relay(name) = key else { return };
    let alpha = shot.alpha(key);
    pen.plate(rect, 9., ink.paper.opacity(alpha.max(0.6)));
    let coming = matches!(
        state,
        State::Starting | State::Missing | State::Planned(Fate::Starts)
    );
    let leaving = matches!(state, State::Draining | State::Planned(Fate::Drains));
    let count = shot.count(name);
    if let Some(count) = count {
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
    } else if !coming {
        pen.plate(
            rect.inset(3.),
            6.,
            pattern_slash(ink.unknown.opacity(0.35 * alpha), 1.5, 7.),
        );
    }
    if leaving {
        pen.plate(
            rect.inset(3.),
            6.,
            pattern_slash(state_color(state, ink).opacity(0.22 * alpha), 1.5, 8.),
        );
    }
    let mark = shot.scene.mark(key);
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
    pen.dot(middle, radius, ink.fill.opacity(0.5));
    let Some(total) = shot.total() else {
        pen.ring(middle, radius, 2., ink.unknown);
        return;
    };
    pen.ring(middle, radius, 1., ink.line);
    let per = per_dot(total);
    let dots: Vec<(Hsla, f32)> = shot
        .scene
        .map
        .groups
        .iter()
        .map(|group| {
            let key = Key::Group(group.name.clone());
            let count = shot.group_count(&group.name).unwrap_or(0.) / per;
            (shot.tint(&key, &group.name), count)
        })
        .collect();
    let count = dots.iter().map(|(_, count)| count).sum::<f32>().round() as usize;
    let size = (radius * 0.72 / (count.max(1) as f32).sqrt()).clamp(1.6, 7.);
    let mut index = 0;
    let mut upto = 0.;
    for (color, share) in dots {
        upto += share;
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
        all.push(clients_label(shot, rect, cx));
    }
    if let (Some(shared), Some(rect)) = (&shot.scene.map.shared, shot.rect(&Key::Address)) {
        all.push(address(shot, shared, rect, cx).into_any_element());
    }
    for (key, (rect, _)) in &shot.boxes {
        match key {
            Key::Group(name) => all.extend(lane_head(shot, name, *rect, cx)),
            Key::Relay(name) => all.extend(vessel_label(shot, name, *rect, cx)),
            Key::Part(name) => {
                if let Some(part) = shot.part(name) {
                    let key = Key::Part(name.clone());
                    all.push(
                        at(*rect)
                            .opacity(shot.alpha(&key))
                            .child(tile(part, shot, cx))
                            .children(corner(shot, &key, *rect))
                            .into_any_element(),
                    );
                }
            }
            _ => {}
        }
    }
    let (needed, others) = sides(&shot.scene);
    let title = |text: &'static str, x: f32, y: f32| {
        at(Rect::new(x, y, 220., 16.))
            .text_xs()
            .text_color(ink.faint)
            .child(text)
            .into_any_element()
    };
    if let Some(first) = others.first()
        && let Some(rect) = shot.rect(&Key::Part((*first).to_owned()))
    {
        all.push(title("ほかのサービス", 18., rect.y - 22.));
    }
    if let Some(first) = needed.first()
        && let Some(rect) = shot.rect(&Key::Part((*first).to_owned()))
    {
        all.push(title("リレーが使うもの", rect.x, rect.y - 20.));
    }
    if shot.scene.map.groups.is_empty() {
        all.push(title("リレーはまだありません", 330., 90.));
    }
    all
}

/// The sign of a change, at the top right.
pub fn corner(shot: &Shot, key: &Key, rect: Rect) -> Option<Div> {
    let mark = shot.scene.mark(key)?;
    Some(
        div()
            .absolute()
            .left(px(rect.w - 12.))
            .top(px(-9.))
            .child(badge(mark, &shot.ink)),
    )
}

pub fn clients_label(shot: &Shot, rect: Rect, cx: &App) -> AnyElement {
    let total = shot.counted_all();
    let text = match total {
        Some(total) => format!("{total} セッション"),
        None => "数は不明".to_owned(),
    };
    let per = total.map_or(1., |total| per_dot(total as f32));
    at(Rect::new(
        rect.middle().0 - 60.,
        rect.bottom() + 6.,
        120.,
        50.,
    ))
    .flex()
    .flex_col()
    .items_center()
    .child(
        h_flex()
            .gap_1()
            .child(Icon::new(IconName::Users).size_3p5())
            .child(div().text_xs().child("クライアント")),
    )
    .child(div().text_sm().font_semibold().child(text))
    .when(per > 1., |label| {
        label.child(
            div()
                .text_size(px(10.))
                .text_color(cx.theme().muted_foreground)
                .child(format!("点 1 つが {per:.0} セッション")),
        )
    })
    .into_any_element()
}

pub fn address(shot: &Shot, shared: &cutover_core::map::Shared, rect: Rect, cx: &App) -> Div {
    let ink = &shot.ink;
    let key = Key::Address;
    let is_open = shot.targets().iter().any(|(_, is_open)| *is_open);
    let edge = if !is_open {
        ink.bad
    } else if shot.scene.mark(&key).is_some() {
        ink.info
    } else {
        ink.line
    };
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
                        .child(Icon::new(IconName::Globe).size_4())
                        .child(div().text_xs().font_semibold().child("共有アドレス")),
                )
                .child(
                    mono(format!("{}:{}", shared.service, shared.port), cx)
                        .text_size(px(10.))
                        .truncate()
                        .text_color(ink.faint),
                )
                .children(shared.addresses.first().map(|address| {
                    mono(address.to_string(), cx)
                        .text_size(px(10.))
                        .truncate()
                        .text_color(ink.faint)
                })),
        )
        .children(corner(shot, &key, rect))
}

fn lane_head(shot: &Shot, name: &str, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let key = Key::Group(name.to_owned());
    let group = shot.group(name)?;
    let hue = shot.tint(&key, name);
    let serves = group.role == Role::Serving;
    let count = match shot.counted(name) {
        _ if group.relays.is_empty() => String::new(),
        Some(count) => format!("{count} セッション"),
        None => "セッション数は不明".to_owned(),
    };
    Some(
        at(Rect::new(rect.x, rect.y, rect.w, rect.h))
            .opacity(shot.alpha(&key))
            .child(
                h_flex()
                    .h(px(HEAD - 4.))
                    .px_3()
                    .gap_2()
                    .child(div().flex_shrink_0().size_2p5().rounded_sm().bg(hue))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .font_semibold()
                            .child(name.to_owned()),
                    )
                    .child(
                        mono(short(&group.tag), cx)
                            .min_w_0()
                            .truncate()
                            .text_color(ink.faint),
                    )
                    .child(div().flex_1())
                    .child(div().flex_shrink_0().text_xs().child(count))
                    .child(chip(
                        group.role.label(),
                        if serves { hue } else { ink.faint },
                    )),
            )
            .when(group.relays.is_empty(), |lane| {
                lane.child(
                    div()
                        .px_3()
                        .text_xs()
                        .text_color(ink.faint)
                        .child("リレーは動いていません"),
                )
            })
            .into_any_element(),
    )
}

pub fn vessel_label(shot: &Shot, name: &str, rect: Rect, cx: &App) -> Option<AnyElement> {
    let ink = &shot.ink;
    let key = Key::Relay(name.to_owned());
    let (_, relay) = shot.relay(name)?;
    let count = match (relay.sessions, relay.state) {
        (_, State::Missing | State::Planned(Fate::Starts)) => "–".to_owned(),
        (Some(count), _) => count.to_string(),
        (None, _) => "?".to_owned(),
    };
    let node = relay
        .node
        .clone()
        .unwrap_or_else(|| "ノード未定".to_owned());
    let small = rect.w < 90.;
    // As large as the number fits.
    let digits = count.chars().count().max(1) as f32;
    let size = ((rect.w - 14.) / (digits * 0.64)).min(rect.h * 0.27);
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
                                head.child(Icon::new(IconName::RadioTower).size_3p5())
                            })
                            .child(
                                mono(relay.name.clone(), cx)
                                    .text_size(px(10.5))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_start(),
                            )
                            .child(sign(relay.state, shot)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .text_size(px(size))
                                    .whitespace_nowrap()
                                    .line_height(relative(1.1))
                                    .font_semibold()
                                    .child(count),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(ink.faint)
                                    .child(relay.state.label()),
                            ),
                    ),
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
            .children(corner(shot, &key, rect))
            .into_any_element(),
    )
}

/// Used by the other looks as well: whether an arrow may point there.
pub fn is_target(shot: &Shot, group: &str, state: State) -> bool {
    takes(state)
        && shot
            .targets()
            .iter()
            .any(|(target, _)| target.name == group)
}
