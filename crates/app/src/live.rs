//! ライブ: how the cluster moves, step by step.

use cutover_core::{
    live::LiveState,
    map::Map,
    phase::Phase,
    review::Tool,
    tf::progress::{Outcome, Progress},
    watch::{Event, Sample, Step, StepState},
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, alert::Alert, button::*,
    chart::AreaChart, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;

use crate::{
    app::Workspace,
    draw::{card, clock, event_color, heading, hue, muted, relay_map, stamp, step_mark},
    space::{Playback, Space, Tape},
};

/// More points than this cannot be told apart on the screen.
const POINTS: usize = 240;
const EVENTS: usize = 200;

impl Workspace {
    pub fn live_page(&self, space: &Space, cx: &mut Context<Self>) -> AnyElement {
        let Some(watch) = &space.watch else {
            return self.waiting(space, cx);
        };
        let steps = watch.steps();
        let way_back = space
            .reviewed
            .ready()
            .and_then(|reviewed| reviewed.review.way_back)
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
                .reviewed
                .ready()
                .is_some_and(|reviewed| reviewed.review.tool == Tool::Terraform);
        events.sort_by_key(|event| event.at);
        v_flex()
            .w_full()
            .gap_4()
            .children(self.lost(space, cx))
            .children(space.playback().map(|playback| self.player(space.id, playback, cx)))
            .children(space.follow.as_ref().map(|follow| {
                let folder = follow.folder.clone();
                let id = space.id;
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(muted(
                        match &follow.tape {
                            Tape::Running(_) => "動きを記録しています。「見守りを終える」を押すまで、ほかの画面に移っても続きます。Cutover を終了すると止まります。".to_owned(),
                            Tape::Broken(reason) => format!("記録は途中で止まりました。画面の表示は続きます。{reason}"),
                        },
                        cx,
                    ))
                    .child(
                        h_flex()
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
                                    .on_click(cx.listener(move |this, _, _, cx| this.stop_following(id, cx))),
                            ),
                    )
            }))
            .children(watch.finished_at.map(|at| finished(space, at, watch.is_finished(), &steps, cx)))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_4()
                            .when(!steps.is_empty(), |left| {
                                left.child(card(cx).child(heading("進み具合")).children(self::steps(&steps, cx)).children(way_back))
                            })
                            .when(awaited || progress.is_some(), |left| {
                                left.child(terraform(progress, cx))
                            })
                            .child(card(cx).child(heading("リレー")).child(relay_map(&Map::now(&watch.last), None, cx))),
                    )
                    .child(
                        v_flex()
                            .w(px(360.))
                            .flex_shrink_0()
                            .gap_4()
                            .child(sessions(&watch.samples, &watch.last, cx))
                            .child(timeline(&events, watch.last.taken_at, cx)),
                    ),
            )
            .into_any_element()
    }

    fn player(&self, id: u64, playback: &Playback, cx: &mut Context<Self>) -> Div {
        let (at, all) = (playback.at, playback.states.len());
        let ended = at + 1 == all;
        let cut_short = playback.is_cut_short.then(|| {
            Alert::warning(
                "cut-short",
                "記録している途中で Cutover が止まったか、ファイルが壊れています。この記録からは、その後にどうなったかは分かりません。",
            )
            .title("この記録は、終わりが欠けています")
        });
        let buttons = h_flex()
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
                    .label("1 つ戻る")
                    .on_click(cx.listener(move |this, _, _, cx| this.step(id, -1, cx))),
            )
            .child(
                Button::new("step")
                    .small()
                    .label("1 つ進む")
                    .on_click(cx.listener(move |this, _, _, cx| this.step(id, 1, cx))),
            )
            .child(muted(format!("記録 {} / {all}", at + 1), cx))
            .children(
                playback
                    .states
                    .get(at)
                    .map(|state| muted(format!("{} の状態", clock(state.taken_at)), cx)),
            );
        v_flex().gap_3().children(cut_short).child(buttons)
    }
}

