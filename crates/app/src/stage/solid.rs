//! The place, seen from above at an angle. A relay is a block as high as it has
//! clients. Every box is what the drawing takes up on the screen: the lowest
//! part of it is the ground the thing stands on.

use cutover_core::{
    map::State,
    scene::{Key, Scene},
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    Frame, Shot, at,
    flow::corner,
    ink::{At, Pen, Rect},
    mark_color, number, place, sign, state_color,
};
use crate::draw::mono;

/// Height over width of a square on the ground.
const FLAT: f32 = 0.577;
const TALL: f32 = 108.;
/// How far cells are apart, in cells.
const STEP: f32 = 1.14;

/// The corners of the ground that a box stands on.
fn ground(rect: Rect) -> [At; 4] {
    let high = rect.w * FLAT;
    let top = rect.bottom() - high;
    let (x, y) = (rect.x + rect.w / 2., top + high / 2.);
    [
        At(x, top),
        At(rect.right(), y),
        At(x, rect.bottom()),
        At(rect.x, y),
    ]
}

/// Where the signs of the other workloads on a node begin.
fn signs(node: Rect) -> At {
    At(node.x + node.w * 0.66, node.bottom() - node.w * FLAT * 0.26)
}

fn up(points: [At; 4], by: f32) -> [At; 4] {
    points.map(|at| At(at.0, at.1 - by))
}

/// Cells on the ground, as columns and rows of a zone.
fn grid(cells: usize) -> (usize, usize) {
    let rows = cells.min(3);
    (cells.div_ceil(rows.max(1)), rows)
}

pub fn arrange(scene: &Scene, width: f32) -> Frame {
    // Clients, address and groups are above, as in the flat picture.
    let mut frame = Frame {
        boxes: place::arrange(scene, width)
            .boxes
            .into_iter()
            .filter(|(key, _)| matches!(key, Key::Clients | Key::Address | Key::Group(_)))
            .collect(),
        height: 0.,
    };
    let zones = place::zones(scene);
    let sizes: Vec<(usize, usize)> = zones
        .iter()
        .map(|zone| grid(zone.nodes.len() + zone.loose.len()))
        .collect();
    let long: f32 = sizes
        .iter()
        .map(|(columns, _)| *columns as f32 * STEP + 0.5)
        .sum();
    let deep = sizes.iter().map(|(_, rows)| *rows).max().unwrap_or(1) as f32 * STEP;
    // A cell of width 1 is 1 wide on the screen, and two of them share a half.
    let cell = ((width - 60.) / ((long + deep) / 2. + 0.2)).min(190.);
    let half = At(cell / 2., cell * FLAT / 2.);
    let wide = (long + deep) * half.0;
    let left = (width - wide) / 2. + deep * half.0;
    let top = 118. + TALL;
    let most = scene.map.most_sessions().max(1) as f32;
    let mut along = 0.;
    for (zone, (columns, rows)) in zones.iter().zip(&sizes) {
        let spot = |index: usize| {
            let x = along + (index / rows.max(&1)) as f32 * STEP;
            let y = (index % rows.max(&1)) as f32 * STEP;
            Rect::new(
                left + (x - y) * half.0 - cell / 2.,
                top + (x + y) * half.1,
                cell,
                cell * FLAT,
            )
        };
        let block = |ground: Rect, name: &str| {
            let sessions = scene
                .map
                .groups
                .iter()
                .flat_map(|group| &group.relays)
                .find(|relay| relay.name == name)
                .and_then(|relay| relay.sessions)
                .unwrap_or(0) as f32;
            let wide = cell * 0.62;
            let high = 14. + sessions / most * (TALL - 14.);
            Rect::new(
                ground.middle().0 - wide / 2.,
                ground.middle().1 + wide * FLAT / 2. - wide * FLAT - high,
                wide,
                wide * FLAT + high,
            )
        };
        for (index, node) in zone.nodes.iter().enumerate() {
            let tile = spot(index);
            frame.boxes.insert(Key::Node(node.node.clone()), tile);
            // Signs on the ground, in front at the right.
            let mut sign = signs(tile);
            for part in place::parts_on(scene, &node.node) {
                let place = Rect::new(sign.0, sign.1, place::slot(scene, part), place::SIGN);
                sign.0 = place.right();
                let key = Key::Part(part.name.clone());
                frame.boxes.entry(key).or_insert(place);
            }
            for relay in place::on_node(scene, &node.node) {
                frame
                    .boxes
                    .insert(Key::Relay(relay.to_owned()), block(tile, relay));
            }
        }
        for (index, key) in zone.loose.iter().enumerate() {
            let tile = spot(zone.nodes.len() + index);
            let place = match key {
                Key::Relay(relay) => block(tile, relay),
                _ => {
                    let (wide, middle) = (tile.w.min(150.), tile.middle());
                    Rect::new(
                        middle.0 - wide / 2.,
                        middle.1 - place::TILE / 2.,
                        wide,
                        place::TILE,
                    )
                }
            };
            frame.boxes.insert(key.clone(), place);
        }
        // From the corner at the back to the one in front.
        let (first, last) = (spot(0), (*columns as f32 * STEP, *rows as f32 * STEP));
        frame.boxes.insert(
            Key::Zone(zone.name.clone()),
            Rect::new(first.middle().0, first.y, last.0, last.1),
        );
        frame.height = frame.height.max(first.y + (last.0 + last.1) * half.1 + 44.);
        along += *columns as f32 * STEP + 0.5;
    }
    frame.height = frame.height.max(260.);
    frame
}

