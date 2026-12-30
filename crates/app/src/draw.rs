//! The pieces every page is made of, above all the map of the relays.

use std::net::IpAddr;

use cutover_core::{
    assess::{Fate, Level, Verdict},
    diff::{Action, FieldChange},
    live::in_short,
    map::{Group, Map, Relay, Role, State},
    watch::{EventKind, StepState},
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::{Timestamp, tz::TimeZone};

/// Blue and aqua, then violet: told apart with every common colour blindness,
/// and none of them means good or bad.
const HUES: [(u32, u32); 3] = [
    (0x257de0, 0x338ced),
    (0x00b894, 0x00a888),
    (0x6a4ce2, 0x9887ef),
];

/// The colour of a relay group, the same on every page.
pub fn hue(group: &str, cx: &App) -> Hsla {
    let index = match group {
        "main" => 0,
        "next" => 1,
        // ponytail: further groups share one colour; their names are always next to it.
        _ => 2,
    };
    let (light, dark) = HUES[index];
    rgb(if cx.theme().is_dark() { dark } else { light }).into()
}

pub fn clock(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
}

/// With the date unless it is the day of `today`.
pub fn stamp(at: Timestamp, today: Timestamp) -> String {
    let local = |at: Timestamp| at.to_zoned_datetime(TimeZone::system());
    let format = if local(at).date() == local(today).date() {
        "%H:%M:%S"
    } else {
        "%m/%d %H:%M"
    };
    local(at).strftime(format).to_string()
}

pub fn level_color(level: Level, cx: &App) -> Hsla {
    match level {
        Level::Stop => cx.theme().danger,
        Level::Unknown => cx.theme().magenta,
        Level::Caution => cx.theme().warning,
        Level::Note => cx.theme().muted_foreground,
    }
}

pub fn level_icon(level: Level) -> IconName {
    match level {
        Level::Stop => IconName::CircleX,
        Level::Unknown => IconName::EyeOff,
        Level::Caution => IconName::TriangleAlert,
        Level::Note => IconName::Info,
    }
}

pub fn verdict_look(verdict: Verdict, cx: &App) -> (IconName, Hsla) {
    match verdict {
        Verdict::Stop => (IconName::CircleX, cx.theme().danger),
        Verdict::Review => (IconName::TriangleAlert, cx.theme().warning),
        Verdict::Clear => (IconName::CircleCheck, cx.theme().success),
        Verdict::NoChange => (IconName::Info, cx.theme().muted_foreground),
    }
}

pub fn event_color(kind: EventKind, cx: &App) -> Hsla {
    match kind {
        EventKind::Change => cx.theme().primary,
        EventKind::Progress => cx.theme().muted_foreground,
        EventKind::Done => cx.theme().success,
        EventKind::Problem => cx.theme().danger,
    }
}

pub fn step_mark(state: StepState, cx: &App) -> AnyElement {
    let icon =
        |name: IconName, color: Hsla| Icon::new(name).small().text_color(color).into_any_element();
    match state {
        StepState::Waiting => icon(IconName::Minus, cx.theme().muted_foreground),
        StepState::Doing => Spinner::new().small().into_any_element(),
        StepState::Done => icon(IconName::CircleCheck, cx.theme().success),
        StepState::DoneBadly => icon(IconName::TriangleAlert, cx.theme().warning),
        StepState::Unknown => icon(IconName::EyeOff, cx.theme().magenta),
        StepState::Problem => icon(IconName::CircleX, cx.theme().danger),
    }
}

/// The number of a finding, the same in a picture and in the list.
pub fn pin(number: usize, color: Hsla) -> Div {
    let tone = color.to_rgb();
    let brightness = 0.299 * tone.r + 0.587 * tone.g + 0.114 * tone.b;
    div()
        .flex_shrink_0()
        .size_5()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(color)
        .text_xs()
        .font_bold()
        // On amber as well as on red.
        .text_color(if brightness > 0.5 { black() } else { white() })
        .child(number.to_string())
}

pub fn action_color(action: Action, cx: &App) -> Hsla {
    match action {
        Action::Create => cx.theme().success,
        Action::Update => cx.theme().info,
        Action::Delete | Action::Replace => cx.theme().danger,
    }
}

/// Every field that changes, with both values.
pub fn field_rows(fields: &[FieldChange], cx: &App) -> Vec<Div> {
    let theme = cx.theme();
    let value = |sign: &'static str, value: &Option<String>, color: Hsla| {
        value.as_ref().map(|value| {
            h_flex()
                .items_start()
                .gap_2()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(color.opacity(0.1))
                .child(mono(sign, cx))
                .child(mono(value.clone(), cx).min_w_0())
        })
    };
    fields
        .iter()
        .map(|field| {
            v_flex()
                .w_full()
                .gap_0p5()
                .child(mono(field.path.clone(), cx).text_color(theme.muted_foreground))
                .children(value("−", &field.before, theme.danger))
                .children(value("+", &field.after, theme.success))
        })
        .collect()
}

