//! The comments of a design, beside it: the page draws their pins, the app
//! lists them (see `design.rs`).

use gentle_core::design_canvas::{Canvas, Comment};
use gpui_kit::component::ActiveTheme as _;
use serde_json::json;

use super::*;

/// How wide the list is beside the designs, and the card's width under which
/// it goes below them, in rems at 16 px: less in a card wider than tall,
/// where below them there is no room for a comment.
const WIDTH: f32 = 264.;
const BESIDE: f32 = 620.;
const BESIDE_LOW: f32 = 440.;
/// The card's height under which the sending mode scrolls after the comments,
/// in rems at 16 px: fixed, it would leave no room for one.
const SHORT: f32 = 400.;

impl BrowserPanel {
    /// The designs with their comments beside them, when they show.
    pub(super) fn design_body(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let body = self.body(cx).into_any_element();
        let Some(canvas) = self.canvas().filter(|canvas| canvas.panel) else {
            return body;
        };
        let beside = self.geometry.card.get().is_none_or(|card| {
            let least = match card.size.width > card.size.height {
                true => BESIDE_LOW,
                false => BESIDE,
            };
            card.size.width >= rems(least / 16.).to_pixels(window.rem_size())
        });
        let short =
            self.geometry.card.get().is_some_and(|card| {
                card.size.height < rems(SHORT / 16.).to_pixels(window.rem_size())
            });
        let comments = self.comments(canvas, short, cx);
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .map(|all| match beside {
                true => all
                    .child(v_flex().flex_1().min_w_0().child(body))
                    .child(comments.w(rems(WIDTH / 16.))),
                false => all
                    .flex_col()
                    .child(body)
                    .child(comments.w_full().h(relative(0.45))),
            })
            .into_any_element()
    }

