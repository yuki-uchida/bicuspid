//! The pieces every page is made of, and the picture of a release in words.

use std::{collections::BTreeMap, net::IpAddr};

use bicuspid_core::{
    assess::{Fate, Level, Verdict},
    diff::{Action, FieldChange},
    live::in_short,
    map::{Entry, Group, Replica, Role, State},
    scene::Scene,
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
/// and none of them means good or bad. Further workloads share a grey, because
/// more hues than this cannot be told apart. Their names are always next to it.
const HUES: [(u32, u32); 4] = [
    (0x257de0, 0x338ced),
    (0x00b894, 0x00a888),
    (0x6a4ce2, 0x9887ef),
    (0x64748b, 0x94a3b8),
];

/// Which workload has which colour, on every page. The first ones seen have
/// one of their own, and keep it whatever comes later.
#[derive(Debug, Clone, Default)]
pub struct Tints(BTreeMap<String, usize>);

impl Tints {
    /// Nobody should have to read `blue` in green.
    pub fn wanted(name: &str) -> Option<usize> {
        let mut words = name.split(['-', '.']);
        words.find_map(|word| ["blue", "green"].iter().position(|hue| *hue == word))
    }

    pub fn learn<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        let last = HUES.len() - 1;
        let mut names: Vec<&str> = names.into_iter().collect();
        names.sort_by_key(|name| Self::wanted(name).is_none());
        for name in names {
            if !self.0.contains_key(name) {
                let is_free = |index: &usize| !self.0.values().any(|used| used == index);
                let index = Self::wanted(name).into_iter().chain(0..last).find(is_free);
                self.0.insert(name.to_owned(), index.unwrap_or(last));
            }
        }
    }

    pub fn of(&self, name: &str, is_dark: bool) -> Hsla {
        let index = self.0.get(name).copied().unwrap_or(HUES.len() - 1);
        let (light, dark) = HUES[index];
        rgb(if is_dark { dark } else { light }).into()
    }
}

/// What the team has chosen to count, in words.
pub fn told(measure: &str, count: Option<u64>) -> String {
    match count {
        Some(count) => format!("{count} {measure}"),
        None => format!("{measure}は不明"),
    }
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

fn state_color(state: State, cx: &App) -> Hsla {
    match state {
        State::Ready | State::Planned(Fate::Keeps) => cx.theme().success,
        State::Starting | State::Missing | State::Planned(Fate::Starts) => cx.theme().info,
        State::Draining | State::Planned(Fate::Stops | Fate::Replaced | Fate::MayStop) => {
            cx.theme().warning
        }
        State::Problem => cx.theme().danger,
    }
}

/// How the counts of one list are shown: their name, and the longest bar.
#[derive(Clone, Copy)]
struct Scale<'a> {
    measure: &'a str,
    most: u64,
}

