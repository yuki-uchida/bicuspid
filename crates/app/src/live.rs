//! ライブ: how the cluster moves, step by step.

use std::collections::{BTreeMap, BTreeSet};

use bicuspid_core::{
    review::Tool,
    tf::progress::{Outcome, Progress},
    watch::{Event, EventKind, Sample, Step, StepState, Watch},
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, alert::Alert, button::*,
    chart::AreaChart, h_flex, slider::Slider, tooltip::Tooltip, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;

use crate::{
    app::Workspace,
    draw::{Tints, card, clock, event_color, heading, muted, release_list, stamp, step_mark},
    estate::View,
    icons,
    pictures::Sheet,
    space::{Playback, Space, Tape},
    stage::{
        Look,
        ink::{At, Pen},
    },
};

/// More points than this cannot be told apart on the screen.
const POINTS: usize = 240;
const EVENTS: usize = 200;

impl Workspace {
    pub fn live_page(&self, space: &Space, cx: &mut Context<Self>) -> Sheet {
        let Some(watch) = &space.watch else {
            return self.waiting(space, cx);
        };
        let steps = watch.steps();
        let way_back = space
            .watched
            .and_then(|watched| watched.way_back)
            .map(|way_back| muted(format!("戻すとき: {way_back}"), cx));
        let progress = space.progress();
        let mut events: Vec<&Event> = watch
            .events
            .iter()
            .chain(progress.into_iter().flat_map(|progress| &progress.events))
            .collect();
        // Until the operator starts the command, there is nothing to show yet.
        let awaited = space.follow.is_some()
            && space
                .environment()
                .and_then(|environment| environment.terraform.as_ref()?.log.as_ref())
                .is_some()
            && space
                .watched
                .is_some_and(|watched| watched.tool == Tool::Terraform);
        events.sort_by_key(|event| event.at);
        let sites = space
            .reviewed
            .ready()
            .map_or(&[][..], |reviewed| &reviewed.sites);
        let mut top: Vec<AnyElement> = self.lost(space, cx).into_iter().collect();
        top.extend(space.playback().and_then(|playback| ends(playback, cx)));
        top.extend(space.follow.as_ref().map(|follow| {
            let folder = follow.folder.clone();
            let id = space.id;
            h_flex()
                .justify_between()
                .gap_3()
                .child(
                    muted(
                        match &follow.tape {
                            Tape::Running(_) => "動きを記録しています。ほかの画面に移っても続きます。Bicuspid を終了すると止まり、次に開いたときに続きから見守れます。".to_owned(),
                            Tape::Broken(reason) => format!("記録は途中で止まりました。画面の表示は続きます。{reason}"),
                        },
                        cx,
                    )
                    .text_xs()
                    .flex_1()
                    .min_w_0(),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_2()
                        .child(
                            Button::new("show-folder")
                                .small()
                                .icon(IconName::FolderOpen)
                                .label("記録を開く")
                                .on_click(move |_, _, cx| cx.reveal_path(&folder)),
                        )
                        .child(
                            Button::new("stop-follow")
                                .small()
                                .label("見守りを終える")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.stop_following(id, cx)),
                                ),
                        ),
                )
                .into_any_element()
        }));
        top.extend(
            watch
                .finished_at
                .map(|at| finished(space, at, watch, &steps, cx).into_any_element()),
        );
        if !steps.is_empty() {
            top.push(pipeline(&steps, cx).into_any_element());
        }
        let list = (self.look() == Look::List).then(|| {
            let scene = watch.scene();
            release_list(&scene, &space.tints, scene.map.most_load(), cx).into_any_element()
        });
        let more = v_flex()
            .w_full()
            .gap_4()
            .when(awaited || progress.is_some(), |page| {
                page.child(terraform(progress, cx).when(!sites.is_empty(), |card| {
                    card.child(self.estate(
                        sites,
                        View {
                            is_plan: true,
                            progress,
                            findings: &[],
                        },
                        cx,
                    ))
                }))
            })
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_4()
                    .children(load(watch, &space.tints, cx).map(|chart| chart.flex_1().min_w_0()))
                    .child(
                        timeline(&events, watch.last.taken_at, cx)
                            .when(watch.last.load.is_some(), |list| {
                                list.w(px(400.)).flex_shrink_0()
                            }),
                    ),
            )
            .children(way_back);
        let player = space
            .playback()
            .map(|playback| self.player(space.id, playback, watch, &space.tints, cx));
        let trend = v_flex().flex_1().min_w_0().gap_1().children(player);
        let trend = if space.playback().is_none() {
            trend.child(
                div()
                    .h(px(56.))
                    .child(trend_line(watch, None, &space.tints, cx)),
            )
        } else {
            trend
        };
        let foot =
            h_flex()
                .w_full()
                .gap_5()
                .child(trend)
                .child(latest(&events, watch.last.taken_at, cx));
        Sheet {
            top,
            body: list,
            more: Some(("推移とできごと".into(), more.into_any_element())),
            foot: Some(foot.into_any_element()),
        }
    }

    fn player(
        &self,
        id: u64,
        playback: &Playback,
        watch: &Watch,
        tints: &Tints,
        cx: &mut Context<Self>,
    ) -> Div {
        let (at, all) = (playback.at, playback.length());
        let ended = at + 1 == all;
        let track = (all > 1).then(|| {
            v_flex()
                .w_full()
                .child(
                    div()
                        .h(px(34.))
                        .child(trend_line(watch, Some(playback), tints, cx)),
                )
                .child(marks(playback, &watch.events, cx))
                .child(
                    Slider::new(&self.slider)
                        .horizontal()
                        .accessibility_label("記録の中の時刻"),
                )
        });
        let controls = h_flex()
            .gap_3()
            .child(
                Button::new("play")
                    .small()
                    .primary()
                    .icon(if playback.playing {
                        IconName::Pause
                    } else {
                        IconName::Play
                    })
                    .label(match (playback.playing, ended) {
                        (true, _) => "一時停止",
                        (false, true) => "もう一度見る",
                        (false, false) => "再生",
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.play(id, cx))),
            )
            .child(
                Button::new("step-back")
                    .small()
                    .icon(IconName::ChevronLeft)
                    .tooltip("1 つ戻る")
                    .accessibility_label("1 つ戻る")
                    .on_click(cx.listener(move |this, _, _, cx| this.step(id, -1, cx))),
            )
            .child(
                Button::new("step")
                    .small()
                    .icon(IconName::ChevronRight)
                    .tooltip("1 つ進む")
                    .accessibility_label("1 つ進む")
                    .on_click(cx.listener(move |this, _, _, cx| this.step(id, 1, cx))),
            )
            .child(muted(format!("記録 {} / {all}", at + 1), cx))
            .children(
                playback
                    .recording
                    .states
                    .get(at)
                    .map(|state| muted(format!("{} の状態", clock(state.taken_at)), cx)),
            );
        h_flex()
            .w_full()
            .gap_5()
            .child(controls.flex_shrink_0())
            .children(track.map(|track| track.flex_1().min_w_0()))
    }
}