    /// The bar's button: how many comments are open, and their list. Without
    /// its word when `short`.
    pub(super) fn comments_button(
        &self,
        canvas: &Canvas,
        short: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let open = canvas.comments.iter().filter(|c| c.open).count();
        let label = language::text(cx, "design.comments");
        let shows = canvas.panel;
        let words = match (short, open) {
            (true, 0) => None,
            (true, open) => Some(open.to_string()),
            (false, 0) => Some(label.to_string()),
            (false, open) => Some(format!("{label} · {open}")),
        };
        let button = ActionButton::new("design-comments")
            .map(|button| match shows {
                true => button.secondary(),
                false => button.ghost(),
            })
            .xsmall()
            .icon(Icon::new(IconName::MessageSquareText))
            .aria_expanded(shows)
            .when_some(words, |button, words| button.label(words))
            .when(short, |button| button.aria_description(label.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tell(json!({"type": "panel", "open": !shows}), cx)
            }));
        div()
            .debug_selector(|| "design-comments".into())
            .child(match short {
                true => self.tipped_button(button, label).into_any_element(),
                false => button.into_any_element(),
            })
    }

    /// A pin was pressed: its comment is brought into the list.
    pub(super) fn reveal_comment(&mut self, before: Option<&str>, canvas: &Canvas) {
        let Some(active) = canvas.active_comment.as_deref() else {
            return;
        };
        if before == Some(active) {
            return;
        }
        if let Some(comment) = canvas.comments.iter().find(|c| c.id == active) {
            self.resolved_comments = !comment.open;
            let listed = canvas.comments.iter().filter(|c| c.open == comment.open);
            if let Some(ix) = listed.into_iter().position(|c| c.id == active) {
                self.comments_scroll.scroll_to_item(ix);
            }
        }
    }

    fn comments(&self, canvas: &Canvas, short: bool, cx: &mut Context<Self>) -> Div {
        let resolved = self.resolved_comments;
        let count = |open: bool| canvas.comments.iter().filter(|c| c.open == open).count();
        let panel = cx.entity().downgrade();
        let tabs = [
            ("design.comments.open", true),
            ("design.comments.resolved", false),
        ]
        .map(|(label, open)| format!("{} {}", language::text(cx, label), count(open)));
        let listed: Vec<&Comment> = canvas
            .comments
            .iter()
            .filter(|comment| comment.open != resolved)
            .collect();
        let empty = listed.is_empty().then(|| {
            language::text(
                cx,
                match (canvas.comments.is_empty(), resolved) {
                    (true, _) => "design.comments.none",
                    (_, false) => "design.comments.none_open",
                    (_, true) => "design.comments.none_resolved",
                },
            )
        });
        let rows: Vec<AnyElement> = listed
            .into_iter()
            .map(|comment| self.comment_row(canvas, comment, cx).into_any_element())
            .collect();
        v_flex()
            .debug_selector(|| "design-comment-list".into())
            .flex_none()
            .min_h_0()
            .pb_2()
            .map(|list| match short {
                true => list.gap_1(),
                false => list.gap_2(),
            })
            .child(h_flex().flex_none().px_2().child(ui::segmented(
                "design-comment-filter",
                language::text(cx, "design.comments"),
                &tabs,
                Some(usize::from(resolved)),
                move |ix, _, cx| {
                    let resolved = *ix == 1;
                    let _ = panel.update(cx, |panel, cx| {
                        panel.resolved_comments = resolved;
                        cx.notify();
                    });
                },
            )))
            .child(
                v_flex()
                    .id("design-comment-rows")
                    .role(Role::ListBox)
                    .aria_label(language::text(cx, "design.comments"))
                    .flex_1()
                    .min_h_0()
                    .px_1()
                    .gap_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.comments_scroll)
                    .children(rows)
                    .children(
                        empty
                            .map(|text| div().px_2().text_xs().text_color(ui::muted()).child(text)),
                    )
                    .children(short.then(|| self.comments_mode(canvas, cx))),
            )
            .children((!short).then(|| self.comments_mode(canvas, cx)))
            .children(self.comments_send(canvas, cx))
    }

    fn comment_row(
        &self,
        canvas: &Canvas,
        comment: &Comment,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = canvas.active_comment.as_ref() == Some(&comment.id);
        let artboard = canvas
            .artboards
            .iter()
            .find(|artboard| artboard.file == comment.file)
            .map_or(comment.file.clone(), |artboard| artboard.title.clone());
        let show = json!({"type": "comment", "id": comment.id});
        let settle = json!({"type": "resolve", "id": comment.id, "open": !comment.open});
        let (icon, action) = match comment.open {
            true => (IconName::Check, "design.comments.resolve"),
            false => (IconName::Undo2, "design.comments.reopen"),
        };
        let number = comment.number;
        ui::option_row(("design-comment", number), active)
            .debug_selector(move || format!("design-comment-{number}"))
            .flex_none()
            .items_start()
            .gap_2()
            .px_2()
            .py_1p5()
            .child(
                div()
                    .flex_none()
                    .min_w(rems(18. / 16.))
                    .px_1()
                    .rounded_full()
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .map(|pin| match comment.open {
                        true => pin
                            .bg(ui::accent())
                            .text_color(cx.theme().primary_foreground),
                        false => pin.bg(ui::raised()).text_color(ui::muted()),
                    })
                    .child(number.to_string()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(ui::faint())
                            .child(artboard),
                    )
                    .child(div().text_xs().child(comment.text.clone()))
                    .when(comment.open && !comment.sent, |text| {
                        text.child(
                            div()
                                .text_xs()
                                .text_color(ui::warning())
                                .child(language::text(cx, "design.comments.unsent")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .debug_selector(move || format!("design-comment-settle-{number}"))
                    .child(
                        ActionButton::new(("design-comment-settle", number))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(icon))
                            .tooltip(language::text(cx, action))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.tell(settle.clone(), cx)
                            })),
                    ),
            )
            .aria_label(comment.text.clone())
            .on_click(cx.listener(move |this, _, _, cx| this.tell(show.clone(), cx)))
            .test_support()
    }

    /// Whether each comment goes to the chat as it is made.
    fn comments_mode(&self, canvas: &Canvas, cx: &mut Context<Self>) -> Div {
        let panel = cx.entity().downgrade();
        h_flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .px_2()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "design.comments.mode")),
            )
            .child(ui::segmented(
                "design-comment-mode",
                language::text(cx, "design.comments.mode"),
                &["design.comments.send", "design.comments.collect"]
                    .map(|label| language::text(cx, label)),
                Some(usize::from(canvas.collect)),
                move |ix, _, cx| {
                    let command = json!({"type": "collect", "on": *ix == 1});
                    let _ = panel.update(cx, |panel, cx| panel.tell(command, cx));
                },
            ))
    }

    /// Sends the open comments that wait, when there are any.
    fn comments_send(&self, canvas: &Canvas, cx: &mut Context<Self>) -> Option<Div> {
        let waiting = canvas.comments.iter().filter(|c| c.open && !c.sent).count();
        if waiting == 0 || self.resolved_comments {
            return None;
        }
        let label = language::text(cx, "design.comments.send_all");
        let button = ActionButton::new("design-comments-send")
            .primary()
            .xsmall()
            .label(label.replace("{}", &waiting.to_string()))
            .on_click(cx.listener(|this, _, _, cx| this.tell(json!({"type": "sendAll"}), cx)));
        let button = div()
            .debug_selector(|| "design-comments-send".into())
            .child(button);
        Some(h_flex().flex_none().px_2().child(button))
    }
}