/// The change is over; whether it went well is said in the same breath.
fn finished(space: &Space, at: Timestamp, still: bool, steps: &[Step], cx: &App) -> Div {
    let fine = still && steps.iter().all(|step| step.state == StepState::Done);
    let at = clock(at);
    let (icon, color, title) = if fine {
        (
            IconName::CircleCheck,
            cx.theme().success,
            format!("確認した変更が、{at} に、確認したとおりに終わりました"),
        )
    } else if still {
        (
            IconName::TriangleAlert,
            cx.theme().warning,
            format!("変更は {at} に終わりましたが、下の「進み具合」に確かめることが残っています"),
        )
    } else {
        (
            IconName::CircleX,
            cx.theme().danger,
            format!(
                "変更は {at} に終わりましたが、その後でリレーの状態が変わりました。「進み具合」と「できごと」を確かめてください"
            ),
        )
    };
    let phase = space
        .reviewed
        .ready()
        .and_then(|reviewed| Some(reviewed.saved.release()?.assess().phase));
    // Only the first half of a cutover leads to something else.
    let next = phase.filter(|phase| fine && matches!(phase, Phase::Prepare { .. }));
    h_flex()
        .w_full()
        .items_start()
        .gap_3()
        .p_4()
        .rounded_lg()
        .bg(color.opacity(0.12))
        .child(Icon::new(icon).text_color(color))
        .child(
            v_flex()
                .min_w_0()
                .child(div().font_medium().child(title))
                .children(next.map(|phase| muted(format!("次: {}", phase.next_step()), cx))),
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

fn sessions(samples: &[Sample], now: &LiveState, cx: &App) -> Div {
    let names: Vec<String> = {
        let mut names: Vec<String> = samples
            .iter()
            .flat_map(|sample| sample.groups.keys().cloned())
            .collect();
        names.sort();
        names.dedup();
        names
    };
    let base = card(cx).child(heading("セッション数の動き"));
    if names.is_empty() {
        return base.child(muted(
            now.sessions
                .reason()
                .unwrap_or("まだ数えていません")
                .to_owned(),
            cx,
        ));
    }
    // ponytail: skips samples instead of averaging them; a spike shorter than a step can be missed on watches over 8 minutes.
    let step = samples.len().div_ceil(POINTS);
    let points: Vec<Sample> = samples
        .iter()
        .rev()
        .step_by(step)
        .filter(|sample| !sample.groups.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let most = points
        .iter()
        .flat_map(|point| point.groups.values())
        .max()
        .copied()
        .unwrap_or(0);
    // Four steps of whole sessions.
    let top = most.max(1).next_multiple_of(4);
    let legend = h_flex().gap_4().children(names.iter().map(|name| {
        let count = now
            .group_sessions(name)
            .map_or_else(|| "不明".to_owned(), |count| count.to_string());
        h_flex()
            .gap_1p5()
            .text_sm()
            .child(div().size_2p5().rounded_sm().bg(hue(name, cx)))
            .child(name.clone())
            .child(div().font_semibold().child(count))
    }));
    let ticks = points.len().div_ceil(4).max(1);
    let chart = names.iter().fold(
        AreaChart::new(points)
            .id("sessions")
            .accessibility_label("リレーのグループごとのセッション数")
            .x(|point: &Sample| clock(point.at))
            .y_axis(true)
            .y_domain(0., top as f64)
            .y_padding(0., 0.)
            .y_tick_format(|count| format!("{count:.0}"))
            .tick_margin(ticks)
            .appear(false),
        |chart, name| {
            let (key, color) = (name.clone(), hue(name, cx));
            chart
                .y(move |point: &Sample| point.groups.get(&key).copied().unwrap_or(0) as f64)
                .name(name.clone())
                .stroke(color)
                .fill(color.opacity(0.08))
                .step_after()
        },
    );
    base.child(legend)
        .child(div().w_full().h(px(170.)).child(chart))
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
