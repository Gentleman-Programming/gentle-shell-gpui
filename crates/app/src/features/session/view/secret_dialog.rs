//! `gentle-secret`'s dialog (`features/secret`): a masked value (`ask`) or
//! a yes/no on a command that will receive one (`confirm`), over the
//! conversation whose agent asked and ahead of its extension dialogs.
//!
//! Every text in the request may have been written by the model: it is drawn
//! as plain text, with control, bidi and invisible characters spelled out in
//! another tint, and each real line of a `block` row numbered in a gutter
//! the text can't draw or wrap into (`gentle_core::secret`). The value
//! stays in the masked field until it is submitted, is read from it once,
//! and the field goes with the dialog (its reveal state too).

use std::sync::mpsc::{SendError, Sender};
use std::time::Instant;

use gentle_core::secret::{self, Answer, Ask, Confirm, Request, Row, Segment};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputContentType, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use super::dialogs::checkbox_box;
use crate::features::session::SessionView;
use crate::platform::instance::OpenSecretDialog;
use crate::shared::language;
use crate::shared::ui;

/// The open secret dialog of a conversation. It holds no secret itself (the
/// field does, until submitted) and has no `Debug`, so nothing prints it.
/// Dropped without an answer (its tab closed) it answers `cancelled`, as
/// closing the dialog does; the app quitting answers `closed` first, so the
/// windows going with it answer nothing more; a dialog whose command is
/// gone answers nothing.
pub(crate) struct SecretDialog {
    /// The request's id at the instance server (`Incoming::Secret`).
    id: u64,
    kind: Kind,
    /// Taken once answered, or when the command is gone.
    reply: Option<Sender<Value>>,
    opened_at: Instant,
    /// The request's checkbox; always off at first.
    toggle: bool,
    _open: OpenSecretDialog,
    /// Answers `closed` as the app starts quitting, before its windows go.
    _quit: Subscription,
}

impl Drop for SecretDialog {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(secret::cancelled());
        }
    }
}

enum Kind {
    Ask {
        ask: Ask,
        field: Entity<InputState>,
        _enter: Subscription,
    },
    Confirm(Confirm),
}

