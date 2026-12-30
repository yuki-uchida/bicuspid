//! 変更: what Helm or Terraform is about to do, and whether it may.

use bicuspid_core::{
    assess::{Finding, Level},
    diff::Effect,
    record::open_point,
    review::{Review, Row},
    scene::{Beat, When},
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    alert::Alert,
    button::*,
    checkbox::Checkbox,
    clipboard::Clipboard,
    h_flex,
    input::Input,
    spinner::Spinner,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    app::{Page, Workspace},
    draw::{
        Tints, action_color, card, chip, clock, field_rows, heading, level_color, level_icon, mono,
        muted, pin, release_list, show_path, verdict_look,
    },
    estate::{View, actions},
    pictures::Sheet,
    space::{Kind, Load, Reviewed, Space},
    stage::Look,
};

/// The release now and afterwards, as lists.
pub fn before_and_after(beats: &[Beat], tints: &Tints, cx: &App) -> AnyElement {
    let scene = |when: When| beats.iter().find(|beat| beat.when == when);
    let (now, planned) = (scene(When::Now), scene(When::Difference));
    // Bars of both lists share one scale.
    let most = [now, planned]
        .into_iter()
        .flatten()
        .map(|beat| beat.scene.map.most_load())
        .max()
        .unwrap_or(0);
    let side = |title: &'static str, beat: Option<&Beat>| {
        v_flex()
            .flex_1()
            .min_w(px(420.))
            .gap_3()
            .child(muted(title, cx))
            .child(match beat {
                Some(beat) => release_list(&beat.scene, tints, most, cx),
                None => muted("現在の状態を読めていません", cx),
            })
    };
    h_flex()
        .w_full()
        .items_start()
        .flex_wrap()
        .gap_4()
        .child(side("いま", now))
        .child(side("適用すると", planned))
        .into_any_element()
}

impl Workspace {
    pub fn change_page(&self, space: &Space, cx: &mut Context<Self>) -> Sheet {
        let state = match &space.reviewed {
            Load::Ready(reviewed) => return self.result(space, reviewed, cx),
            Load::Idle if space.playback().is_some() => {
                muted("この記録には変更の確認が入っていません。", cx).into_any_element()
            }
            Load::Idle => muted(
                "確認を始めると、クラスタの現在とこの変更を比べ、何が起きるか・止めるべきかを示します。クラスタには何も書き込みません。",
                cx,
            )
            .into_any_element(),
            Load::Busy => h_flex()
                .gap_2()
                .child(Spinner::new().small())
                .child(muted("現在の状態を読み、変更後と比べています", cx))
                .into_any_element(),
            Load::Failed(reason) => {
                Alert::error("review-failed", reason.clone()).title("確認できませんでした。何も分かっていないので、適用しないでください").into_any_element()
            }
        };
        let ask = self.ask_review(space, cx);
        let body = v_flex()
            .w_full()
            .gap_4()
            .children(space.environment().map(|_| {
                self.draft(space, cx)
                    .child(h_flex().w_full().justify_end().child(ask))
            }))
            .child(state);
        Sheet {
            body: Some(body.into_any_element()),
            ..Sheet::default()
        }
    }

    fn ask_review(&self, space: &Space, cx: &mut Context<Self>) -> Button {
        let id = space.id;
        let is_first = space.reviewed.ready().is_none();
        Button::new("review")
            .label(if is_first {
                "変更を確認する"
            } else {
                "確認し直す"
            })
            .when(is_first, |button| button.primary())
            .when(!is_first, |button| button.small())
            .loading(space.reviewed.is_busy() || self.tools.is_none())
            .on_click(cx.listener(move |this, _, _, cx| this.review(id, cx)))
    }