/// How a recording ends, when there is something to say about it.
fn ends(playback: &Playback, cx: &App) -> Option<AnyElement> {
    let Some(reason) = playback.recording.ended.as_deref() else {
        return Some(
            Alert::warning(
                "cut-short",
                "記録している途中で Bicuspid が止まったか、ファイルが壊れています。この記録からは、その後にどうなったかは分かりません。bicuspid watch を Ctrl+C で止めたときも、こうなります。",
            )
            .title("この記録は、終わりが欠けています")
            .into_any_element(),
        );
    };
    let is_last = playback.at + 1 == playback.length();
    (is_last && !reason.is_empty()).then(|| {
        muted(format!("記録はここまでです。{reason}。"), cx)
            .text_xs()
            .into_any_element()
    })
}

/// What was counted for each group up to now, on the same scale of time as the
/// slider. Where nobody could count there is no line.
fn trend_line(
    watch: &Watch,
    playback: Option<&Playback>,
    tints: &Tints,
    cx: &App,
) -> impl IntoElement + use<> {
    let samples = &watch.samples;
    let (first, last) = (samples.first(), samples.last());
    let all = first.zip(last).map_or(1., |(first, last)| {
        last.at.duration_since(first.at).as_secs_f32().max(1.)
    });
    let place = |at: Timestamp| match playback {
        Some(playback) => {
            let states = &playback.recording.states;
            let index = states.partition_point(|state| state.taken_at < at);
            index as f32 / (states.len().max(2) - 1) as f32
        }
        None => first.map_or(0., |first| at.duration_since(first.at).as_secs_f32() / all),
    };
    let names: BTreeSet<&String> = samples.iter().flat_map(|one| one.groups.keys()).collect();
    let most = samples.iter().flat_map(|one| one.groups.values());
    let most = most.max().copied().unwrap_or(0).max(1) as f32;
    let is_dark = cx.theme().is_dark();
    let lines: Vec<(Hsla, Vec<Vec<At>>)> = names
        .into_iter()
        .map(|name| {
            let known = samples.chunk_by(|a, b| {
                let unseen = watch.gaps.iter().any(|(from, _)| *from == a.at);
                !unseen && a.groups.contains_key(name) == b.groups.contains_key(name)
            });
            let lines = known.map(|part| {
                let points = part.iter().filter_map(|one| {
                    Some(At(place(one.at), 1. - *one.groups.get(name)? as f32 / most))
                });
                points.collect::<Vec<At>>()
            });
            let lines = lines.filter(|line| !line.is_empty()).collect();
            (tints.of(name, is_dark), lines)
        })
        .collect();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (wide, high): (f32, f32) = (bounds.size.width.into(), bounds.size.height.into());
            let mut pen = Pen {
                window,
                origin: bounds.origin,
            };
            let spot = |at: &At| At(at.0 * wide, 3. + at.1 * (high - 6.));
            for (color, parts) in &lines {
                for part in parts {
                    let points: Vec<At> = part.iter().map(spot).collect();
                    pen.line(&points, 2., *color, None);
                    if let Some(end) = points.last() {
                        pen.dot(*end, 3., *color);
                    }
                }
            }
        },
    )
    .size_full()
}

