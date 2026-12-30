//! What Terraform manages, as rooms in rooms: a network with its subnets, a
//! subnet with its cluster, a cluster with its node pools. Everything a plan
//! touches keeps its colour, and the rest steps back.

use std::collections::BTreeMap;

use bicuspid_core::{
    assess::Finding,
    diff::Action,
    tf::PlannedAction,
    tf::estate::Nodes,
    tf::{Area, estate::Site, progress::Progress},
    topology::short,
    watch::StepState,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, button::*, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    app::Workspace,
    draw::{action_color, chip, field_rows, level_color, mono, muted, pin, step_mark},
    icons,
};

/// More lamps than this are no longer counted by eye.
const LAMPS: u64 = 18;

/// What the picture is about, besides the resources themselves.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub is_plan: bool,
    pub progress: Option<&'a Progress>,
    /// Numbered as in the list of findings.
    pub findings: &'a [Finding],
}

impl Workspace {
    pub fn estate(&self, sites: &[Site], view: View, cx: &mut Context<Self>) -> Div {
        let (networks, others): (Vec<&Site>, Vec<&Site>) = sites
            .iter()
            .partition(|site| site.resource.kind == "google_compute_network");
        let mut areas: BTreeMap<Area, Vec<&Site>> = BTreeMap::new();
        for site in others {
            areas
                .entry(Area::of(&site.resource.kind))
                .or_default()
                .push(site);
        }
        let project = sites
            .iter()
            .flat_map(Site::all)
            .find_map(|site| site.resource.values["project"].as_str());
        let theme = cx.theme().clone();
        let areas: Vec<Div> = areas
            .into_iter()
            .map(|(area, sites)| {
                v_flex()
                    .flex_1()
                    .min_w(px(256.))
                    .p_3()
                    .gap_2()
                    .rounded_lg()
                    .bg(theme.muted.opacity(0.35))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child(area.label()),
                    )
                    .children(sites.into_iter().map(|site| self.site(site, view, cx)))
            })
            .collect();
        let rooms: Vec<AnyElement> = networks
            .into_iter()
            .map(|site| self.site(site, view, cx))
            .collect();
        let chosen = self
            .site
            .as_ref()
            .and_then(|address| {
                sites
                    .iter()
                    .flat_map(Site::all)
                    .find(|site| site.resource.address == *address)
            })
            .map(|site| self.site_panel(site, view, cx));
        div()
            .relative()
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_3()
                    .rounded_xl()
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::Cloud).size_4())
                            .child(div().text_sm().font_semibold().child("Google Cloud"))
                            .children(project.map(|project| mono(project.to_owned(), cx))),
                    )
                    .children(rooms)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_stretch()
                            .gap_3()
                            .children(areas),
                    ),
            )
            .children(chosen)
    }

    fn site(&self, site: &Site, view: View, cx: &mut Context<Self>) -> AnyElement {
        if site.parts.is_empty() {
            self.tile(site, view, cx)
        } else {
            self.room(site, view, cx)
        }
    }

    /// A resource with others in it.
    fn room(&self, site: &Site, view: View, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (rooms, tiles): (Vec<&Site>, Vec<&Site>) =
            site.parts.iter().partition(|part| !part.parts.is_empty());
        let is_wide = matches!(
            site.resource.kind.as_str(),
            "google_compute_network" | "google_compute_subnetwork" | "google_container_cluster"
        );
        let rooms: Vec<AnyElement> = rooms
            .into_iter()
            .map(|room| self.room(room, view, cx))
            .collect();
        let tiles: Vec<AnyElement> = tiles
            .into_iter()
            .map(|tile| self.tile(tile, view, cx))
            .collect();
        let edge = self.edge(site, view, cx);
        let beside = !rooms.is_empty();
        v_flex()
            .w_full()
            .p_3()
            .gap_3()
            .rounded_lg()
            .border_1()
            .when(site.change.is_some(), |room| room.border_2())
            .border_color(edge.unwrap_or(theme.border))
            // Deeper rooms are a little lighter, whatever the theme.
            .bg(theme.foreground.opacity(0.025))
            .child(self.head(site, view, cx))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .when(beside, |inside| {
                        inside.child(v_flex().flex_1().min_w_0().gap_3().children(rooms))
                    })
                    .when(!tiles.is_empty(), |inside| {
                        inside.child(
                            if beside {
                                v_flex().w(px(236.)).flex_shrink_0()
                            } else if is_wide {
                                h_flex().flex_1().min_w_0().flex_wrap().items_stretch()
                            } else {
                                v_flex().flex_1().min_w_0()
                            }
                            .gap_3()
                            .children(tiles),
                        )
                    }),
            )
            .into_any_element()
    }

    fn edge(&self, site: &Site, view: View, cx: &App) -> Option<Hsla> {
        let step = view
            .progress
            .and_then(|progress| progress.state_of(&site.resource.address));
        match (step.map(|step| step.state), &site.change) {
            (Some(StepState::Done), _) => Some(cx.theme().success),
            (Some(StepState::Problem), _) => Some(cx.theme().danger),
            (_, Some(change)) => Some(action_color(change.action.shown(), cx)),
            (_, None) => None,
        }
    }

    fn head(&self, site: &Site, view: View, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let resource = &site.resource;
        let address = resource.address.clone();
        let action = site.change.as_ref().map(|change| change.action.shown());
        let step = view
            .progress
            .and_then(|progress| progress.state_of(&address))
            .cloned();
        let facts: Vec<String> = resource
            .facts()
            .into_iter()
            .filter(|fact| !fact.starts_with("ノード "))
            // The last part of a link or an image, but all of an address range.
            .map(|fact| match fact.matches('/').count() {
                0 | 1 => fact,
                _ => short(fact.rsplit('/').next().unwrap_or(&fact)),
            })
            .collect();
        let label = format!("{} {}", resource.kind_label(), resource.name());
        let pins: Vec<Div> = view
            .findings
            .iter()
            .enumerate()
            .filter(|(_, finding)| site.is_in(finding))
            .map(|(index, finding)| pin(index + 1, level_color(finding.level, cx)))
            .collect();
        h_flex()
            .id(ElementId::Name(address.clone().into()))
            .w_full()
            .items_start()
            .gap_2()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|head| head.bg(theme.muted))
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.site = if this.site.as_ref() == Some(&address) {
                    None
                } else {
                    Some(address.clone())
                };
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .size_8()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .bg(theme.muted)
                    .child(Icon::new(icons::resource(&resource.kind)).size_4())
                    .children(action.map(|action| {
                        div()
                            .absolute()
                            .right(px(-6.))
                            .top(px(-6.))
                            .child(action_badge(action, cx))
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(resource.kind_label()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .truncate()
                            .child(resource.name().to_owned()),
                    )
                    .when(!facts.is_empty(), |text| {
                        text.child(
                            div()
                                .text_xs()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(facts.join("・")),
                        )
                    }),
            )
            .child(h_flex().flex_shrink_0().gap_0p5().children(pins))
            .children(step.map(|step| {
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .text_xs()
                    .child(step_mark(step.state, cx))
                    .when(step.state != StepState::Waiting, |mark| {
                        mark.child(step.detail)
                    })
            }))
            .test_support()
            .into_any_element()
    }

    /// A resource with nothing in it.
    fn tile(&self, site: &Site, view: View, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let edge = self.edge(site, view, cx);
        let action = site.change.as_ref().map(|change| change.action.shown());
        let fields = site
            .change
            .as_ref()
            .map(|change| change.fields())
            .unwrap_or_default();
        let news: Vec<Div> = fields
            .iter()
            .take(2)
            .map(|field| {
                let name = field.path.rsplit('.').next().unwrap_or(&field.path);
                let side = |value: &Option<String>| {
                    value.as_deref().map_or_else(|| "なし".to_owned(), short)
                };
                v_flex()
                    .w_full()
                    .text_xs()
                    .child(
                        div()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(name.to_owned()),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(div().min_w_0().truncate().child(side(&field.before)))
                            .child(Icon::new(IconName::ArrowRight).size_3().flex_shrink_0())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_semibold()
                                    .child(side(&field.after)),
                            ),
                    )
            })
            .collect();
        let more = fields.len().saturating_sub(2);
        v_flex()
            .flex_1()
            .min_w(px(206.))
            .max_w(px(360.))
            .p_2()
            .gap_2()
            .rounded_lg()
            .border_1()
            .when(site.change.is_some(), |tile| tile.border_2())
            .border_color(edge.unwrap_or(theme.border))
            .when(action == Some(Action::Create), |tile| tile.border_dashed())
            .bg(theme.background)
            .when(view.is_plan && !site.is_touched(), |tile| {
                tile.opacity(0.55)
            })
            .child(self.head(site, view, cx))
            .children(lamps(site, cx))
            .children(news)
            .when(more > 0, |tile| {
                tile.child(muted(format!("ほかに {more} か所"), cx).text_xs())
            })
            .into_any_element()
    }

    fn site_panel(&self, site: &Site, view: View, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let resource = &site.resource;
        let step = view
            .progress
            .and_then(|progress| progress.state_of(&resource.address));
        let change = site.change.as_ref();
        let fields = change.map(|change| change.fields()).unwrap_or_default();
        v_flex()
            .id("site-panel")
            .absolute()
            .top_2()
            .right_2()
            .w(px(380.))
            .max_h(px(420.))
            .p_3()
            .gap_3()
            .overflow_y_scroll()
            .occlude()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_lg()
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .p_1p5()
                            .rounded_md()
                            .bg(theme.muted)
                            .child(Icon::new(icons::resource(&resource.kind)).size_5()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .child(resource.name().to_owned()),
                            )
                            .child(muted(resource.kind_label(), cx).text_xs())
                            .child(
                                mono(resource.address.clone(), cx)
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(
                        Button::new("close-site")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Close)
                            .accessibility_label("閉じる")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.site = None;
                                cx.notify();
                            })),
                    ),
            )
            .children(change.map(|change| {
                let action = change.action.shown();
                h_flex().child(chip(action.label(), action_color(action, cx)))
            }))
            .children(step.map(|step| {
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(step_mark(step.state, cx))
                    .child(step.detail.clone())
            }))
            .children(
                resource
                    .facts()
                    .into_iter()
                    .map(|fact| div().text_xs().child(fact)),
            )
            .children(field_rows(&fields, cx))
            .test_support()
            .into_any_element()
    }
}

