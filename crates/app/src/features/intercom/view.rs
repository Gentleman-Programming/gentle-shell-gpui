//! The pairing dialog: show a code on this machine, or type another
//! machine's code, compare the three words, and read the outcome. The step
//! machine is `gentle_core::intercom`; the RPC slice lives in the tab.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gentle_core::intercom::{
    Action, FormError, Outcome, OutcomeKind, PairState, Path, Screen, Termination,
    remaining_seconds,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, Size as KitSize, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{IntercomEvent, form_error_text, outcome_message, outcome_title, termination_text};
use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui::{self, ScrollArea as _};

pub struct IntercomView {
    session: Entity<SessionView>,
    show_address: Entity<InputState>,
    link_address: Entity<InputState>,
    port: Entity<InputState>,
    code: Entity<InputState>,
    name: Entity<InputState>,
    draft_epoch: u64,
    _session: Subscription,
    _inputs: Vec<Subscription>,
    _poll: Task<()>,
}

impl EventEmitter<IntercomEvent> for IntercomView {}

impl IntercomView {
    pub fn new(session: Entity<SessionView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial = session.read(cx);
        let screen = initial.intercom_screen().clone();
        let draft = initial.intercom_draft().clone();
        let draft_epoch = initial.intercom_draft_epoch();
        let show_value = match &screen {
            Screen::ShowForm { address, .. } => address.clone(),
            _ => String::new(),
        };
        let show_address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "intercom.show.address_placeholder"))
                .default_value(show_value)
        });
        let link_address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "intercom.link.address_placeholder"))
                .default_value(draft.address.clone())
        });
        let port = cx.new(|cx| InputState::new(window, cx).default_value(draft.port.clone()));
        let code = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(language::text(cx, "intercom.link.code_placeholder"))
                .default_value(draft.code.clone())
        });
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "intercom.link.name_placeholder"))
                .default_value(draft.name.clone())
        });

        let mut inputs = Vec::new();
        inputs.push(cx.subscribe_in(
            &show_address,
            window,
            |this, input, event: &InputEvent, window, cx| {
                this.on_input(InputField::ShowAddress, input, event, window, cx);
            },
        ));
        for (field, input) in [
            (InputField::LinkAddress, &link_address),
            (InputField::Port, &port),
            (InputField::Code, &code),
            (InputField::Name, &name),
        ] {
            inputs.push(cx.subscribe_in(
                input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    this.on_input(field, input, event, window, cx);
                },
            ));
        }

        let session_sub = cx.observe_in(&session, window, |this, session, window, cx| {
            this.sync_inputs(&session, window, cx);
            cx.notify();
        });

        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    let session = this.session.clone();
                    session.update(cx, |session, cx| session.intercom_poll(cx));
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        Self {
            session,
            show_address,
            link_address,
            port,
            code,
            name,
            draft_epoch,
            _session: session_sub,
            _inputs: inputs,
            _poll: poll,
        }
    }

    /// Close the dialog's pairing state (any required reject is queued).
    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.close_intercom(cx));
    }

    #[cfg(test)]
    pub(crate) fn set_code_input_for_test(
        &mut self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.code
            .update(cx, |state, cx| state.set_value(value, window, cx));
    }

    #[cfg(test)]
    pub(crate) fn code_input_for_test(&self, cx: &App) -> String {
        self.code.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(crate) fn link_address_input_for_test(&self, cx: &App) -> String {
        self.link_address.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(crate) fn port_input_for_test(&self, cx: &App) -> String {
        self.port.read(cx).value().to_string()
    }

    fn on_input(
        &mut self,
        field: InputField,
        input: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        match event {
            InputEvent::Change => {
                let value = input.read(cx).value().to_string();
                let action = match field {
                    InputField::ShowAddress => Action::SetShowAddress(value),
                    InputField::LinkAddress => Action::SetLinkAddress(value),
                    InputField::Port => Action::SetLinkPort(value),
                    InputField::Code => Action::SetLinkCode(value),
                    InputField::Name => Action::SetLinkName(value),
                };
                session.update(cx, |session, cx| session.intercom_action(action, cx));
            }
            InputEvent::PressEnter { .. } => {
                let action = match field {
                    InputField::ShowAddress => Action::StartPair,
                    _ => Action::StartLink,
                };
                session.update(cx, |session, cx| session.intercom_action(action, cx));
            }
            InputEvent::Blur if matches!(field, InputField::LinkAddress) => {
                session.update(cx, |session, cx| {
                    session.intercom_action(Action::CommitLinkAddress, cx)
                });
            }
            _ => {}
        }
    }

    fn sync_inputs(
        &mut self,
        session: &Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (epoch, draft, show_address) = {
            let session = session.read(cx);
            let screen = session.intercom_screen().clone();
            let show_address = match screen {
                Screen::ShowForm { address, .. } => address,
                _ => String::new(),
            };
            (
                session.intercom_draft_epoch(),
                session.intercom_draft().clone(),
                show_address,
            )
        };
        if epoch == self.draft_epoch {
            return;
        }
        self.draft_epoch = epoch;
        self.show_address
            .update(cx, |state, cx| state.set_value(show_address, window, cx));
        self.link_address
            .update(cx, |state, cx| state.set_value(draft.address, window, cx));
        self.port
            .update(cx, |state, cx| state.set_value(draft.port, window, cx));
        self.code
            .update(cx, |state, cx| state.set_value(draft.code, window, cx));
        self.name
            .update(cx, |state, cx| state.set_value(draft.name, window, cx));
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.intercom_action(action, cx));
        cx.notify();
    }

    fn path_selector(&self, active: Path, cx: &mut Context<Self>) -> impl IntoElement {
        let show = language::text(cx, "intercom.path.show");
        let code = language::text(cx, "intercom.path.type");
        let labels = [show, code];
        let selected = match active {
            Path::ShowCode => 0,
            Path::TypeCode => 1,
        };
        let show_address = self.show_address.clone();
        let link_address = self.link_address.clone();
        ui::segmented(
            "intercom-path",
            language::text(cx, "intercom.title"),
            &labels,
            Some(selected),
            cx.listener(move |this, index: &usize, window, cx| {
                let (action, input) = if *index == 0 {
                    (Action::ShowCode, &show_address)
                } else {
                    (Action::TypeCode, &link_address)
                };
                this.act(action, cx);
                input.update(cx, |state, cx| state.focus(window, cx));
            }),
        )
    }

    fn confirm_buttons(
        &self,
        yes: Action,
        no: Action,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let yes_label = language::text(cx, "intercom.yes");
        let no_label = language::text(cx, "intercom.no");
        let yes_action = yes;
        let no_action = no;
        h_flex()
            .w_full()
            .gap_2()
            .flex_wrap()
            .child(
                ActionButton::new("intercom-yes")
                    .secondary()
                    .flex_1()
                    .label(yes_label)
                    .disabled(disabled)
                    .debug_selector(|| "intercom-yes".into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(yes_action.clone(), cx);
                    })),
            )
            .child(
                ActionButton::new("intercom-no")
                    .secondary()
                    .flex_1()
                    .label(no_label)
                    .disabled(disabled)
                    .debug_selector(|| "intercom-no".into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(no_action.clone(), cx);
                    })),
            )
    }

    fn words_row(words: &[String]) -> Div {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .children(words.iter().enumerate().map(|(index, word)| {
                div()
                    .debug_selector(move || format!("intercom-word-{index}"))
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(ui::well())
                    .border_1()
                    .border_color(ui::border())
                    .text_size(rems(22. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(word.clone())
            }))
    }

    fn field_block(label: String, input: &Entity<InputState>, selector: &'static str) -> Div {
        v_flex()
            .gap_1()
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(label),
            )
            .child(
                ui::field().debug_selector(move || selector.into()).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).appearance(false)),
                ),
            )
    }

    fn render_show_form(
        &self,
        address: String,
        error: Option<FormError>,
        cx: &mut Context<Self>,
    ) -> Div {
        let _ = address;
        let start_label = language::text(cx, "intercom.show.start");
        v_flex()
            .gap_3()
            .child(Self::field_block(
                language::text(cx, "intercom.show.address_label"),
                &self.show_address,
                "intercom-show-address-field",
            ))
            .children(error.map(|error| self.form_error(&error, cx)))
            .child(
                h_flex().w_full().justify_end().child(
                    ActionButton::new("intercom-show-code")
                        .primary()
                        .label(start_label)
                        .debug_selector(|| "intercom-show-code".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.act(Action::StartPair, cx);
                        })),
                ),
            )
    }

    fn form_error(&self, error: &FormError, cx: &App) -> Div {
        div()
            .debug_selector(|| "intercom-form-error".into())
            .w_full()
            .rounded_lg()
            .bg(ui::danger().opacity(0.08))
            .border_1()
            .border_color(ui::danger().opacity(0.35))
            .px_3()
            .py_2()
            .text_sm()
            .text_color(ui::danger())
            .whitespace_normal()
            .child(form_error_text(cx, error))
    }

    fn render_type_form(
        &self,
        error: Option<FormError>,
        draft_address: &str,
        tailnet: &[gentle_core::intercom::TailnetDevice],
        cx: &mut Context<Self>,
    ) -> Div {
        let devices = (!tailnet.is_empty()).then(|| {
            v_flex()
                .gap_2()
                .child(ui::section_label(language::text(
                    cx,
                    "intercom.link.devices_label",
                )))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .children(tailnet.iter().enumerate().map(|(index, device)| {
                            let label = format!("{} · {}", device.name, device.address);
                            let selected = draft_address == device.address;
                            ActionButton::new(("intercom-device", index))
                                .small()
                                .max_w_full()
                                .selected(selected)
                                .label(label)
                                .debug_selector(move || format!("intercom-device-{index}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.act(Action::SelectTailnetDevice(index), cx);
                                }))
                        })),
                )
        });
        let start_label = language::text(cx, "intercom.link.start");
        v_flex()
            .gap_3()
            .children(devices)
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .flex_wrap()
                    .items_end()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(rems(210. / 16.))
                            .child(Self::field_block(
                                language::text(cx, "intercom.link.address_label"),
                                &self.link_address,
                                "intercom-link-address-field",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(rems(128. / 16.))
                            .child(Self::field_block(
                                language::text(cx, "intercom.link.port_label"),
                                &self.port,
                                "intercom-port-field",
                            )),
                    ),
            )
            .child(Self::field_block(
                language::text(cx, "intercom.link.code_label"),
                &self.code,
                "intercom-code-field",
            ))
            .child(Self::field_block(
                language::text(cx, "intercom.link.name_label"),
                &self.name,
                "intercom-name-field",
            ))
            .children(error.map(|error| self.form_error(&error, cx)))
            .child(
                h_flex().w_full().justify_end().child(
                    ActionButton::new("intercom-link-start")
                        .primary()
                        .label(start_label)
                        .debug_selector(|| "intercom-link-start".into())
                        .on_click(cx.listener(|this, _, _, cx| this.act(Action::StartLink, cx))),
                ),
            )
    }

    fn render_show_code(
        &self,
        data: gentle_core::intercom::ShowCodeData,
        cx: &mut Context<Self>,
    ) -> Div {
        let code = data.pairing.code.clone();
        let copied = language::text(cx, "session.view.copied");
        let address = data.pairing.address();
        let hint = data
            .pairing
            .link_hint
            .is_none()
            .then(|| language::text(cx, "intercom.show.address_hint"));
        let time_left = language::text(cx, "intercom.show.time_left").replace(
            "{}",
            &clock(remaining_seconds(data.pairing.expires_at, now_ms())),
        );
        let waiting = language::text(cx, "intercom.show.waiting");
        let confirming_wait = language::text(cx, "intercom.show.confirming_wait");
        let leaving_cancels = language::text(cx, "intercom.show.leaving_cancels");
        let cancel_label = language::text(cx, "intercom.show.cancel_pairing");
        let requester = data
            .requester
            .clone()
            .map(|name| language::text(cx, "intercom.show.requester").replace("{}", &name));
        let awaiting_confirm =
            data.confirmed || data.deciding == Some(gentle_core::intercom::Decision::Confirm);
        let show_buttons = data.state == PairState::Confirming && !awaiting_confirm;
        let disabled = data.deciding.is_some() || data.confirmed;
        let mut column = v_flex().gap_3().min_w_0();
        if data.state == PairState::Waiting {
            column = column
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(cx, "intercom.show.code_label")),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .flex_wrap()
                                .items_center()
                                .child(
                                    ui::well_box()
                                        .flex_1()
                                        .min_w(rems(200. / 16.))
                                        .px_4()
                                        .py_3()
                                        .items_center()
                                        .debug_selector(|| "intercom-code".into())
                                        .child(
                                            div()
                                                .text_size(rems(28. / 16.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(ui::fg())
                                                .child(code.clone()),
                                        ),
                                )
                                .child(
                                    ActionButton::new("intercom-copy-code")
                                        .secondary()
                                        .small()
                                        .icon(Icon::new(IconName::Copy))
                                        .label(language::text(cx, "intercom.show.copy"))
                                        .debug_selector(|| "intercom-copy-code".into())
                                        .on_click({
                                            let code = code.clone();
                                            let copied = copied.clone();
                                            move |_, window, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    code.clone(),
                                                ));
                                                window.push_notification(
                                                    Notification::success(copied.clone()),
                                                    cx,
                                                );
                                            }
                                        }),
                                ),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(cx, "intercom.show.address_for_other")),
                        )
                        .child(
                            ui::well_box()
                                .px_3()
                                .py_2()
                                .debug_selector(|| "intercom-dial-address".into())
                                .child(address),
                        )
                        .children(hint.map(|hint| {
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .whitespace_normal()
                                .child(hint)
                        })),
                );
        }
        column = column.child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .debug_selector(|| "intercom-time-left".into())
                .child(time_left),
        );
        if data.state == PairState::Waiting {
            column = column.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(ui::spinner(KitSize::Small, ui::accent()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .debug_selector(|| "intercom-show-waiting".into())
                            .text_sm()
                            .text_color(ui::muted())
                            .child(waiting),
                    ),
            );
        } else {
            column = column
                .children(requester.map(|text| {
                    div()
                        .text_sm()
                        .text_color(ui::fg())
                        .whitespace_normal()
                        .child(text)
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .whitespace_normal()
                        .debug_selector(|| "intercom-words-question".into())
                        .child(language::text(cx, "intercom.link.words_title")),
                )
                .child(Self::words_row(&data.words));
            if show_buttons {
                column = column.child(self.confirm_buttons(
                    Action::PairYes,
                    Action::PairNo,
                    disabled,
                    cx,
                ));
            }
            if awaiting_confirm || data.deciding.is_some() {
                column = column.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .child(ui::spinner(KitSize::Small, ui::accent()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_sm()
                                .text_color(ui::muted())
                                .child(confirming_wait.clone()),
                        ),
                );
            }
            if awaiting_confirm {
                column = column.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(ui::warning())
                        .debug_selector(|| "intercom-cancel-warning".into())
                        .child(leaving_cancels),
                );
            }
        }
        if data.state == PairState::Waiting || awaiting_confirm {
            column = column.child(
                h_flex().w_full().min_w_0().flex_wrap().justify_end().child(
                    ActionButton::new("intercom-cancel-pairing")
                        .secondary()
                        .label(cancel_label)
                        .debug_selector(|| "intercom-cancel-pairing".into())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(IntercomEvent::Close))),
                ),
            );
        }
        column
    }

    fn render_link_words(
        &self,
        data: gentle_core::intercom::LinkWordsData,
        cx: &mut Context<Self>,
    ) -> Div {
        let peer = language::text(cx, "intercom.link.peer").replace("{}", &data.peer_name);
        let disabled = data.deciding.is_some();
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(ui::fg())
                    .whitespace_normal()
                    .child(peer),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .whitespace_normal()
                    .debug_selector(|| "intercom-words-question".into())
                    .child(language::text(cx, "intercom.link.words_title")),
            )
            .child(Self::words_row(&data.words))
            .when(disabled, |column| {
                column.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .child(ui::spinner(KitSize::Small, ui::accent()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_sm()
                                .text_color(ui::muted())
                                .child(language::text(cx, "intercom.show.confirming_wait")),
                        ),
                )
            })
            .child(self.confirm_buttons(Action::LinkYes, Action::LinkNo, disabled, cx))
    }

    fn render_outcome(&self, outcome: Outcome, cx: &mut Context<Self>) -> Div {
        let (icon, color) = match outcome.kind {
            OutcomeKind::Linked => (IconName::CircleCheck, ui::success()),
            OutcomeKind::Rejected => (IconName::CircleX, ui::danger()),
            OutcomeKind::Expired => (IconName::Clock, ui::warning()),
            OutcomeKind::Failed => (IconName::Info, ui::danger()),
        };
        let title = outcome_title(cx, outcome.kind);
        let message = outcome_message(cx, &outcome);
        let back = outcome.back;
        let close_label = language::text(cx, "intercom.close");
        let back_label = language::text(cx, "intercom.back");
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(rems(1.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .child(title),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "intercom-outcome-message".into())
                    .text_sm()
                    .text_color(ui::fg())
                    .whitespace_normal()
                    .child(message),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .flex_wrap()
                    .when_some(back, |row, path| {
                        let _ = path;
                        row.child(
                            ActionButton::new("intercom-back")
                                .secondary()
                                .label(back_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.act(Action::Back, cx);
                                })),
                        )
                    })
                    .child(
                        ActionButton::new("intercom-result-close")
                            .primary()
                            .label(close_label)
                            .debug_selector(|| "intercom-result-close".into())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(IntercomEvent::Close))),
                    ),
            )
    }

    fn render_ended(&self, reason: Termination, cx: &mut Context<Self>) -> Div {
        let close_label = language::text(cx, "intercom.close");
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::Info).small().text_color(ui::warning()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(ui::fg())
                            .whitespace_normal()
                            .debug_selector(|| "intercom-ended".into())
                            .child(termination_text(cx, reason)),
                    ),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    ActionButton::new("intercom-ended-close")
                        .primary()
                        .label(close_label)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(IntercomEvent::Close))),
                ),
            )
    }

    fn render_body(&self, screen: Screen, cx: &mut Context<Self>) -> Div {
        let tailnet = {
            let session = self.session.read(cx);
            session.intercom_tailnet().to_vec()
        };
        let draft_address = self.session.read(cx).intercom_draft().address.clone();
        match screen {
            Screen::ShowForm { address, error } => {
                let form = self.render_show_form(address, error, cx);
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_4()
                    .child(self.path_selector(Path::ShowCode, cx))
                    .child(form)
            }
            Screen::TypeForm { error } => {
                let form = self.render_type_form(error, &draft_address, &tailnet, cx);
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_4()
                    .child(self.path_selector(Path::TypeCode, cx))
                    .child(form)
            }
            Screen::ShowStarting => self.starting(language::text(cx, "intercom.show.starting"), cx),
            Screen::LinkStarting => self.starting(language::text(cx, "intercom.link.starting"), cx),
            Screen::ShowCode(data) => self.render_show_code(data, cx),
            Screen::LinkWords(data) => self.render_link_words(data, cx),
            Screen::LinkWaiting { peer_name } => {
                let text = language::text(cx, "intercom.link.waiting");
                let close_label = language::text(cx, "intercom.close");
                let peer = language::text(cx, "intercom.link.peer").replace("{}", &peer_name);
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(ui::fg())
                            .whitespace_normal()
                            .child(peer),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(ui::spinner(KitSize::Small, ui::accent()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .text_color(ui::muted())
                                    .whitespace_normal()
                                    .debug_selector(|| "intercom-link-waiting".into())
                                    .child(text),
                            ),
                    )
                    .child(
                        h_flex().w_full().justify_end().child(
                            ActionButton::new("intercom-link-close")
                                .primary()
                                .label(close_label)
                                .debug_selector(|| "intercom-link-close".into())
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(IntercomEvent::Close);
                                })),
                        ),
                    )
            }
            Screen::ShowResult(outcome) => self.render_outcome(outcome, cx),
            Screen::Ended(reason) => self.render_ended(reason, cx),
            Screen::Closed => div(),
        }
    }

    fn starting(&self, text: String, cx: &mut Context<Self>) -> Div {
        let close_label = language::text(cx, "intercom.close");
        v_flex()
            .gap_3()
            .min_w_0()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(ui::spinner(KitSize::Small, ui::accent()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(ui::muted())
                            .whitespace_normal()
                            .debug_selector(|| "intercom-starting".into())
                            .child(text),
                    ),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    ActionButton::new("intercom-starting-close")
                        .secondary()
                        .label(close_label)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(IntercomEvent::Close))),
                ),
            )
    }
}