/// The last things that happened, always in sight.
fn latest(events: &[&Event], today: Timestamp, cx: &App) -> Div {
    let rows = events.iter().rev().take(3).map(|event| {
        h_flex()
            .gap_1p5()
            .text_xs()
            .child(
                div()
                    .flex_shrink_0()
                    .size_1p5()
                    .rounded_full()
                    .bg(event_color(event.kind, cx)),
            )
            .child(muted(stamp(event.at, today), cx).text_xs().flex_shrink_0())
            .child(div().min_w_0().truncate().child(event.text.clone()))
    });
    v_flex()
        .w(px(330.))
        .flex_shrink_0()
        .gap_0p5()
        .children(rows)
        .when(events.is_empty(), |list| {
            list.child(muted("まだ何も変わっていません", cx).text_xs())
        })
}

/// What has happened so far, above the place in the recording where it did.
fn marks(playback: &Playback, events: &[Event], cx: &App) -> Div {
    let states = &playback.recording.states;
    let last = (states.len().max(2) - 1) as f32;
    let mut seen = BTreeMap::new();
    for event in events {
        let index = states.partition_point(|state| state.taken_at < event.at);
        // One mark for a moment, and a problem is never hidden behind others.
        let mark = seen.entry(index).or_insert(event.kind);
        if event.kind == EventKind::Problem {
            *mark = event.kind;
        }
    }
    div()
        .relative()
        .w_full()
        .h(px(10.))
        .children(seen.into_iter().map(|(index, kind)| {
            div()
                .absolute()
                .left(relative((index as f32 / last).min(1.)))
                .ml(px(-3.))
                .size_1p5()
                .rounded_full()
                .bg(event_color(kind, cx))
        }))
}

