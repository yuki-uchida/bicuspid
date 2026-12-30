//! 現状: what runs right now, and where.

use std::time::Duration;

use cutover_core::{
    live::Fetched,
    map::{self, Map, Place, Service},
    tf::{self, Area, Resource},
};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, alert::Alert, button::*, h_flex,
    spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    app::Workspace,
    draw::{card, chip, clock, heading, hue, mono, muted, relay_map, short},
    estate::View,
    space::{Load, Space},
    stage::Look,
};

/// An answer usually takes a second or two.
const SLOW: Duration = Duration::from_secs(10);

impl Workspace {
    pub fn now_page(&self, space: &Space, cx: &mut Context<Self>) -> AnyElement {
        let Some(live) = space.live() else {
            return self.waiting(space, cx);
        };
        let map = Map::now(live);
        let services = map::services(live);
        let unread = [
            live.sessions
                .reason()
                .map(|reason| ("セッション数を読めていません", reason)),
            live.nodes
                .reason()
                .map(|reason| ("ノードを読めていません", reason)),
        ];
        v_flex()
            .w_full()
            .gap_4()
            .children(self.lost(space, cx))
            .child(div().text_lg().font_medium().child(map.summary()))
            .children(
                unread
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(index, (title, reason))| {
                        Alert::warning(("unread", index), reason.to_owned()).title(title)
                    }),
            )
            .child(self.picture(
                "リレーと、その周り",
                |cx| {
                    v_flex()
                        .w_full()
                        .gap_4()
                        .child(relay_map(&map, None, cx))
                        .child(
                            h_flex()
                                .w_full()
                                .items_start()
                                .gap_4()
                                .child(
                                    places(live.nodes.known().map(|_| map::places(live)), cx)
                                        .flex_1(),
                                )
                                .child(others(&services, cx).w(px(320.)).flex_shrink_0()),
                        )
                        .into_any_element()
                },
                cx,
            ))
            .children(self.infra(space, cx))
            .into_any_element()
    }

    /// Nothing has been read yet.
    pub fn waiting(&self, space: &Space, cx: &mut Context<Self>) -> AnyElement {
        match &space.lost {
            Some(_) => v_flex()
                .w_full()
                .gap_4()
                .children(self.lost(space, cx))
                .into_any_element(),
            None if space.playback().is_some() => muted(
                "このファイルにはクラスタの状態が入っていません。「変更」を見てください。",
                cx,
            )
            .into_any_element(),
            None => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(muted("クラスタを読んでいます", cx))
                .into_any_element(),
        }
    }

    /// Why the cluster cannot be read, and what to do about it.
    pub fn lost(&self, space: &Space, cx: &mut Context<Self>) -> Option<AnyElement> {
        let seen = space.live().map(|live| clock(live.taken_at));
        let Some(reason) = &space.lost else {
            let waited = space.reading?.elapsed();
            return (waited >= SLOW).then(|| {
                Alert::warning(
                    "slow",
                    format!("下は {} の状態です。", seen.unwrap_or_default()),
                )
                .title(format!(
                    "クラスタの応答を待っています（{} 秒）",
                    waited.as_secs()
                ))
                .into_any_element()
            });
        };
        let title = match seen {
            Some(seen) => {
                format!("{seen} を最後に、クラスタを読めていません。下はそのときの状態です")
            }
            None => "クラスタを読めません".to_owned(),
        };
        let id = space.id;
        let checks = match &space.checks {
            Load::Ready(checks) => Some(v_flex().gap_1().children(checks.iter().map(|check| {
                let (color, text) = match &check.result {
                    Ok(text) => (cx.theme().success, text),
                    Err(text) => (cx.theme().danger, text),
                };
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_sm()
                    .child(chip(check.name.clone(), color))
                    .child(div().min_w_0().child(text.clone()))
            }))),
            _ => None,
        };
        Some(
            v_flex()
                .w_full()
                .gap_3()
                .child(Alert::error("lost", reason.clone()).title(title))
                .child(
                    h_flex().child(
                        Button::new("diagnose")
                            .small()
                            .icon(IconName::Search)
                            .label("原因を調べる")
                            .loading(space.checks.is_busy())
                            .on_click(cx.listener(move |this, _, _, cx| this.diagnose(id, cx))),
                    ),
                )
                .children(checks)
                .into_any_element(),
        )
    }

    fn infra(&self, space: &Space, cx: &mut Context<Self>) -> Option<Div> {
        let from_file = space.infra.ready().is_some();
        if !from_file
            && space
                .environment()
                .is_none_or(|environment| environment.terraform.is_none())
        {
            return None;
        }
        let id = space.id;
        let body = match &space.infra {
            Load::Idle | Load::Busy => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(muted("Terraform の状態を読んでいます", cx))
                .into_any_element(),
            Load::Failed(reason) => Alert::error("infra-failed", reason.clone())
                .title("Terraform の状態を読めません")
                .into_any_element(),
            Load::Ready(infra) if infra.resources.is_empty() => {
                muted("リソースはありません", cx).into_any_element()
            }
            Load::Ready(infra) if self.look() != Look::List => self
                .estate(
                    &infra.sites,
                    View {
                        is_plan: false,
                        progress: None,
                        findings: &[],
                    },
                    cx,
                )
                .into_any_element(),
            Load::Ready(infra) => v_flex()
                .w_full()
                .gap_4()
                .children(
                    Area::ALL
                        .into_iter()
                        .filter_map(|area| self::area(area, &infra.resources, cx)),
                )
                .into_any_element(),
        };
        Some(
            card(cx)
                .child(
                    h_flex()
                        .justify_between()
                        .child(
                            v_flex()
                                .child(heading("インフラ"))
                                .child(muted("Terraform が最後に確認した状態です。いまの Google Cloud とは違う場合があります", cx)),
                        )
                        .when(space.environment().is_some(), |header| {
                            header.child(
                                Button::new("infra-again")
                                    .small()
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .tooltip("読み直す")
                                    .loading(space.infra.is_busy())
                                    .on_click(cx.listener(move |this, _, _, cx| this.read_infra(id, cx))),
                            )
                        }),
                )
                .child(body),
        )
    }
}