/// Text on a tint of `color`. The text keeps the ink of the page, so the
/// colour never carries the meaning alone.
pub fn chip(text: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap_1()
        .px_1p5()
        .py_0p5()
        .rounded_md()
        .bg(color.opacity(0.14))
        .text_xs()
        .child(div().size_1p5().rounded_full().bg(color))
        .child(text.into())
}

pub fn card(cx: &App) -> Div {
    v_flex()
        .w_full()
        .p_4()
        .gap_3()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div().text_sm().font_semibold().child(text.into())
}

pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn mono(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_xs()
        .child(text.into())
}

/// A path the way its owner writes it.
pub fn show_path(path: &std::path::Path) -> String {
    match std::env::var_os("HOME").and_then(|home| Some(path.strip_prefix(home).ok()?.to_owned())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Digests and commit hashes say as much with their first characters.
pub fn short(tag: &str) -> String {
    let tag = tag.strip_prefix("sha256:").unwrap_or(tag);
    if tag.len() >= 40 && tag.chars().all(|c| c.is_ascii_hexdigit()) {
        tag[..12].to_owned()
    } else {
        tag.to_owned()
    }
}

fn relay_color(state: State, cx: &App) -> Hsla {
    match state {
        State::Ready | State::Planned(Fate::Keeps) => cx.theme().success,
        State::Starting | State::Missing | State::Planned(Fate::Starts) => cx.theme().info,
        State::Draining | State::Planned(Fate::Drains | Fate::Restarts) => cx.theme().warning,
        State::Problem => cx.theme().danger,
    }
}

fn relay(relay: &Relay, hue: Hsla, most: u64, cx: &App) -> Div {
    let theme = cx.theme();
    let color = relay_color(relay.state, cx);
    let planned = matches!(relay.state, State::Planned(_));
    let leaving = matches!(relay.state, State::Draining | State::Planned(Fate::Drains));
    let coming = matches!(relay.state, State::Missing | State::Planned(Fate::Starts));
    let count = match (relay.sessions, relay.state) {
        (_, State::Missing | State::Planned(Fate::Starts)) => None,
        (Some(count @ 1..), State::Planned(Fate::Drains | Fate::Restarts)) => {
            Some(format!("{count} セッションが移動"))
        }
        (Some(count), _) => Some(format!("{count} セッション")),
        (None, _) => Some("セッション数不明".to_owned()),
    };
    let share = relay
        .sessions
        .filter(|_| most > 0)
        .map_or(0., |count| count as f32 / most as f32);
    v_flex()
        .w_full()
        .p_2()
        .gap_1p5()
        .rounded_md()
        .border_1()
        .border_color(if relay.state == State::Problem {
            theme.danger
        } else {
            theme.border
        })
        .when(coming, |card| card.border_dashed())
        .when(leaving, |card| card.bg(theme.muted.opacity(0.5)))
        .when(!leaving, |card| card.bg(theme.background))
        .child(
            h_flex()
                .flex_wrap()
                .justify_between()
                .gap_x_2()
                .gap_y_1()
                // Never cut short: names differ in their last letters.
                .child(mono(relay.name.clone(), cx).max_w_full())
                .child(match relay.state {
                    State::Starting | State::Draining => h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .text_xs()
                        .child(Spinner::new().xsmall())
                        .child(relay.state.label()),
                    state => chip(state.label(), color),
                }),
        )
        .children(count.map(|count| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .h(px(5.))
                        .rounded_full()
                        .bg(theme.muted)
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(hue.opacity(if leaving { 0.45 } else { 1. }))
                                .w(relative(share)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w(px(86.))
                        .text_right()
                        .text_xs()
                        .child(count),
                )
        }))
        .children(relay.problem.clone().map(|problem| {
            v_flex()
                .text_xs()
                .child(div().text_color(theme.danger).child(in_short(&problem)))
                // The cluster repeats itself at length after the first lines.
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .line_clamp(4)
                        .child(problem),
                )
        }))
        .when(!planned || relay.node.is_some(), |card| {
            card.child(
                mono(
                    relay
                        .node
                        .clone()
                        .unwrap_or_else(|| "ノード未定".to_owned()),
                    cx,
                )
                .text_color(theme.muted_foreground),
            )
        })
        .children(
            relay
                .addresses
                .as_ref()
                .map(|addresses| mono(external(addresses), cx).text_color(theme.muted_foreground)),
        )
}