#[derive(Clone, Copy)]
enum InputField {
    ShowAddress,
    LinkAddress,
    Port,
    Code,
    Name,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl Render for IntercomView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.session.read(cx).intercom_screen().clone();
        let title = language::text(cx, "intercom.title");
        let close_tip = match &screen {
            Screen::ShowCode(data)
                if data.state == PairState::Waiting
                    || data.confirmed
                    || data.deciding == Some(gentle_core::intercom::Decision::Confirm) =>
            {
                language::text(cx, "intercom.show.cancel_pairing")
            }
            _ => language::text(cx, "intercom.close"),
        };
        let header = ui::screen_header()
            .child(
                Icon::new(IconName::Link)
                    .small()
                    .flex_none()
                    .text_color(ui::muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(title),
            )
            .child(
                ActionButton::new("intercom-close")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip(close_tip)
                    .debug_selector(|| "intercom-close".into())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(IntercomEvent::Close))),
            );
        let body = self.render_body(screen, cx);
        let (backdrop, panel) = ui::workspace_screen(Some(560.));
        backdrop
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.emit(IntercomEvent::Close);
                }),
            )
            .child(ui::pop_in(
                "intercom-screen",
                panel
                    .max_w_full()
                    .debug_selector(|| "intercom-panel".into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(
                        div().flex_1().min_h_0().child(
                            v_flex()
                                .id("intercom-body")
                                .w_full()
                                .min_w_0()
                                .p_4()
                                .gap_4()
                                .scroll_y()
                                .child(body),
                        ),
                    ),
            ))
    }
}