impl SessionView {
    /// Show a `gentle-secret` request over this conversation; its answer goes
    /// to `reply`, once.
    pub fn open_secret_dialog(
        &mut self,
        id: u64,
        request: Request,
        reply: Sender<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.secret.is_some() {
            let _ = reply.send(secret::error(
                "busy",
                "a secret dialog is already open in this conversation",
            ));
            return;
        }
        let kind = match request {
            Request::Capabilities => {
                let _ = reply.send(secret::capabilities());
                return;
            }
            Request::Ask(ask) => {
                let field = cx.new(|cx| InputState::new(window, cx).masked(true));
                let enter =
                    cx.subscribe_in(&field, window, |this, _, event: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter { shift: false, .. } = event {
                            this.submit_secret(true, window, cx);
                        }
                    });
                field.update(cx, |state, cx| state.focus(window, cx));
                Kind::Ask {
                    ask,
                    field,
                    _enter: enter,
                }
            }
            Request::Confirm(confirm) => {
                window.focus(&self.focus_handle, cx);
                Kind::Confirm(confirm)
            }
        };
        // Nothing of the composer stays over it or answers for it: the
        // prompt history picker closes (the `/` menu hides while it's open).
        self.live.history_picker = false;
        let quit = cx.on_app_quit(|this: &mut Self, _| {
            this.answer_secret_closed();
            async {}
        });
        self.secret = Some(SecretDialog {
            id,
            kind,
            reply: Some(reply),
            opened_at: Instant::now(),
            toggle: false,
            _open: OpenSecretDialog::start(),
            _quit: quit,
        });
        crate::features::alerts::fire(
            gentle_core::notifications::Alert::NeedsYou,
            window.is_window_active(),
            cx,
        );
        self.sync_chrome(cx);
        cx.notify();
    }

    /// The app is quitting: the open dialog's command learns the app closed
    /// (`closed`; quitting isn't the user saying no), however the quit races
    /// the windows' teardown, and the dialog answers nothing more.
    pub(in crate::features::session) fn answer_secret_closed(&mut self) {
        if let Some(reply) = self.secret.as_mut().and_then(|d| d.reply.take()) {
            let _ = reply.send(secret::error(
                "closed",
                "the app quit before the user answered",
            ));
        }
    }

    /// The command behind request `id` ended (an agent abort): its dialog
    /// closes and nothing is answered.
    pub fn close_secret_dialog(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.secret.as_ref().is_some_and(|dialog| dialog.id == id) {
            self.finish_secret(None, window, cx);
        }
    }

    /// Esc, the cancel button or its key: `cancelled`.
    pub(crate) fn cancel_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_secret(Some(secret::cancelled()), window, cx);
    }

    /// Enter or the submit key: the typed value (`cancelled` when empty), or
    /// a confirm's `defaultAnswer`. Enter does nothing until the dialog has
    /// been up for `ENTER_GUARD_MS`, so a keystroke meant for something else
    /// can't answer it.
    pub(crate) fn submit_secret(
        &mut self,
        by_enter: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = &self.secret else {
            return;
        };
        if by_enter && !secret::enter_ready(dialog.opened_at.elapsed()) {
            return;
        }
        let answer = match &dialog.kind {
            Kind::Ask { field, .. } => {
                let value = read_once(field.read(cx).text());
                let answer = if value.is_empty() {
                    secret::cancelled()
                } else {
                    secret::answered(&value, dialog.toggle)
                };
                secret::wipe(value);
                answer
            }
            Kind::Confirm(confirm) => secret::confirmed(confirm.default_answer == Answer::Approve),
        };
        self.finish_secret(Some(answer), window, cx);
    }

    /// Close the dialog, answering `answer` (none when the command is gone):
    /// the field is emptied and dropped with it, and the keyboard goes back
    /// where it belongs if the dialog had it.
    fn finish_secret(
        &mut self,
        answer: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_focus = self.focus_handle.contains_focused(window, cx);
        let Some(mut dialog) = self.secret.take() else {
            return;
        };
        if let Kind::Ask { field, .. } = &dialog.kind {
            field.update(cx, |state, cx| state.set_value("", window, cx));
        }
        // Taken either way, so dropping the dialog answers nothing more.
        let reply = dialog.reply.take();
        if let (Some(reply), Some(answer)) = (reply, answer)
            && let Err(SendError(mut unsent)) = reply.send(answer)
        {
            secret::wipe_answer(&mut unsent);
        }
        drop(dialog);
        // The extension dialog that waited behind (filled as it arrived,
        // or already in use) gets the keyboard; the composer when none waits.
        if had_focus {
            self.focus_dialog(window, cx);
        }
        self.sync_chrome(cx);
        cx.notify();
    }

    /// Enter while the conversation itself has the keyboard (a confirm, or
    /// an ask whose field lost it). Every other key is left alone, and none
    /// reaches the extension dialog waiting behind. True when a secret
    /// dialog is open.
    pub(super) fn on_secret_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.secret.is_none() {
            return false;
        }
        if key == "enter" {
            cx.stop_propagation();
            self.submit_secret(true, window, cx);
        }
        true
    }

    /// While a secret dialog is open, the activity line says so, and the
    /// composer neither sends nor offers its `/` menu or prompt history.
    pub(in crate::features::session) fn waiting_for_secret(&self) -> bool {
        self.secret.is_some()
    }

    /// Tests set when the dialog appeared instead of waiting out
    /// `ENTER_GUARD_MS` on the clock.
    #[cfg(test)]
    pub(in crate::features::session) fn set_secret_opened_at(&mut self, at: Instant) {
        if let Some(dialog) = &mut self.secret {
            dialog.opened_at = at;
        }
    }

    pub(super) fn render_secret_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.secret.as_ref()?;
        let (icon, title, rows) = match &dialog.kind {
            Kind::Ask { ask, .. } => (IconName::KeyRound, &ask.title, &ask.rows),
            Kind::Confirm(confirm) => (IconName::ShieldCheck, &confirm.title, &confirm.rows),
        };
        let tip: SharedString = language::text(cx, "secret.private_tip").into();
        let header = h_flex()
            .gap_2p5()
            .child(
                div()
                    .id("secret-icon")
                    .size(rems(28. / 16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .bg(ui::accent().opacity(0.12))
                    .child(Icon::new(icon).small().text_color(ui::accent()))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(14. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .whitespace_normal()
                    .child(plain_text(secret::segments(title))),
            );

        let rows = (!rows.is_empty()).then(|| {
            v_flex()
                .id("secret-rows")
                .w_full()
                .min_w_0()
                .max_h(rems(18.))
                .overflow_y_scroll()
                .gap_2()
                .children(rows.iter().map(row))
        });

        let submit_hint = match &dialog.kind {
            Kind::Ask { .. } => language::text(cx, "secret.hint_submit"),
            Kind::Confirm(confirm) => match confirm.default_answer {
                Answer::Approve => language::text(cx, "secret.hint_approve"),
                Answer::Reject => language::text(cx, "secret.hint_reject"),
            },
        };
        let hints: [(&str, String, KeyAction); 2] = [
            ("↵", submit_hint, KeyAction::Submit),
            (
                "esc",
                language::text(cx, "secret.hint_cancel"),
                KeyAction::Cancel,
            ),
        ];

        let body = match &dialog.kind {
            Kind::Ask { ask, field, .. } => self.render_ask(ask, field, dialog.toggle, cx),
            Kind::Confirm(confirm) => render_confirm(confirm, cx),
        };

        let footer = h_flex()
            .gap_3()
            .pt_2()
            .border_t_1()
            .border_color(ui::border())
            .text_size(rems(11. / 16.))
            .text_color(ui::faint())
            // The key hints wrap in a narrow pane; Cancel always stays.
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .children(
                        hints
                            .into_iter()
                            .enumerate()
                            .map(|(i, (key, what, action))| {
                                h_flex()
                                    .gap_1()
                                    .child(ui::key_button(("secret-key", i), key).on_click(
                                        cx.listener(move |this, _, window, cx| match action {
                                            KeyAction::Submit => {
                                                this.submit_secret(false, window, cx)
                                            }
                                            KeyAction::Cancel => this.cancel_secret(window, cx),
                                        }),
                                    ))
                                    .child(what)
                            }),
                    ),
            )
            .child(
                Button::new("secret-cancel")
                    .debug_selector(|| "secret-cancel".into())
                    .ghost()
                    .xsmall()
                    .label(language::text(cx, "secret.cancel"))
                    .on_click(cx.listener(|this, _, window, cx| this.cancel_secret(window, cx))),
            );

        let card = v_flex()
            .debug_selector(|| "secret-dialog".into())
            .w_full()
            .gap_3()
            .p_4()
            .rounded_2xl()
            .border_1()
            .border_color(ui::accent().opacity(0.45))
            .bg(ui::surface())
            .shadow_lg()
            .child(header)
            .children(rows)
            .child(body)
            .child(footer);
        Some(
            ui::pop_in(
                ElementId::Name(format!("secret-dialog-{}", dialog.id).into()),
                card,
            )
            .into_any_element(),
        )
    }

    /// The masked field, its label and counter, the checkbox and submit.
    fn render_ask(
        &self,
        ask: &Ask,
        field: &Entity<InputState>,
        toggle: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Counted on the field's text, never copied out of it.
        let count = field.read(cx).text().len_chars();
        let characters = language::text(cx, "secret.characters");
        let label = match &ask.field_label {
            Some(label) => plain_text(secret::segments(label)),
            None => StyledText::new(language::text(cx, "secret.field_label")),
        };
        let aria = ask
            .field_label
            .as_deref()
            .map(secret::plain)
            .unwrap_or_else(|| language::text(cx, "secret.field_label"));
        let suggested = language::text(cx, "secret.suggested");
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(rems(12. / 16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::fg())
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(rems(11. / 16.))
                            .text_color(ui::faint())
                            .child(format!("{count} {characters}")),
                    ),
            )
            .child(
                ui::field().child(
                    Input::new(field)
                        .appearance(false)
                        .content_type(InputContentType::Password)
                        .mask_toggle()
                        .aria_label(aria),
                ),
            )
            .when_some(ask.toggle.as_ref(), |this, request| {
                this.child(
                    h_flex()
                        .id("secret-toggle")
                        .debug_selector(|| "secret-toggle".into())
                        .gap_2()
                        .cursor_pointer()
                        .child(checkbox_box(toggle))
                        // The label takes the room left by the box; in a
                        // narrow pane the note wraps under it instead of
                        // squeezing it.
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .flex_wrap()
                                .gap_x_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(rems(12. / 16.))
                                        .text_color(ui::fg())
                                        .child(plain_text(secret::segments(&request.label))),
                                )
                                .when(request.suggested, |this| {
                                    this.child(
                                        div()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .text_size(rems(11. / 16.))
                                            .text_color(ui::faint())
                                            .child(suggested),
                                    )
                                }),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(dialog) = &mut this.secret {
                                dialog.toggle = !dialog.toggle;
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                h_flex().justify_end().child(
                    Button::new("secret-submit")
                        .debug_selector(|| "secret-submit".into())
                        .primary()
                        .small()
                        .label(language::text(cx, "secret.submit"))
                        .on_click(
                            cx.listener(|this, _, window, cx| {
                                this.submit_secret(false, window, cx)
                            }),
                        ),
                ),
            )
            .into_any_element()
    }
}

/// The question and its two answers; the one Enter gives is the primary.
fn render_confirm(confirm: &Confirm, cx: &mut Context<SessionView>) -> AnyElement {
    let approve_default = confirm.default_answer == Answer::Approve;
    let approve = confirm
        .approve_label
        .as_deref()
        .map(secret::plain)
        .unwrap_or_else(|| language::text(cx, "secret.approve"));
    let reject = confirm
        .reject_label
        .as_deref()
        .map(secret::plain)
        .unwrap_or_else(|| language::text(cx, "secret.reject"));
    let answer = |approved: bool| {
        cx.listener(move |this: &mut SessionView, _: &ClickEvent, window, cx| {
            this.finish_secret(Some(secret::confirmed(approved)), window, cx)
        })
    };
    v_flex()
        .gap_3()
        .child(
            div()
                .text_size(rems(13. / 16.))
                .text_color(ui::fg())
                .whitespace_normal()
                .child(plain_text(secret::segments(&confirm.question))),
        )
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("secret-reject")
                        .debug_selector(|| "secret-reject".into())
                        .small()
                        .when(!approve_default, |b| b.primary())
                        .when(approve_default, |b| b.ghost())
                        .label(reject)
                        .on_click(answer(false)),
                )
                .child(
                    Button::new("secret-approve")
                        .debug_selector(|| "secret-approve".into())
                        .small()
                        .when(approve_default, |b| b.primary())
                        .when(!approve_default, |b| b.ghost())
                        .label(approve)
                        .on_click(answer(true)),
                ),
        )
        .into_any_element()
}