/// A zone keeps its size in cells, because its outline is no box.
fn plate(shot: &Shot, rect: Rect) -> Option<[At; 4]> {
    let cell = shot.boxes.iter().find_map(|(key, (rect, _))| match key {
        Key::Node(_) => Some(rect.w),
        Key::Relay(_) => Some(rect.w / 0.62),
        _ => None,
    })?;
    let half = At(cell / 2., cell * FLAT / 2.);
    let go = |x: f32, y: f32| At(rect.x + (x - y) * half.0, rect.y + (x + y) * half.1);
    let (edge, far) = (-0.12, 0.02);
    Some([
        go(edge, edge),
        go(rect.w - far, edge),
        go(rect.w - far, rect.h - far),
        go(edge, rect.h - far),
    ])
}

fn prism(pen: &mut Pen, base: [At; 4], high: f32, color: Hsla, alpha: f32, ink_dark: bool) {
    let top = up(base, high);
    let shade = |by: f32| {
        let mut color = color;
        color.l = (color.l * by).clamp(0., 1.);
        color.opacity(alpha)
    };
    let (left, right) = if ink_dark { (0.62, 0.45) } else { (0.86, 0.7) };
    pen.shape(&[base[3], base[2], top[2], top[3]], shade(left));
    pen.shape(&[base[2], base[1], top[1], top[2]], shade(right));
    pen.shape(&top, shade(1.08));
}

pub fn paint(shot: &Shot, pen: &mut Pen) {
    let ink = &shot.ink;
    for (key, (rect, alpha)) in &shot.boxes {
        if !matches!(key, Key::Zone(_)) {
            continue;
        }
        let Some(corners) = plate(shot, *rect) else {
            continue;
        };
        prism(pen, corners, 0., ink.fill, 0.55 * alpha, ink.is_dark);
        let outline = [corners[0], corners[1], corners[2], corners[3], corners[0]];
        pen.line(&outline, 1.2, ink.line.opacity(*alpha), None);
    }
    // From the back to the front, so that what is nearer covers the rest.
    let mut things: Vec<(&Key, Rect)> = shot
        .boxes
        .iter()
        .filter(|(key, _)| matches!(key, Key::Node(_) | Key::Relay(_)))
        .map(|(key, (rect, _))| (key, *rect))
        .collect();
    things.sort_by(|(a, one), (b, other)| {
        let depth = |key: &Key, rect: &Rect| {
            let middle = rect.bottom() - rect.w * FLAT / 2.;
            middle + if matches!(key, Key::Relay(_)) { 1. } else { 0. }
        };
        depth(a, one).total_cmp(&depth(b, other))
    });
    for (key, rect) in things {
        match key {
            Key::Node(name) => slab(shot, key, name, rect, pen),
            Key::Relay(name) => block(shot, key, name, rect, pen),
            _ => {}
        }
    }
    let top = |rect: Rect| At(rect.middle().0, rect.y + rect.w * FLAT / 2. - 5.);
    place::ways(shot, pen, 18., top, |_, _, ends| {
        let many = ends.len() as f32;
        At(
            ends.iter().map(|end| end.0).sum::<f32>() / many,
            ends.iter().map(|end| end.1).sum::<f32>() / many,
        )
    });
    place::crowd(shot, pen);
    place::travel(shot, pen, |rect| At(rect.middle().0, rect.y + 8.));
}

fn slab(shot: &Shot, key: &Key, name: &str, rect: Rect, pen: &mut Pen) {
    let ink = &shot.ink;
    let alpha = shot.alpha(key);
    let base = ground(rect);
    let color = ink.mix(ink.paper, ink.faint, if ink.is_dark { 0.3 } else { 0.14 });
    prism(pen, base, 5., color, alpha, ink.is_dark);
    let is_ready = shot
        .scene
        .nodes
        .known()
        .and_then(|nodes| nodes.iter().find(|node| node.node == name))
        .is_some_and(|node| node.ready);
    let top = up(base, 5.);
    let edge = if is_ready { ink.line } else { ink.bad };
    pen.line(
        &[top[0], top[1], top[2], top[3], top[0]],
        1.,
        edge.opacity(alpha),
        None,
    );
}

