//! What each page puts on the stage, and what stands around it.

use std::time::{Duration, Instant};

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::*,
    h_flex,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    app::{Page, Workspace},
    draw::{Tints, chip, muted},
    space::{Reviewed, Space},
    stage::{Look, Picture, thumb},
};

/// Long enough to read a sentence and see where things went.
const BEAT: Duration = Duration::from_millis(4500);

/// One page. The picture is in the middle and as large as it fits; what one
/// has to know about it stays in sight above and below.
#[derive(Default)]
pub struct Sheet {
    pub top: Vec<AnyElement>,
    /// Instead of the picture.
    pub body: Option<AnyElement>,
    /// What one scrolls down to, and what it is called.
    pub more: Option<(SharedString, AnyElement)>,
    pub foot: Option<AnyElement>,
}

/// How much room a page needs around the picture.
pub const MARGIN: f32 = 46.;

impl Workspace {
    /// Hands the stage and the slider what the page is about to show.
    pub fn set_stage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(space) = self.current() else { return };
        if let Some(playback) = space.playback() {
            let (at, last) = (playback.at as f32, (playback.length().max(2) - 1) as f32);
            let slider = self.slider.read(cx);
            if slider.value().end() != at || slider.max_value() != last {
                self.slider.update(cx, |slider, cx| {
                    slider.set_max(last, window, cx);
                    slider.set_value(at, window, cx);
                });
            }
        }
        let shown = match self.page {
            Page::Change => space.reviewed.ready().and_then(|reviewed| {
                let index = self.beat_of(reviewed);
                // A review made again is about something else, not a later moment.
                let about = (space.id, reviewed.review.taken_at.as_nanosecond());
                Some((about, index as i128, Some(reviewed.beats.get(index)?)))
            }),
            Page::Now | Page::Live => space
                .live()
                .map(|live| ((space.id, 0), live.taken_at.as_nanosecond(), None)),
        };
        let Some((about, moment, beat)) = shown else {
            return;
        };
        if self.stage.read(cx).shows(about, moment) {
            return;
        }
        let mut picture = match (beat, &space.watch) {
            (Some(beat), _) => Picture {
                about,
                moment,
                scene: beat.scene.clone(),
                tints: Tints::default(),
                is_overlay: !beat.scene.marks.is_empty(),
                is_expected: beat.when.is_expected(),
                review: space
                    .reviewed
                    .ready()
                    .map(|reviewed| reviewed.review.clone()),
                events: Vec::new(),
            },
            (None, Some(watch)) => Picture {
                about,
                moment,
                scene: watch.scene(),
                tints: Tints::default(),
                is_overlay: false,
                is_expected: false,
                review: None,
                events: watch.events.clone(),
            },
            (None, None) => return,
        };
        let scenes = space.reviewed.ready().into_iter();
        let scenes = scenes.flat_map(|reviewed| reviewed.beats.iter().map(|beat| &beat.scene));
        let names: Vec<String> = [&picture.scene]
            .into_iter()
            .chain(scenes)
            .flat_map(|scene| {
                scene.map.groups.iter().filter(|group| {
                    scene.front.contains(&group.id)
                        || group.is_measured
                        || Tints::wanted(group.name()).is_some()
                })
            })
            .map(|group| group.name().to_owned())
            .collect();
        let id = space.id;
        if let Some(space) = self.space(id) {
            space.tints.learn(names.iter().map(String::as_str));
            picture.tints = space.tints.clone();
        }
        self.stage.update(cx, |stage, _| stage.show(picture));
    }

    fn beat_of(&self, reviewed: &Reviewed) -> usize {
        self.beat
            .unwrap_or_else(|| reviewed.first_beat())
            .min(reviewed.beats.len().saturating_sub(1))
    }

    pub fn show_beat(&mut self, beat: Option<usize>) {
        self.beat = beat;
        self.tour = None;
    }

    /// The next moment, when they follow by themselves.
    pub fn advance_tour(&mut self) {
        let Some(reviewed) = self
            .tour
            .filter(|since| since.elapsed() >= BEAT)
            .and_then(|_| self.current()?.reviewed.ready())
        else {
            return;
        };
        let next = self.beat_of(reviewed) + 1;
        if next < reviewed.beats.len() {
            self.beat = Some(next);
            self.tour = Some(Instant::now());
        } else {
            self.tour = None;
        }
    }

    fn toggle_tour(&mut self, cx: &mut Context<Self>) {
        self.tour = match self.tour {
            Some(_) => None,
            None => {
                let last = self
                    .current()
                    .and_then(|space| space.reviewed.ready())
                    .is_some_and(|reviewed| self.beat_of(reviewed) + 1 >= reviewed.beats.len());
                // From the start, unless somebody stopped in the middle.
                if last || self.beat.is_none() {
                    self.beat = Some(0);
                }
                Some(Instant::now())
            }
        };
        cx.notify();
    }

    pub fn look_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        TabBar::new("look")
            .segmented()
            .small()
            .children(Look::ALL.map(|look| {
                Tab::new()
                    .prefix(Icon::new(look.icon()).small().ml_2())
                    .label(look.label())
            }))
            .selected_index(
                Look::ALL
                    .iter()
                    .position(|look| *look == self.look())
                    .unwrap_or(0),
            )
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.set_look(Look::ALL[*index], cx);
            }))
    }

    /// The picture with its legend and the way to what is below it.
    pub fn picture(&self, more: Option<SharedString>, cx: &mut Context<Self>) -> Div {
        v_flex()
            .w_full()
            .px_3()
            .pt_2()
            .gap_1()
            .child(self.stage.clone())
            .child(
                h_flex()
                    .w_full()
                    .min_h(px(26.))
                    .gap_4()
                    .child(legend(self.stage.read(cx).measure(), cx).flex_1().min_w_0())
                    .children(more.map(|more| {
                        Button::new("more")
                            .xsmall()
                            .ghost()
                            .icon(IconName::ArrowDown)
                            .label(more)
                            .on_click(cx.listener(|this, _, _, cx| this.scroll_below(cx)))
                    })),
            )
    }

    /// The moments of a change side by side, each small, and what happens in
    /// the one that is on the stage.
    pub fn story(&self, space: &Space, reviewed: &Reviewed, cx: &mut Context<Self>) -> Option<Div> {
        let at = self.beat_of(reviewed);
        let beat = reviewed.beats.get(at)?;
        let theme = cx.theme();
        let (ring, line, fill) = (theme.primary, theme.border, theme.muted);
        let playing = self.tour.is_some();
        let count = reviewed.beats.len();
        let strip = reviewed.beats.iter().enumerate().flat_map(|(index, beat)| {
            let chosen = index == at;
            let label = beat.when.label();
            let expected = if beat.when.is_expected() {
                "（予想）"
            } else {
                ""
            };
            let stamp = h_flex()
                .id(("beat", index))
                .relative()
                .flex_1()
                .min_w_0()
                .h(px(46.))
                .px_1p5()
                .gap_2()
                .rounded_lg()
                .border_2()
                .border_color(if chosen { ring } else { line })
                .when(beat.when.is_expected(), |stamp| stamp.border_dashed())
                .when(!chosen, |stamp| stamp.hover(|stamp| stamp.bg(fill)))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|stamp| stamp.border_color(ring))
                .role(gpui_kit::Role::Button)
                .aria_label(format!("{label}{expected}"))
                .aria_selected(chosen)
                .child(div().flex_shrink_0().w(px(84.)).h(px(36.)).child(thumb(
                    &beat.scene,
                    &space.tints,
                    cx,
                )))
                .child(
                    div()
                        .min_w_0()
                        .line_clamp(2)
                        .line_height(relative(1.2))
                        .text_sm()
                        .when(chosen, |label| label.font_semibold())
                        .child(format!("{}. {label}", index + 1)),
                )
                .when(beat.when.is_expected(), |stamp| {
                    stamp.child(
                        muted("予想", cx)
                            .absolute()
                            .bottom(px(1.))
                            .right_1p5()
                            .text_color(theme.info)
                            .text_size(px(10.)),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_beat(Some(index));
                    cx.notify();
                }))
                .test_support()
                .into_any_element();
            let arrow = (index + 1 < count).then(|| {
                div()
                    .flex_shrink_0()
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .small()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .into_any_element()
            });
            [Some(stamp), arrow].into_iter().flatten()
        });
        let strip: Vec<AnyElement> = strip.collect();
        let elsewhere = &beat.scene.elsewhere;
        let text = h_flex()
            .w_full()
            .gap_3()
            .child(
                Button::new("tour")
                    .small()
                    .icon(if playing {
                        IconName::Pause
                    } else {
                        IconName::Play
                    })
                    .label(if playing { "止める" } else { "順に見る" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_tour(cx))),
            )
            .child(div().flex_1().min_w_0().text_sm().child(beat.text.clone()))
            .when(!elsewhere.is_empty(), |row| {
                row.child(chip(
                    format!("図にない変更 {} 件（下の一覧）", elsewhere.len()),
                    cx.theme().warning,
                ))
            });
        Some(
            v_flex()
                .w_full()
                .gap_1p5()
                .child(h_flex().w_full().gap_1().children(strip))
                .child(text),
        )
    }
}