/// The steps from left to right, joined as far as the change has come.
fn pipeline(steps: &[Step], cx: &App) -> Div {
    let theme = cx.theme();
    let color = |state: StepState| match state {
        StepState::Waiting => theme.muted_foreground,
        StepState::Doing => theme.info,
        StepState::Done => theme.success,
        StepState::DoneBadly => theme.warning,
        StepState::Unknown => theme.magenta,
        StepState::Problem => theme.danger,
    };
    let is_past = |step: &Step| !matches!(step.state, StepState::Waiting | StepState::Doing);
    let count = steps.len();
    let is_long = count > 4;
    h_flex()
        .w_full()
        .gap_2()
        .children(steps.iter().enumerate().flat_map(|(index, step)| {
            let color = color(step.state);
            let waits = step.state == StepState::Waiting;
            let sign = div()
                .relative()
                .flex_shrink_0()
                .size_8()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if waits { theme.border } else { color })
                .when(waits, |sign| sign.border_dashed())
                .bg(if waits {
                    theme.background
                } else {
                    color.opacity(0.14)
                })
                .child(Icon::new(icons::step(step.kind)).size_4().text_color(color))
                .when(!waits, |sign| {
                    sign.child(
                        div()
                            .absolute()
                            .right(px(-7.))
                            .bottom(px(-5.))
                            .rounded_full()
                            .bg(theme.background)
                            .child(step_mark(step.state, cx)),
                    )
                });
            let words = format!("{}: {}", step.title, step.detail);
            let part = h_flex()
                .id(("step-of", index))
                // The shortest title in one line.
                .min_w(px(108.))
                .gap_2()
                .child(sign)
                .child(
                    v_flex()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .line_clamp(2)
                                .when(waits, |title| title.text_color(theme.muted_foreground))
                                .when(step.state == StepState::Doing, |title| {
                                    title.font_semibold()
                                })
                                .child(step.title.clone()),
                        )
                        .child(
                            muted(step.detail.clone(), cx)
                                .text_size(px(10.5))
                                .truncate(),
                        ),
                )
                .tooltip(move |window, cx| Tooltip::new(words.clone()).build(window, cx))
                .into_any_element();
            let line = (index + 1 < count).then(|| {
                div()
                    .flex_1()
                    .min_w(px(if is_long { 8. } else { 24. }))
                    .h(px(3.))
                    .rounded_full()
                    .bg(if is_past(step) { color } else { theme.border })
                    .into_any_element()
            });
            [Some(part), line].into_iter().flatten()
        }))
}

/// Bicuspid was closed while it followed a change.
pub fn unfinished(id: u64, cx: &mut Context<Workspace>) -> Div {
    v_flex()
        .gap_2()
        .child(
            Alert::warning(
                "unfinished",
                "Bicuspid を終了した後の動きは、記録にありません。続きから見守ると、いまの状態と比べて、変更がどこまで進んだかを見られます。",
            )
            .title("前の変更の見守りが、途中で終わっています"),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("resume")
                        .small()
                        .primary()
                        .label("続きから見守る")
                        .on_click(cx.listener(move |this, _, _, cx| this.resume(id, cx))),
                )
                .child(
                    Button::new("close-unfinished")
                        .small()
                        .label("見守りを終える")
                        .on_click(cx.listener(move |this, _, _, cx| this.close_unfinished(id, cx))),
                ),
        )
}

/// The change is over; whether it went well is said in the same breath.
fn finished(space: &Space, at: Timestamp, watch: &Watch, steps: &[Step], cx: &App) -> Div {
    let still = watch.is_finished();
    let fine = still && steps.iter().all(|step| step.state == StepState::Done);
    let at = match watch.finished_since {
        Some(since) => format!("{}〜{} の間", clock(since), clock(at)),
        None => format!("{} ", clock(at)),
    };
    let (icon, color, title) = if fine {
        (
            IconName::CircleCheck,
            cx.theme().success,
            format!("確認した変更が、{at}に、確認したとおりに終わりました"),
        )
    } else if still {
        (
            IconName::TriangleAlert,
            cx.theme().warning,
            format!("変更は {at}に終わりましたが、下の進み具合に確かめることが残っています"),
        )
    } else {
        (
            IconName::CircleX,
            cx.theme().danger,
            format!(
                "変更は {at}に終わりましたが、その後で Pod の状態が変わりました。下の進み具合と「できごと」を確かめてください"
            ),
        )
    };
    let next = space
        .watched
        .and_then(|watched| watched.next)
        .filter(|_| fine);
    h_flex()
        .w_full()
        .items_start()
        .gap_3()
        .px_3()
        .py_1p5()
        .text_sm()
        .rounded_lg()
        .bg(color.opacity(0.12))
        .child(Icon::new(icon).text_color(color))
        .child(
            v_flex()
                .min_w_0()
                .child(div().font_medium().child(title))
                .children(watch.disturbed_at.filter(|_| still).map(|at| {
                    muted(
                        format!(
                            "ただし、終わった後の {} に Pod の状態が一度変わり、また元に戻りました。何が起きたかは「できごと」にあります。",
                            clock(at)
                        ),
                        cx,
                    )
                }))
                .children(next.map(|next| muted(format!("次: {next}"), cx))),
        )
}