fn places(places: Option<Fetched<Vec<Place>>>, cx: &App) -> Div {
    let theme = cx.theme();
    let known = places.as_ref().and_then(Fetched::known);
    let free = known.map_or(0, |places| places.iter().filter(|place| place.free).count());
    card(cx)
        .child(v_flex().child(heading("ノード")).child(match known {
            Some(_) => muted(
                format!("リレーは 1 ノードに 1 台。空きは {free} ノードです"),
                cx,
            ),
            None => muted("読めていません", cx),
        }))
        .child(
            h_flex()
                .w_full()
                .items_start()
                .flex_wrap()
                .gap_2()
                .children(known.into_iter().flatten().map(|place| {
                    let what = match (place.relays.first(), place.ready, place.free) {
                        (_, false, _) => chip("ノードが Ready ではない", theme.danger),
                        (Some((relay, group)), ..) => chip(relay.clone(), hue(group, cx)),
                        (None, _, true) => chip("空き", theme.success),
                        (None, ..) => chip("リレーは置けない", theme.muted_foreground),
                    };
                    let zone: Vec<&str> = [place.pool.as_deref(), place.zone.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect();
                    v_flex()
                        .w(px(210.))
                        .p_2()
                        .gap_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .when(place.free, |tile| tile.border_dashed())
                        .child(mono(place.node.clone(), cx))
                        .child(h_flex().child(what))
                        .when(!zone.is_empty(), |tile| {
                            tile.child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(zone.join(" / ")),
                            )
                        })
                })),
        )
}

fn others(services: &[Service], cx: &App) -> Div {
    let theme = cx.theme();
    card(cx)
        .child(heading("ほかのサービス"))
        .children(services.iter().map(|service| {
            let color = match (&service.problem, service.ready >= service.wanted) {
                (Some(_), _) => theme.danger,
                (None, true) => theme.success,
                (None, false) => theme.warning,
            };
            v_flex()
                .w_full()
                .gap_0p5()
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .text_sm()
                        .child(div().truncate().child(service.name.clone()))
                        .child(chip(
                            format!("{} / {} 台", service.ready, service.wanted),
                            color,
                        )),
                )
                .child(
                    mono(short(&service.tag), cx)
                        .truncate()
                        .text_color(theme.muted_foreground),
                )
                .when(service.restarts > 0, |row| {
                    row.child(muted(format!("再起動 {} 回", service.restarts), cx))
                })
                .children(
                    service
                        .problem
                        .clone()
                        .map(|problem| div().text_xs().text_color(theme.danger).child(problem)),
                )
        }))
}

fn area(area: Area, all: &[Resource], cx: &App) -> Option<Div> {
    let mut here: Vec<&Resource> = all
        .iter()
        .filter(|resource| Area::of(&resource.kind) == area)
        .collect();
    if here.is_empty() {
        return None;
    }
    // Everything below its parent, when both are in this part.
    let parent = |resource: &Resource| {
        tf::parent(resource, all).filter(|parent| Area::of(&parent.kind) == area)
    };
    here.sort_by_key(|resource| {
        let parent = parent(resource).map(|parent| parent.address.clone());
        (
            parent.clone().unwrap_or_else(|| resource.address.clone()),
            parent.is_some(),
            resource.address.clone(),
        )
    });
    Some(
        v_flex()
            .w_full()
            .gap_1()
            .child(muted(format!("{}（{}）", area.label(), here.len()), cx))
            .children(here.into_iter().map(|resource| {
                h_flex()
                    .w_full()
                    .gap_2()
                    .py_1()
                    .text_sm()
                    .child(
                        div()
                            .w(px(260.))
                            .flex_shrink_0()
                            .truncate()
                            .when(parent(resource).is_some(), |name| name.pl_6())
                            .child(resource.name().to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(resource.facts().join("・")),
                    )
                    .child(
                        mono(resource.kind.clone(), cx)
                            .flex_shrink_0()
                            .text_color(cx.theme().muted_foreground),
                    )
            })),
    )
}