fn pod(pod: &Replica, hue: Hsla, scale: Option<Scale>, cx: &App) -> Div {
    let theme = cx.theme();
    let color = state_color(pod.state, cx);
    let planned = matches!(pod.state, State::Planned(_));
    let (coming, leaving) = (pod.state.is_coming(), pod.state.is_leaving());
    let count = scale
        .filter(|_| !matches!(pod.state, State::Missing | State::Planned(Fate::Starts)))
        .map(|scale| {
            let share = pod
                .load
                .filter(|_| scale.most > 0)
                .map_or(0., |count| count as f32 / scale.most as f32);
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
                        .child(told(scale.measure, pod.load)),
                )
        });
    v_flex()
        .w_full()
        .p_2()
        .gap_1p5()
        .rounded_md()
        .border_1()
        .border_color(if pod.state == State::Problem {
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
                .child(mono(pod.name.clone(), cx).max_w_full())
                .child(match pod.state {
                    State::Starting | State::Draining => h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .text_xs()
                        .child(Spinner::new().xsmall())
                        .child(pod.state.label()),
                    state => chip(state.label(), color),
                }),
        )
        .when(pod.is_old, |card| {
            card.child(h_flex().child(chip(format!("前の版 {}", pod.tag), theme.muted_foreground)))
        })
        .children(count)
        .children(pod.problem.clone().map(|problem| {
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
        .when(!planned || pod.node.is_some(), |card| {
            let node = pod.node.clone();
            card.child(
                mono(node.unwrap_or_else(|| "ノード未定".to_owned()), cx)
                    .text_color(theme.muted_foreground),
            )
        })
        .children(
            pod.addresses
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

fn group(group: &Group, hue: Hsla, scale: Option<Scale>, cx: &App) -> Div {
    let theme = cx.theme();
    let serving = group.role == Role::Serving;
    let scale = scale.filter(|_| group.is_measured);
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
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .max_w_full()
                            .gap_2()
                            .child(div().flex_shrink_0().size_2p5().rounded_sm().bg(hue))
                            .child(
                                div()
                                    .min_w_0()
                                    .font_semibold()
                                    .child(group.name().to_owned()),
                            )
                            .child(
                                mono(group.tag.clone(), cx)
                                    .flex_shrink_0()
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(chip(
                        group.role.label(),
                        if serving { hue } else { theme.muted_foreground },
                    )),
            )
            .children(group.pods.iter().map(|one| pod(one, hue, scale, cx)))
            .when(group.pods.is_empty(), |column| {
                column.child(muted("Pod はありません", cx))
            }),
    )
}

/// A way in, and where it leads.
fn entry(entry: &Entry, scene: &Scene, cx: &App) -> Div {
    let theme = cx.theme();
    let left: Vec<&str> = scene
        .turns
        .iter()
        .filter(|(from, _)| *from == entry.id)
        .map(|(_, id)| id.name.as_str())
        .collect();
    let goes: Vec<&str> = entry
        .targets
        .iter()
        .filter(|id| !scene.turns.contains(&(entry.id.clone(), (*id).clone())))
        .map(|id| id.name.as_str())
        .collect();
    let goes = if goes.is_empty() {
        "ありません".to_owned()
    } else {
        goes.join(", ")
    };
    let goes = if left.is_empty() {
        format!("行き先: {goes}")
    } else {
        format!("行き先: {} → {goes}", left.join(", "))
    };
    let ports: Vec<String> = entry.ports.iter().map(ToString::to_string).collect();
    h_flex()
        .w_full()
        .flex_wrap()
        .justify_center()
        .gap_x_3()
        .gap_y_1()
        .child(
            h_flex()
                .gap_1p5()
                .child(Icon::new(IconName::Globe).small())
                .child(format!("{}:{}", entry.id, ports.join(","))),
        )
        .children((!entry.hosts.is_empty()).then(|| mono(entry.hosts.join(", "), cx)))
        .children(
            (!entry.addresses.is_empty())
                .then(|| mono(external(&entry.addresses), cx).text_color(theme.muted_foreground)),
        )
        .child(div().text_xs().child(goes))
}

/// The scene in words and tables. `most` is the longest bar of all lists that
/// are to be compared.
pub fn release_list(scene: &Scene, tints: &Tints, most: u64, cx: &App) -> Div {
    let theme = cx.theme();
    let map = &scene.map;
    let is_dark = theme.is_dark();
    let scale = map
        .measure
        .as_deref()
        .map(|measure| Scale { measure, most });
    let lanes: Vec<&Group> = map
        .groups
        .iter()
        .filter(|group| scene.front.contains(&group.id))
        .collect();
    let is_empty = lanes.is_empty();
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
                .when(map.entries.is_empty(), |list| {
                    list.child(h_flex().justify_center().child("外からの入口はありません"))
                })
                .children(map.entries.iter().map(|one| entry(one, scene, cx))),
        )
        .child(
            h_flex()
                .w_full()
                .items_start()
                .flex_wrap()
                .gap_3()
                .children(
                    lanes
                        .into_iter()
                        .map(|one| group(one, tints.of(one.name(), is_dark), scale, cx)),
                ),
        )
        .when(is_empty, |all| {
            all.child(muted("動いているものはありません", cx).pt_3())
        })
}

#[cfg(test)]
mod tests {
    use super::Tints;

    #[test]
    fn a_name_with_a_colour_gets_that_colour() {
        let mut tints = Tints::default();
        tints.learn(["api", "web-blue", "web-green", "web-green"]);
        let before = tints.clone();
        tints.learn(["shop-blue", "worker"]);
        let hue = |name| tints.0[name];
        assert_eq!(["web-blue", "web-green", "api"].map(hue), [0, 1, 2]);
        // Whatever comes later has no colour of its own, and takes none away.
        assert_eq!(["shop-blue", "worker"].map(hue), [3, 3]);
        assert!(before.0.iter().all(|(name, index)| tints.0[name] == *index));
    }
}