/// How to read what is drawn, and what it does not say. `measure` is what the
/// picture has counts of.
fn legend(measure: Option<&str>, cx: &App) -> Div {
    let theme = cx.theme();
    let item = |mark: Div, text: SharedString| {
        h_flex()
            .gap_1p5()
            .child(mark.flex_shrink_0())
            .child(muted(text, cx).text_size(px(10.5)).whitespace_nowrap())
    };
    let swatch = || div().w(px(16.)).h(px(10.)).rounded_sm();
    let faint = theme.muted_foreground;
    let mut items = Vec::new();
    if let Some(measure) = measure {
        items.push(item(
            swatch().bg(theme.primary.opacity(0.3)),
            format!("帯の太さと水位: {measure}").into(),
        ));
        items.push(item(
            swatch().bg(pattern_slash(theme.magenta.opacity(0.6), 1.5, 5.)),
            "読めなかった".into(),
        ));
    }
    items.push(item(
        h_flex()
            .gap_0p5()
            .children((0..3).map(|_| div().size_1().rounded_full().bg(theme.primary))),
        "動く点と矢印: 向きだけ".into(),
    ));
    items.push(item(
        div().w(px(16.)).h(px(1.)).bg(faint),
        "細い線: 設定にある呼び出し先".into(),
    ));
    items.push(item(
        swatch().border_1().border_dashed().border_color(faint),
        "破線: まだない、または去っていく".into(),
    ));
    h_flex().flex_wrap().gap_x_4().children(items)
}