fn steps(steps: &[Step], cx: &App) -> Vec<Div> {
    steps
        .iter()
        .map(|step| {
            h_flex()
                .w_full()
                .items_start()
                .gap_3()
                .text_sm()
                .child(
                    div()
                        .w(px(18.))
                        .flex_shrink_0()
                        .pt_0p5()
                        .child(step_mark(step.state, cx)),
                )
                .child(
                    div()
                        .w(px(240.))
                        .flex_shrink_0()
                        .when(step.state == StepState::Waiting, |title| {
                            title.text_color(cx.theme().muted_foreground)
                        })
                        .child(step.title.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(cx.theme().muted_foreground)
                        .child(step.detail.clone()),
                )
        })
        .collect()
}

fn terraform(progress: Option<&Progress>, cx: &App) -> Div {
    let Some(progress) = progress else {
        return card(cx).child(heading("Terraform はまだ始まっていません"));
    };
    let title = match progress.outcome {
        Outcome::Waiting => "Terraform の適用を待っています",
        Outcome::Running => "Terraform が適用しています",
        Outcome::Done => "Terraform の適用が終わりました",
        Outcome::Failed => "Terraform の適用は途中で失敗しました。終わったものは元に戻りません",
    };
    let silent = progress.is_silent(Timestamp::now());
    let list: Vec<Step> = progress
        .steps
        .iter()
        .map(|(_, step)| step.clone())
        .collect();
    // The log stays after the apply, so this may be about last week.
    let last = progress
        .last_at
        .map(|at| muted(format!("最後の記録は {}", stamp(at, Timestamp::now())), cx));
    card(cx)
        .child(v_flex().child(heading(title)).children(last))
        .when(silent, |card| {
            card.child(Alert::warning(
                "silent",
                "ログが途切れています。適用が止まったのか続いているのかは分かりません。実行した端末を確かめてください。",
            ))
        })
        .children(steps(&list, cx))
}

/// The samples at even steps of time, whatever the time between two looks was.
/// A count that nobody could read is left out, and never drawn as 0.
pub fn points(samples: &[Sample], gaps: &[(Timestamp, Timestamp)]) -> Vec<Sample> {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return Vec::new();
    };
    let all = last.at.duration_since(first.at).as_secs();
    // ponytail: a spike shorter than a step can be missed on watches over 8 minutes.
    let step = (all / POINTS as i64 + 1).max(2);
    let mut seen = samples.iter().peekable();
    let mut now = first;
    (0..=all / step)
        .rev()
        .map(|index| last.at - jiff::SignedDuration::from_secs(index * step))
        .map(|at| {
            while let Some(next) = seen.next_if(|next| next.at <= at) {
                now = next;
            }
            let unseen = gaps.iter().any(|(from, to)| *from < at && at < *to);
            Sample {
                at,
                groups: if unseen {
                    BTreeMap::new()
                } else {
                    now.groups.clone()
                },
            }
        })
        .collect()
}

/// The stretches in which the count of this group is known. The chart joins
/// the points around a missing one, so each stretch is a line of its own.
pub fn stretches(points: &[Sample], group: &str) -> Vec<(Timestamp, Timestamp)> {
    let known = |point: &Sample| point.groups.contains_key(group);
    points
        .chunk_by(|a, b| known(a) == known(b))
        .filter_map(|stretch| {
            Some((
                stretch.first().filter(|point| known(point))?,
                stretch.last()?,
            ))
        })
        .map(|(first, last)| (first.at, last.at))
        .collect()
}

fn counts_at(point: &Sample, names: &BTreeSet<String>, tints: &Tints, cx: &App) -> Div {
    let rows = names.iter().map(|name| {
        let count = point
            .groups
            .get(name)
            .map_or_else(|| "不明".to_owned(), u64::to_string);
        h_flex()
            .gap_1p5()
            .child(
                div()
                    .size_2()
                    .rounded_sm()
                    .bg(tints.of(name, cx.theme().is_dark())),
            )
            .child(format!("{name} {count}"))
    });
    v_flex()
        .gap_1()
        .child(muted(clock(point.at), cx))
        .children(rows)
}