/// What to register in DNS.
fn external(addresses: &[IpAddr]) -> String {
    if addresses.is_empty() {
        return "外部 IP はまだありません".to_owned();
    }
    let list: Vec<String> = addresses.iter().map(ToString::to_string).collect();
    format!("外部 IP {}", list.join(", "))
}

fn group(group: &Group, most: u64, cx: &App) -> Div {
    let theme = cx.theme();
    let hue = hue(&group.name, cx);
    let serving = group.role == Role::Serving;
    let arrow = h_flex()
        .h(px(30.))
        .w_full()
        .justify_center()
        .when(serving, |arrow| {
            arrow
                .gap_1p5()
                .child(Icon::new(IconName::ArrowDown).small().text_color(hue))
                .child(div().text_xs().child("新しい接続"))
        });
    v_flex().flex_1().min_w(px(190.)).child(arrow).child(
        v_flex()
            .w_full()
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(if serving { hue } else { theme.border })
            .when(serving, |column| column.bg(hue.opacity(0.06)))
            .when(!serving, |column| column.border_dashed())
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .child(div().flex_shrink_0().size_2p5().rounded_sm().bg(hue))
                            // The tag may be cut short, but not the name.
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_semibold()
                                    .child(group.name.clone()),
                            )
                            .child(
                                mono(short(&group.tag), cx)
                                    .truncate()
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(chip(
                        group.role.label(),
                        if serving { hue } else { theme.muted_foreground },
                    )),
            )
            .children(group.relays.iter().map(|one| relay(one, hue, most, cx)))
            .when(group.relays.is_empty(), |column| {
                column.child(muted("リレーはありません", cx))
            }),
    )
}

/// `was` is the picture before the change, to say where new clients went.
pub fn relay_map(map: &Map, was: Option<&Map>, cx: &App) -> Div {
    let theme = cx.theme();
    let target = |map: &Map| {
        map.shared.as_ref().map(|shared| {
            shared
                .target
                .clone()
                .unwrap_or_else(|| "全グループ".to_owned())
        })
    };
    let goes = target(map).map(|now| match was.and_then(target) {
        Some(was) if was != now => format!("宛先が {was} から {now} に変わります"),
        _ => format!("宛先は {now}"),
    });
    // Bars of both pictures share one scale.
    let most = map.most_sessions().max(was.map_or(0, Map::most_sessions));
    let shared = match &map.shared {
        Some(shared) => h_flex()
            .w_full()
            .justify_center()
            .gap_2()
            .child(Icon::new(IconName::Globe).small())
            .child("共有アドレス")
            .child(
                mono(format!("{}:{}", shared.service, shared.port), cx)
                    .text_color(theme.muted_foreground)
                    .truncate(),
            )
            .when(!shared.addresses.is_empty(), |row| {
                row.child(mono(external(&shared.addresses), cx).text_color(theme.muted_foreground))
            }),
        None => h_flex()
            .w_full()
            .justify_center()
            .child("共有アドレスはなく、各リレーの名前で直接つながります"),
    };
    v_flex()
        .w_full()
        .child(
            v_flex()
                .w_full()
                .py_2()
                .px_3()
                .gap_1()
                .rounded_lg()
                .bg(theme.muted)
                .text_sm()
                .child(shared)
                .children(goes.map(|goes| h_flex().justify_center().text_xs().child(goes))),
        )
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap_3()
                .children(map.groups.iter().map(|one| group(one, most, cx))),
        )
        .when(map.groups.is_empty(), |all| {
            all.child(muted("リレーはまだありません", cx).pt_3())
        })
}