    fn draft(&self, space: &Space, cx: &mut Context<Self>) -> Div {
        let id = space.id;
        let draft = &space.draft;
        let environment = space.environment();
        let terraform = environment.and_then(|environment| environment.terraform.as_ref());
        let file = |path: &std::path::Path| mono(show_path(path), cx).min_w_0();
        let inputs = match draft.kind {
            Kind::Upgrade => v_flex()
                .gap_1()
                .children(environment.map(|environment| {
                    h_flex()
                        .gap_2()
                        .child(muted("チャート", cx).w(px(64.)).flex_shrink_0())
                        .child(file(&environment.chart))
                }))
                .children(draft.values.iter().enumerate().map(|(index, path)| {
                    h_flex()
                        .gap_2()
                        .child(muted("values", cx).w(px(64.)).flex_shrink_0())
                        .child(file(path))
                        .child(
                            Button::new(("drop-values", index))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Close)
                                .tooltip("外す")
                                .accessibility_label("この values を外す")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.edit(id, cx, |draft| {
                                        draft.values.remove(index);
                                    });
                                })),
                        )
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("add-values")
                                .xsmall()
                                .icon(IconName::Plus)
                                .label("values を追加")
                                .tooltip("後に追加したものが優先されます")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.pick_values(id, cx)),
                                ),
                        )
                        .when(
                            environment
                                .is_some_and(|environment| environment.values != draft.values),
                            |row| {
                                row.child(
                                    Button::new("reset-values")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Undo2)
                                        .label("設定に戻す")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.reset_draft(id, cx)
                                        })),
                                )
                            },
                        ),
                ),
            Kind::Release | Kind::Plan => h_flex()
                .gap_2()
                .child(muted("plan", cx).w(px(64.)).flex_shrink_0())
                .child(
                    match draft
                        .plan
                        .as_ref()
                        .or_else(|| terraform.and_then(|terraform| terraform.plan.as_ref()))
                    {
                        Some(plan) => file(plan),
                        None => muted("terraform plan -out で作ったファイルを選んでください", cx),
                    },
                )
                .child(
                    Button::new("pick-plan")
                        .xsmall()
                        .icon(IconName::Folder)
                        .label("選ぶ")
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_plan(id, cx))),
                ),
        };
        card(cx)
            .children(terraform.map(|_| {
                TabBar::new("kind")
                    .segmented()
                    .children(Kind::ALL.map(|kind| Tab::new().label(kind.label())))
                    .selected_index(
                        Kind::ALL
                            .iter()
                            .position(|kind| *kind == draft.kind)
                            .unwrap_or(0),
                    )
                    .on_click(cx.listener(move |this, index: &usize, _, cx| {
                        let kind = Kind::ALL[*index];
                        this.edit(id, cx, |draft| draft.kind = kind);
                    }))
            }))
            .child(inputs.min_w_0())
    }

    fn result(&self, space: &Space, reviewed: &Reviewed, cx: &mut Context<Self>) -> Sheet {
        let review = &reviewed.review;
        let (icon, color) = verdict_look(review.verdict, cx);
        let id = space.id;
        let ask = space
            .environment()
            .is_some()
            .then(|| self.ask_review(space, cx));
        let banner = h_flex()
            .w_full()
            .gap_3()
            .px_3()
            .py_1p5()
            .rounded_lg()
            .bg(color.opacity(0.12))
            .child(Icon::new(icon).size_5().flex_shrink_0().text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_baseline()
                            .gap_x_3()
                            .child(div().font_semibold().child(review.verdict.label()))
                            .child(div().text_sm().font_medium().child(review.headline.clone())),
                    )
                    .child(div().text_xs().child(review.summary.clone())),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .children(
                        Level::ALL
                            .into_iter()
                            .filter(|level| review.count(*level) > 0)
                            .map(|level| {
                                chip(
                                    format!("{} {} 件", level.label(), review.count(level)),
                                    level_color(level, cx),
                                )
                            }),
                    )
                    .child(muted(format!("{} に確認", clock(review.taken_at)), cx).text_xs())
                    .children(ask),
            );
        let hint = |icon: IconName, title: &'static str, text: String| {
            h_flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap_2()
                .text_sm()
                .child(
                    Icon::new(icon)
                        .small()
                        .flex_shrink_0()
                        .mt_0p5()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().flex_shrink_0().font_medium().child(title))
                .child(muted(text, cx).min_w_0())
        };
        let hints = h_flex()
            .w_full()
            .items_start()
            .gap_6()
            .child(hint(IconName::ArrowRight, "次", review.next.clone()))
            .children(
                review
                    .way_back
                    .map(|way_back| hint(IconName::Undo2, "戻すとき", way_back.to_owned())),
            );
        let stale = reviewed.stale.clone().map(|stale| {
            Alert::error(
                "stale",
                "下の内容は、いま適用されるものと合いません。確認し直してください。",
            )
            .title(stale)
            .into_any_element()
        });
        let mut estate = (!reviewed.sites.is_empty()).then(|| {
            card(cx)
                .child(
                    h_flex()
                        .justify_between()
                        .gap_4()
                        .child(heading("Terraform で変わるところ"))
                        .child(actions(&reviewed.sites, cx)),
                )
                .child(self.estate(
                    &reviewed.sites,
                    View {
                        is_plan: true,
                        progress: None,
                        findings: &review.findings,
                    },
                    cx,
                ))
                .into_any_element()
        });
        let story = self.story(space, reviewed, cx);
        // A plan alone has no moments, but it has a picture of its own.
        let body = if story.is_none() {
            Some(estate.take().unwrap_or_else(|| div().into_any_element()))
        } else {
            (self.look() == Look::List).then(|| before_and_after(&reviewed.beats, &space.tints, cx))
        };
        let more = v_flex()
            .w_full()
            .gap_4()
            .children(estate)
            .child(hints)
            .when(!review.findings.is_empty(), |page| {
                page.child(heading(format!(
                    "知っておくこと（{} 件）",
                    review.findings.len()
                )))
                .children(
                    review
                        .findings
                        .iter()
                        .enumerate()
                        .map(|(index, finding)| self.finding(id, index, finding, reviewed, cx)),
                )
            })
            .child(self.passed(review, cx))
            .child(self.changes(review, cx))
            .child(self.gate(space, reviewed, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-report")
                            .small()
                            .icon(IconName::FileText)
                            .label("レポートを保存")
                            .tooltip("名前を .html にすると HTML、それ以外は Markdown")
                            .on_click(cx.listener(move |this, _, _, cx| this.save_report(id, cx))),
                    )
                    .child(
                        Button::new("save-review")
                            .small()
                            .icon(IconName::File)
                            .label("確認ファイルを保存")
                            .tooltip("ほかの人がクラスタにつながずに同じ画面を開けます")
                            .on_click(cx.listener(move |this, _, _, cx| this.save_review(id, cx))),
                    ),
            )
            .children(space.environment().map(|_| {
                self.draft(space, cx)
                    .child(muted("変えたら「確認し直す」を押します。", cx))
            }));
        let top = stale.into_iter().chain([banner.into_any_element()]);
        let top = top.chain(story.map(IntoElement::into_any_element));
        Sheet {
            top: top.collect(),
            body,
            more: Some(("指摘の詳細と適用".into(), more.into_any_element())),
            foot: self.strip(reviewed, cx),
        }
    }

    /// The findings in short, always in sight. Each opens what it is about.
    fn strip(&self, reviewed: &Reviewed, cx: &mut Context<Self>) -> Option<AnyElement> {
        const SHOWN: usize = 3;
        let findings = &reviewed.review.findings;
        let left = findings.len().saturating_sub(SHOWN);
        let first = reviewed.first_beat();
        let has_picture = !reviewed.beats.is_empty();
        let cards = findings.iter().take(SHOWN).enumerate();
        let cards = cards.map(|(index, finding)| {
            let color = level_color(finding.level, cx);
            h_flex()
                .id(("strip", index))
                .flex_1()
                .min_w_0()
                .items_start()
                .gap_2()
                .p_2()
                .rounded_lg()
                .border_1()
                .border_color(color.opacity(0.5))
                .bg(color.opacity(0.08))
                .hover(|card| card.border_color(color))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|card| card.border_color(cx.theme().ring))
                .role(gpui_kit::Role::Button)
                .aria_label(format!("{}: {}", finding.level.label(), finding.title))
                .child(pin(index + 1, color))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .line_clamp(2)
                                .child(finding.title.clone()),
                        )
                        .child(muted(finding.impact.clone(), cx).text_xs().line_clamp(3)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !has_picture {
                        return this.scroll_below(cx);
                    }
                    this.show_beat(Some(first));
                    this.set_stage(window, cx);
                    let is_there = this.stage.update(cx, |stage, cx| stage.point_at(index, cx));
                    if !is_there {
                        this.scroll_below(cx);
                    }
                    cx.notify();
                }))
                .test_support()
        });
        (!findings.is_empty()).then(|| {
            h_flex()
                .w_full()
                .items_stretch()
                .gap_2()
                .children(cards)
                .when(left > 0, |row| {
                    row.child(
                        Button::new("other-findings")
                            .small()
                            .ghost()
                            .label(format!("ほか {left} 件"))
                            .on_click(cx.listener(|this, _, _, cx| this.scroll_below(cx))),
                    )
                })
                .into_any_element()
        })
    }

    fn finding(
        &self,
        space: u64,
        index: usize,
        finding: &Finding,
        reviewed: &Reviewed,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let color = level_color(finding.level, cx);
        let accepted = reviewed.acknowledged.contains(finding);
        h_flex()
            .w_full()
            .items_start()
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(if finding.level == Level::Stop {
                color
            } else {
                theme.border
            })
            // The number of its pins in the picture.
            .child(pin(index + 1, color).mt_0p5())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(level_icon(finding.level))
                                    .small()
                                    .text_color(color),
                            )
                            .child(chip(finding.level.label(), color))
                            .child(div().font_medium().child(finding.title.clone())),
                    )
                    .child(div().text_sm().child(finding.impact.clone()))
                    .child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .text_sm()
                            .child(muted("対応", cx).flex_shrink_0())
                            .child(div().min_w_0().child(finding.action.clone())),
                    )
                    .when(!finding.evidence.is_empty(), |body| {
                        body.child(v_flex().pt_1().gap_0p5().children(
                            finding.evidence.iter().map(|line| {
                                mono(line.clone(), cx).text_color(theme.muted_foreground)
                            }),
                        ))
                    })
                    .children(
                        finding
                            .source
                            .map(|source| muted(format!("出典 {source}"), cx).text_xs()),
                    ),
            )
            .when(finding.level.needs_ack(), |row| {
                row.child(
                    Checkbox::new(("accept", index))
                        .label("理解しました")
                        .disabled(reviewed.record.is_some())
                        .checked(accepted)
                        .on_change(
                            cx.listener(move |this, _: &bool, _, cx| this.accept(space, index, cx)),
                        ),
                )
            })
    }

    fn passed(&self, review: &Review, cx: &mut Context<Self>) -> Div {
        let open = self.passed_open;
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex().child(
                    Button::new("passed")
                        .small()
                        .ghost()
                        .icon(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label(format!("問題がなかった確認（{} 件）", review.passed.len()))
                        .aria_expanded(open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.passed_open = !this.passed_open;
                            cx.notify();
                        })),
                ),
            )
            .when(open, |list| {
                list.children(review.passed.iter().map(|check| {
                    h_flex()
                        .pl_4()
                        .gap_2()
                        .text_sm()
                        .child(
                            Icon::new(IconName::Check)
                                .small()
                                .text_color(cx.theme().success),
                        )
                        .child(check.title.clone())
                }))
            })
    }

    fn changes(&self, review: &Review, cx: &mut Context<Self>) -> Div {
        card(cx)
            .child(heading(format!(
                "変わるもの（{} 件）",
                review.changes.len()
            )))
            .when(review.changes.is_empty(), |card| {
                card.child(muted("差分はありません", cx))
            })
            .child(
                v_flex().w_full().children(
                    review
                        .changes
                        .iter()
                        .enumerate()
                        .map(|(index, row)| self.change_row(index, row, cx)),
                ),
            )
    }

    fn change_row(&self, index: usize, row: &Row, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let open = self.open_rows.contains(&index);
        let color = action_color(row.action, cx);
        v_flex()
            .w_full()
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .py_1p5()
                    .text_sm()
                    .child(
                        Button::new(("row", index))
                            .xsmall()
                            .ghost()
                            .icon(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .accessibility_label(format!("{} の差分", row.target))
                            .aria_expanded(open)
                            .disabled(row.fields.is_empty())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.open_rows.remove(&index) {
                                    this.open_rows.insert(index);
                                }
                                cx.notify();
                            })),
                    )
                    .child(chip(row.action.label(), color).w(px(84.)))
                    .child(div().flex_1().min_w_0().child(row.target.clone()))
                    .child(match row.effect {
                        Effect::Unexplained => {
                            chip(row.effect.label(), theme.magenta).into_any_element()
                        }
                        effect => muted(effect.label(), cx).flex_shrink_0().into_any_element(),
                    }),
            )
            .when(open, |all| {
                all.child(
                    v_flex()
                        .w_full()
                        .pl_10()
                        .pb_3()
                        .gap_2()
                        .children(field_rows(&row.fields, cx)),
                )
            })
    }

    /// The command stays out of sight until a person has accepted every point.
    fn gate(&self, space: &Space, reviewed: &Reviewed, cx: &mut Context<Self>) -> Div {
        let id = space.id;
        let theme = cx.theme();
        if space.playback().is_some() {
            return card(cx).child(muted(
                "保存した確認を見ています。適用するコマンドは、環境を選んで確認し直すと出せます。",
                cx,
            ));
        }
        let Some(record) = &reviewed.record else {
            let open = reviewed.stale.clone().or_else(|| {
                open_point(
                    &reviewed.review,
                    &reviewed.acknowledged,
                    &self.reviewer.read(cx).value(),
                )
            });
            return card(cx)
                .child(heading("適用する"))
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            div().w(px(240.)).child(
                                Input::new(&self.reviewer)
                                    .id("reviewer")
                                    .aria_label("確認した人"),
                            ),
                        )
                        .child(
                            Button::new("approve")
                                .primary()
                                .label(if reviewed.replaces {
                                    "前の見守りを終えて、適用コマンドを出す"
                                } else {
                                    "記録して、適用コマンドを出す"
                                })
                                .disabled(open.is_some())
                                .on_click(cx.listener(move |this, _, _, cx| this.approve(id, cx))),
                        )
                        .children(open.map(|reason| muted(reason, cx))),
                )
                .children(
                    reviewed
                        .refused
                        .clone()
                        .map(|reason| Alert::error("refused", reason)),
                )
                .when(reviewed.replaces, |card| {
                    card.child(
                        Alert::warning(
                            "replaces",
                            "もう一度押すと、その見守りと記録を終えて、この変更の見守りを始めます。続きを見たいときは「ライブ」を開きます。",
                        )
                        .title("まだ終わっていない変更を見守っています"),
                    )
                });
        };
        if let Some(stale) = &reviewed.stale {
            return card(cx).child(heading("適用する")).child(muted(
                format!("{stale}。渡したコマンドは実行せず、確認し直してください。"),
                cx,
            ));
        }
        card(cx)
            .border_color(theme.primary)
            .child(heading("このコマンドを、いつもの端末で実行してください"))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_3()
                    .p_3()
                    .rounded_md()
                    .bg(theme.muted)
                    .child(mono(record.command.clone(), cx).flex_1().min_w_0())
                    .child(Clipboard::new("copy-command").value(record.command.clone()).accessibility_label("コマンドをコピー")),
            )
            .child(muted("確認した後に values などが変わっていると、FAILED と出て、適用は始まりません。そのときは確認し直します。", cx))
            .child(
                h_flex()
                    .justify_between()
                    .gap_4()
                    .child(muted(
                        format!(
                            "Bicuspid は適用しません。{} が {} に確認し、{} 件を理解したと記録しました。",
                            record.reviewer,
                            clock(record.reviewed_at),
                            record.acknowledged.len()
                        ),
                        cx,
                    ))
                    .child(
                        Button::new("go-live")
                            .icon(IconName::Eye)
                            .label("ライブで見守る")
                            .on_click(cx.listener(|this, _, _, cx| this.turn_to(Page::Live, cx))),
                    ),
            )
    }
}
