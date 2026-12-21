//! The review card shown instead of a questionnaire's last question while
//! its answer waits to be sent: every question with its answer, Send,
//! Change last answer, Cancel, and the first-time opt-out.

use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui::{self, ScrollArea as _};
use gentle_core::questionnaire::Answer;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::UiAnswer;

use super::super::SessionView;
use super::super::state::Review;

impl SessionView {
    pub(super) fn render_questionnaire_review(
        &self,
        review: &Review,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = language::text(cx, "session.dialogs.review_title");
        let send_label = language::text(cx, "session.dialogs.review_send");
        let change_label = language::text(cx, "session.dialogs.review_change");
        let cancel_label = language::text(cx, "session.dialogs.cancel");
        let cancel_hint = language::text(cx, "session.dialogs.hint_cancel");
        let none_label = language::text(cx, "session.dialogs.review_none");

        let header = h_flex()
            .debug_selector(|| "questionnaire-review".into())
            .gap_2p5()
            .child(
                div()
                    .size(rems(28. / 16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .bg(ui::accent().opacity(0.12))
                    .child(
                        Icon::new(IconName::ListTodo)
                            .small()
                            .text_color(ui::accent()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(14. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(title.clone()),
            );

        let rows = review.rows.iter().enumerate().map(|(i, row)| {
            let answer = row_answer(&row.answer, &none_label);
            let header = row
                .header
                .as_deref()
                .map(str::trim)
                .filter(|header| !header.is_empty())
                .map(str::to_string);
            v_flex()
                .debug_selector(move || format!("review-row-{i}"))
                .gap_1()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(ui::border())
                .bg(ui::well())
                .when_some(header, |this, header| {
                    this.child(
                        div()
                            .text_size(rems(11. / 16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::accent())
                            .child(header),
                    )
                })
                .child(
                    div()
                        .text_size(rems(13. / 16.))
                        .text_color(ui::fg())
                        .whitespace_normal()
                        .child(row.question.clone()),
                )
                .child(
                    div()
                        .text_size(rems(12.5 / 16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::muted())
                        .whitespace_normal()
                        .child(answer),
                )
        });

        let body = v_flex()
            .id(SharedString::from(format!(
                "review-content-{}",
                review.dialog_id
            )))
            .role(Role::Group)
            .aria_label(title.clone())
            .min_h_0()
            .scroll_y()
            .gap_2()
            .children(rows);

        let opt_out = if review.offer_opt_out {
            if review.opted_out {
                Some(
                    div()
                        .debug_selector(|| "review-turned-off".into())
                        .text_size(rems(11. / 16.))
                        .text_color(ui::muted())
                        .child(language::text(cx, "session.dialogs.review_turned_off"))
                        .into_any_element(),
                )
            } else {
                Some(
                    v_flex()
                        .gap_1()
                        .child(
                            ActionButton::new("review-opt-out")
                                .debug_selector(|| "review-opt-out".into())
                                .ghost()
                                .xsmall()
                                .label(language::text(cx, "session.dialogs.review_opt_out"))
                                .on_click(cx.listener(|this, _, _, cx| this.opt_out_review(cx))),
                        )
                        .child(
                            div()
                                .text_size(rems(10.5 / 16.))
                                .text_color(ui::faint())
                                .child(language::text(cx, "session.dialogs.review_opt_out_hint")),
                        )
                        .into_any_element(),
                )
            }
        } else {
            None
        };

        let actions = h_flex()
            .justify_end()
            .gap_2()
            .child(
                ActionButton::new("review-change")
                    .debug_selector(|| "review-change".into())
                    .small()
                    .label(change_label.clone())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.change_last_answer(window, cx)),
                    ),
            )
            .child(
                ActionButton::new("review-send")
                    .debug_selector(|| "review-send".into())
                    .primary()
                    .small()
                    .label(send_label.clone())
                    .on_click(cx.listener(|this, _, window, cx| this.send_review(window, cx))),
            );

        let waiting = self.extension.dialogs.len().saturating_sub(1);
        let more_waiting = language::text(cx, "session.dialogs.more_waiting");
        let key_hint = |key: &'static str, label: String, action: u8| {
            let id = ("review-key", action as usize);
            let cap = ui::key_button(id, key)
                .debug_selector(move || format!("review-key-{action}"))
                .aria_label(label.clone())
                .on_click(cx.listener(move |this, _, window, cx| match action {
                    0 => this.send_review(window, cx),
                    1 => this.change_last_answer(window, cx),
                    _ => this.answer_dialog(UiAnswer::Cancelled, window, cx),
                }))
                .test_support()
                .into_any_element();
            h_flex().gap_1().child(cap).child(
                div()
                    .text_size(rems(11. / 16.))
                    .text_color(ui::faint())
                    .child(label),
            )
        };
        let footer = h_flex()
            .flex_shrink_0()
            .gap_3()
            .pt_2()
            .border_t_1()
            .border_color(ui::border())
            .text_size(rems(11. / 16.))
            .text_color(ui::faint())
            .child(key_hint("↵", send_label, 0))
            .child(key_hint("←/⇧Tab", change_label, 1))
            .child(key_hint("esc", cancel_hint, 2))
            .child(div().flex_1())
            .when(waiting > 0, |this| {
                this.child(ui::chip(format!("{waiting} {more_waiting}"), ui::warning()))
            })
            .child(
                ActionButton::new("dialog-cancel")
                    .debug_selector(|| "dialog-cancel".into())
                    .xsmall()
                    .label(cancel_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.answer_dialog(UiAnswer::Cancelled, window, cx)
                    })),
            );

        let card = v_flex()
            .debug_selector(|| "extension-dialog".into())
            .min_h_0()
            .max_h_full()
            .w_full()
            .gap_3()
            .p_4()
            .rounded_2xl()
            .border_1()
            .border_color(ui::accent().opacity(0.45))
            .bg(ui::surface())
            .shadow_lg()
            .child(header)
            .child(body)
            .when_some(opt_out, |this, opt_out| this.child(opt_out))
            .child(actions)
            .child(footer);

        ui::pop_in(
            ElementId::Name(format!("review-{}", review.dialog_id).into()),
            card,
        )
        .into_any_element()
    }
}

fn row_answer(answer: &Answer, none_selected: &str) -> String {
    match answer {
        Answer::Option(option) => option.clone(),
        Answer::Multi(options) if options.is_empty() => none_selected.to_string(),
        Answer::Multi(options) => options.join(", "),
        Answer::Custom { text, selected } if selected.is_empty() => text.clone(),
        Answer::Custom { text, selected } => format!("{text} · {}", selected.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::row_answer;
    use gentle_core::questionnaire::Answer;

    #[test]
    fn a_review_row_spells_every_kind_of_answer() {
        let none = "None selected";
        assert_eq!(row_answer(&Answer::Option("Rust".into()), none), "Rust");
        assert_eq!(row_answer(&Answer::Multi(vec![]), none), none);
        assert_eq!(
            row_answer(&Answer::Multi(vec!["Git".into(), "Make".into()]), none),
            "Git, Make"
        );
        assert_eq!(
            row_answer(
                &Answer::Custom {
                    text: "Elixir".into(),
                    selected: vec![],
                },
                none
            ),
            "Elixir"
        );
        assert_eq!(
            row_answer(
                &Answer::Custom {
                    text: "Bazel".into(),
                    selected: vec!["Git".into()],
                },
                none
            ),
            "Bazel · Git"
        );
    }
}