/// A light for every node of a pool: those that stay, come and go.
fn lamps(site: &Site, cx: &App) -> Option<Div> {
    let theme = cx.theme();
    let [now, after] = site.nodes();
    let count = |nodes: Option<Nodes>| nodes.map_or(0, Nodes::all);
    let is_gone = site
        .change
        .as_ref()
        .is_some_and(|change| change.action == PlannedAction::Delete);
    // What the plan leaves open is not drawn as if the nodes went away.
    let then = if after.is_none() && !is_gone {
        count(now)
    } else {
        count(after)
    };
    let (stay, all) = (count(now).min(then), count(now).max(then));
    let other = if then > count(now) {
        theme.success
    } else {
        theme.danger
    };
    let zones = after.or(now)?.zones;
    let number = match (now, after) {
        (Some(now), Some(after)) if now.all() != after.all() => {
            format!("{} → {}", now.all(), after.all())
        }
        (Some(now), None) if is_gone => format!("{} → 0", now.all()),
        (Some(now), None) => format!("{} → 不明", now.all()),
        (_, Some(nodes)) => nodes.all().to_string(),
        (None, None) => return None,
    };
    let text = match zones {
        Some(zones) => format!("ノード {number}（{zones} ゾーン）"),
        None => format!("ノード {number}（ゾーンごと）"),
    };
    Some(
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .children((0..all.min(LAMPS)).map(|index| {
                        Icon::new(IconName::Server)
                            .size_3p5()
                            .text_color(if index < stay { theme.info } else { other })
                    }))
                    .when(all > LAMPS, |row| {
                        row.child(div().text_xs().child(format!("+{}", all - LAMPS)))
                    }),
            )
            .child(muted(text, cx).text_xs()),
    )
}

/// The round sign on what a plan touches.
fn action_badge(action: Action, cx: &App) -> Div {
    let icon = match action {
        Action::Create => IconName::Plus,
        Action::Update => IconName::Settings2,
        Action::Delete => IconName::Minus,
        Action::Replace => IconName::RefreshCw,
    };
    div()
        .size_4()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(action_color(action, cx))
        .child(Icon::new(icon).size_2p5().text_color(cx.theme().background))
}

/// What the plan does, counted, in the colours of the picture.
pub fn actions(sites: &[Site], cx: &App) -> Div {
    let all: Vec<Action> = sites
        .iter()
        .flat_map(Site::all)
        .filter_map(|site| Some(site.change.as_ref()?.action.shown()))
        .collect();
    let kinds = [
        Action::Create,
        Action::Update,
        Action::Replace,
        Action::Delete,
    ];
    h_flex()
        .flex_wrap()
        .gap_2()
        .children(kinds.into_iter().filter_map(|kind| {
            let count = all.iter().filter(|action| **action == kind).count();
            (count > 0).then(|| chip(format!("{} {count}", kind.label()), action_color(kind, cx)))
        }))
}