/// What a clickable footer key does.
#[derive(Clone, Copy)]
enum KeyAction {
    Submit,
    Cancel,
}

/// One row of context: its label over its value; a `block` value one real
/// line per gutter number.
fn row(row: &Row) -> Div {
    let value = if row.block {
        let lines = secret::block_lines(&row.value);
        // Wide enough for the last number, so every line's text starts at
        // the same place.
        let digits = lines.len().to_string().len() as f32;
        v_flex()
            .w_full()
            .min_w_0()
            .gap_0p5()
            .px_2()
            .py_1p5()
            .rounded_lg()
            .bg(ui::well())
            .font_family(ui::mono())
            .text_size(ui::code_rems(12.))
            .text_color(ui::fg())
            .children(lines.into_iter().enumerate().map(move |(index, line)| {
                let text = if line.is_empty() {
                    // An empty line keeps its height (and its number).
                    StyledText::new(" ")
                } else {
                    plain_text(line)
                };
                let number = index + 1;
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_stretch()
                    .gap_2()
                    // Drawn by the dialog, not text, beside the text and
                    // never under it: each real line's first row has its
                    // number, a soft-wrapped row only the bar, so a wrap
                    // never passes for a new line.
                    .child(
                        div()
                            .debug_selector(move || format!("secret-line-{number}"))
                            .flex_none()
                            .w(rems(digits * 0.6 + 0.2))
                            .text_right()
                            .text_color(ui::faint())
                            .child(number.to_string()),
                    )
                    .child(
                        div()
                            .w(px(2.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(ui::accent().opacity(0.7)),
                    )
                    .child(div().flex_1().min_w_0().whitespace_normal().child(text))
            }))
    } else {
        div()
            .w_full()
            .min_w_0()
            .whitespace_normal()
            .text_size(rems(13. / 16.))
            .text_color(ui::fg())
            .child(plain_text(secret::segments(&row.value)))
    };
    v_flex()
        .w_full()
        .min_w_0()
        .gap_0p5()
        .child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(rems(11. / 16.))
                .text_color(ui::muted())
                .child(plain_text(secret::segments(&row.label))),
        )
        .child(value)
}

/// Model text as one plain run: no markup, links or mnemonics, and each
/// spelled-out character in the warning tint on a faint backing, so it
/// can't pass for the text around it.
fn plain_text(segments: Vec<Segment>) -> StyledText {
    let mut text = String::new();
    let mut runs = Vec::new();
    for segment in segments {
        match segment {
            Segment::Text(literal) => text.push_str(&literal),
            Segment::Escaped(spelled) => {
                let at = text.len();
                text.push_str(&spelled);
                runs.push((
                    at..text.len(),
                    HighlightStyle {
                        color: Some(ui::warning()),
                        background_color: Some(ui::warning().opacity(0.14)),
                        ..Default::default()
                    },
                ));
            }
        }
    }
    StyledText::new(text).with_highlights(runs)
}

/// The field's text as one owned string, allocated once at its full size so
/// no partial copy is left behind by a growing buffer ([`secret::wipe`]
/// overwrites this one).
fn read_once(text: &gpui_kit::component::input::Rope) -> String {
    let mut value = String::with_capacity(text.len());
    for chunk in text.chunks() {
        value.push_str(chunk);
    }
    value
}