/// How what is counted moves. `None` when the team counts nothing.
fn load(watch: &Watch, tints: &Tints, cx: &App) -> Option<Div> {
    let samples = &watch.samples;
    let load = watch.last.load.as_ref()?;
    let hue = {
        let (tints, is_dark) = (tints.clone(), cx.theme().is_dark());
        move |name: &str| tints.of(name, is_dark)
    };
    let names: BTreeSet<String> = samples
        .iter()
        .flat_map(|sample| sample.groups.keys().cloned())
        .collect();
    let base = card(cx).child(heading(format!("{}の動き", load.name)));
    if names.is_empty() {
        let reason = load.counts.reason().unwrap_or("まだ数えていません");
        return Some(base.child(muted(reason.to_owned(), cx)));
    }
    let points = points(samples, &watch.gaps);
    let most = points
        .iter()
        .flat_map(|point| point.groups.values())
        .max()
        .copied()
        .unwrap_or(0);
    // Four steps of whole numbers.
    let top = most.max(1).next_multiple_of(4);
    let legend = h_flex().gap_4().children(names.iter().map(|name| {
        let count = samples.last().and_then(|last| last.groups.get(name));
        let count = count.map_or_else(|| "不明".to_owned(), u64::to_string);
        h_flex()
            .gap_1p5()
            .text_sm()
            .child(div().size_2p5().rounded_sm().bg(hue(name)))
            .child(name.clone())
            .child(div().font_semibold().child(count))
    }));
    let ticks = points.len().div_ceil(4).max(1);
    let mut lines: Vec<_> = names
        .iter()
        .flat_map(|name| {
            let known = stretches(&points, name).into_iter().enumerate();
            known.map(move |(index, known)| (index, name, known))
        })
        .collect();
    // The dots under the pointer take the colours of the first lines.
    lines.sort_by_key(|(index, ..)| *index);
    let chart = lines.into_iter().fold(
        AreaChart::new(points)
            .id("load")
            .accessibility_label(format!("ワークロードごとの{}", load.name))
            .x(|point: &Sample| clock(point.at))
            .y_axis(true)
            .y_domain(0., top as f64)
            .y_padding(0., 0.)
            .y_tick_format(|count| format!("{count:.0}"))
            .tick_margin(ticks)
            .tooltip_content({
                let (names, tints) = (names.clone(), tints.clone());
                move |point: &Sample, _, cx| counts_at(point, &names, &tints, cx)
            })
            .appear(false),
        |chart, (_, name, (from, to))| {
            let (key, color) = (name.clone(), hue(name));
            chart
                .y(move |point: &Sample| {
                    point
                        .groups
                        .get(&key)
                        .filter(|_| (from..=to).contains(&point.at))
                        .map_or(f64::NAN, |count| *count as f64)
                })
                .stroke(color)
                .fill(color.opacity(0.08))
                .step_after()
        },
    );
    let unseen = watch.gaps.last().map(|(from, to)| {
        let more = match watch.gaps.len() {
            1 => String::new(),
            count => format!("（ほかに {} 回）", count - 1),
        };
        format!("{}〜{} は読めていません{more}。", clock(*from), clock(*to))
    });
    let double = (!load.is_rate)
        .then(|| "つなぎ直している間は、合計が一時的に多く見えることがあります。".to_owned());
    let note: String = unseen.into_iter().chain(double).collect();
    Some(
        base.child(legend)
            .child(div().w_full().h(px(170.)).child(chart))
            .when(!note.is_empty(), |card| {
                card.child(muted(note, cx).text_xs())
            }),
    )
}

fn timeline(events: &[&Event], today: Timestamp, cx: &App) -> Div {
    card(cx)
        .child(heading("できごと"))
        .when(events.is_empty(), |card| {
            card.child(muted("まだ何も変わっていません", cx))
        })
        .children(events.iter().rev().take(EVENTS).map(|event| {
            h_flex()
                .w_full()
                .items_start()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex_shrink_0()
                        .mt_1p5()
                        .size_2()
                        .rounded_full()
                        .bg(event_color(event.kind, cx)),
                )
                .child(muted(stamp(event.at, today), cx).flex_shrink_0())
                .child(div().flex_1().min_w_0().child(event.text.clone()))
        }))
}