fn block(shot: &Shot, key: &Key, name: &str, rect: Rect, pen: &mut Pen) {
    let ink = &shot.ink;
    let Some((group, relay)) = shot.relay(name) else {
        return;
    };
    let alpha = shot.alpha(key);
    let hue = shot.tint(key, &group.name);
    let base = up(ground(rect), 5.);
    let high = (rect.h - rect.w * FLAT).max(4.);
    let (coming, leaving) = (relay.state.is_coming(), relay.state.is_leaving());
    // Nobody could count, so the height says nothing.
    let is_unknown = !coming && shot.count(name).is_none();
    let hue = if is_unknown { ink.unknown } else { hue };
    let solid = if coming || is_unknown {
        0.18
    } else if leaving {
        0.5
    } else {
        1.
    };
    prism(pen, base, high, hue, alpha * solid, ink.is_dark);
    let mark = shot.scene.mark(key);
    if coming || leaving || is_unknown || mark.is_some() || relay.state == State::Problem {
        let color = match mark {
            Some(mark) => mark_color(mark, ink),
            None if is_unknown && relay.state == State::Ready => ink.unknown,
            None => state_color(relay.state, ink),
        };
        let top = up(base, high);
        let mut outline = vec![top[0], top[1], base[1], base[2], base[3], top[3], top[0]];
        pen.line(&outline, 1.8, color.opacity(alpha), Some(5.));
        outline = vec![top[3], top[2], top[1]];
        pen.line(&outline, 1.8, color.opacity(alpha), Some(5.));
        pen.line(&[top[2], base[2]], 1.8, color.opacity(alpha), Some(5.));
    } else if !shot.is_still {
        // A ring that spreads on the ground: it is alive.
        let beat = (shot.clock * 0.4 + rect.x * 0.01).fract();
        let spread = 1. + beat * 0.35;
        let middle = At(rect.middle().0, rect.bottom() - rect.w * FLAT / 2. - 5.);
        let around = base.map(|at| {
            At(
                middle.0 + (at.0 - middle.0) * spread,
                middle.1 + (at.1 - middle.1) * spread,
            )
        });
        pen.line(
            &[around[1], around[2], around[3]],
            1.5,
            hue.opacity(alpha * (1. - beat) * 0.8),
            None,
        );
    }
}

pub fn labels(shot: &Shot, cx: &App) -> Vec<AnyElement> {
    let ink = &shot.ink;
    let mut all = place::heads(shot, cx);
    for (key, (rect, alpha)) in &shot.boxes {
        match key {
            Key::Zone(name) => {
                let Some(corners) = plate(shot, *rect) else {
                    continue;
                };
                // Under the corner in front, where nothing else stands.
                let front = corners[2];
                all.push(
                    at(Rect::new(front.0 - 100., front.1 + 4., 200., 18.))
                        .flex()
                        .justify_center()
                        .opacity(*alpha)
                        .child(
                            h_flex()
                                .gap_1()
                                .text_color(ink.faint)
                                .child(Icon::new(IconName::MapPin).size_3p5())
                                .child(div().text_xs().child(name.clone())),
                        )
                        .into_any_element(),
                );
            }
            Key::Part(name) => all.extend(place::part(shot, key, name, *rect, cx)),
            Key::Node(name) => {
                let start = signs(*rect);
                all.push(
                    at(Rect::new(start.0, start.1, rect.w * 0.5, 36.))
                        .opacity(shot.alpha(key))
                        .flex()
                        .flex_col()
                        .child(place::signs(shot, name))
                        .when(place::on_node(&shot.scene, name).is_empty(), |label| {
                            label.child(
                                mono(name.clone(), cx)
                                    .text_size(px(9.))
                                    .truncate()
                                    .text_ellipsis_start()
                                    .text_color(ink.faint),
                            )
                        })
                        .into_any_element(),
                );
            }
            Key::Relay(name) => {
                let Some((_, relay)) = shot.relay(name) else {
                    continue;
                };
                let count = number(relay);
                let wide = if shot.is_crowded() { 72. } else { 150. };
                let box_ = Rect::new(rect.middle().0 - wide / 2., rect.y - 34., wide, 22.);
                all.push(
                    at(box_)
                        .flex()
                        .justify_center()
                        .opacity(shot.alpha(key))
                        .child(
                            h_flex()
                                .max_w_full()
                                .px_2()
                                .gap_1p5()
                                .rounded_full()
                                .border_1()
                                .border_color(ink.line)
                                .bg(cx.theme().popover)
                                .child(sign(relay.state, shot).size_3().flex_shrink_0())
                                // Many names would hide each other.
                                .when(!shot.is_crowded(), |chip| {
                                    chip.child(
                                        mono(relay.name.clone(), cx)
                                            .text_size(px(10.))
                                            .min_w_0()
                                            .truncate()
                                            .text_ellipsis_start(),
                                    )
                                })
                                .child(div().text_xs().font_bold().child(count)),
                        )
                        .children(corner(shot, key, box_))
                        .into_any_element(),
                );
            }
            _ => {}
        }
    }
    all
}
