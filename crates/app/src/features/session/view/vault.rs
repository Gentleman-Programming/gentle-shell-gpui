//! The Engram vault chip beside the permission chip: locked or unlocked and
//! how many entries this session may use, and a card to unlock, switch
//! entries on and off, and lock. Only on a Shell that offers the vault
//! methods and has a vault; older ones show nothing here.
//!
//! Every switch shows what the server last reported, never the click: a
//! switch moves when the answer or `vault_state_changed` says so.

use crate::shared::button::ActionButton;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::desktop_rpc::{VaultEntryKind, VaultState};

use crate::features::session::SessionView;
use crate::shared::language;
use crate::shared::ui;

/// What the card asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum VaultAction {
    Unlock,
    Grant { entry: String, on: bool },
    Lock,
}

type Act = Rc<dyn Fn(VaultAction, &mut Window, &mut App)>;
/// The card opened (`true`) or closed.
type Opened = Rc<dyn Fn(bool, &mut Window, &mut App)>;

impl SessionView {
    /// The chip, once the vault was read and exists; nothing otherwise.
    pub(super) fn render_vault_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.desktop.vault().state()?.clone();
        let changing = self.desktop.vault().changing();
        let opened = cx.entity().downgrade();
        let acted = cx.entity().downgrade();
        Some(
            vault_chip(
                &state,
                changing,
                Some(self.live.vault_picker),
                Rc::new(move |open, _, cx| {
                    let _ = opened.update(cx, |this, cx| {
                        this.live.vault_picker = open;
                        if open {
                            this.live.permission_picker = false;
                            this.live.review_picker = false;
                            this.refresh_vault(cx);
                        } else {
                            this.live.escape_closed = Some(std::time::Instant::now());
                        }
                        cx.notify();
                    });
                }),
                Rc::new(move |action, _, cx| {
                    let _ = acted.update(cx, |this, cx| match action {
                        VaultAction::Unlock => this.unlock_vault(cx),
                        VaultAction::Grant { entry, on } => this.set_vault_grant(&entry, on, cx),
                        VaultAction::Lock => this.lock_vault(cx),
                    });
                }),
                cx,
            )
            .into_any_element(),
        )
    }
}

/// The chip and its card.
pub(super) fn vault_chip(
    state: &VaultState,
    changing: bool,
    open: Option<bool>,
    on_open: Opened,
    on_act: Act,
    cx: &App,
) -> Popover {
    let (icon, label) = if state.unlocked {
        (
            IconName::LockOpen,
            format!(
                "{} · {} {}",
                language::text(cx, "session.vault.chip_unlocked"),
                state.granted(),
                language::text(cx, "session.vault.on_count")
            ),
        )
    } else {
        (
            IconName::Lock,
            language::text(cx, "session.vault.chip_locked"),
        )
    };
    let tooltip = language::text(cx, "session.vault.tooltip");
    let trigger = ActionButton::new("vault-chip")
        .debug_selector(|| "vault-chip".into())
        .ghost()
        .xsmall()
        .text_color(if state.unlocked && state.granted() > 0 {
            ui::warning()
        } else {
            ui::faint()
        })
        .icon(Icon::new(icon))
        .label(label)
        .tooltip(tooltip);
    let state = state.clone();
    Popover::new("vault-popover")
        .anchor(Anchor::BottomRight)
        .trigger(trigger)
        .when_some(open, |popover, open| popover.open(open))
        .w(rems(360. / 16.))
        .appearance(false)
        .on_open_change(move |open, window, cx| {
            on_open(*open, window, cx);
        })
        .content(move |_, _, cx| {
            let header = div()
                .px_2()
                .pt_1p5()
                .pb_1()
                .child(ui::section_label(language::text(cx, "session.vault.title")));
            let hint = |key: &'static str, cx: &App| {
                div()
                    .px_2()
                    .pb_1()
                    .text_size(rems(12. / 16.))
                    .text_color(ui::muted())
                    .whitespace_normal()
                    .child(language::text(cx, key))
            };
            let act = |action: VaultAction, on_act: &Act| {
                let on_act = on_act.clone();
                move |state: &mut PopoverState, window: &mut Window, cx: &mut Context<PopoverState>| {
                    let _ = state;
                    on_act(action.clone(), window, cx);
                }
            };
            let mut content = v_flex()
                .w_full()
                .p(rems(6. / 16.))
                .font_family(cx.theme().font_family.clone())
                .child(header);
            if !state.unlocked {
                let unlock = act(VaultAction::Unlock, &on_act);
                content = content.child(hint("session.vault.locked_hint", cx)).child(
                    h_flex().px_2().py_1().justify_end().child(
                        ActionButton::new("vault-unlock")
                            .debug_selector(|| "vault-unlock".into())
                            .primary()
                            .xsmall()
                            .icon(Icon::new(IconName::LockOpen))
                            .label(language::text(cx, "session.vault.unlock"))
                            .disabled(changing)
                            .on_click(cx.listener(move |state: &mut PopoverState, _, window, cx| {
                                // The passphrase prompt shows over the
                                // composer, under where the card would stay.
                                state.dismiss(window, cx);
                                unlock(state, window, cx)
                            })),
                    ),
                );
            } else {
                content = content.child(hint("session.vault.unlocked_hint", cx));
                if state.entries.is_empty() {
                    content = content.child(hint("session.vault.empty", cx));
                }
                // A long vault scrolls inside the card.
                let mut rows = v_flex()
                    .id("vault-entries")
                    .debug_selector(|| "vault-entries".into())
                    .max_h(rems(320. / 16.))
                    .overflow_y_scroll();
                for (i, entry) in state.entries.iter().enumerate() {
                    let toggle = act(
                        VaultAction::Grant {
                            entry: entry.name.clone(),
                            on: !entry.on,
                        },
                        &on_act,
                    );
                    rows = rows.child(
                        h_flex()
                            .id(SharedString::from(format!("vault-row-{i}")))
                            .w_full()
                            .gap_3()
                            .px_2()
                            .py_2()
                            .rounded(rems(ui::ISLAND_ROW / 16.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(rems(13. / 16.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(ui::fg())
                                                    .child(shown(&entry.name, NAME_CHARS)),
                                            )
                                            .child(
                                                ui::chip(
                                                    shown(&kind_label(&entry.kind, cx), KIND_CHARS),
                                                    ui::muted(),
                                                )
                                                .flex_none(),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(rems(12. / 16.))
                                            .text_color(ui::muted())
                                            .child(shown(&entry.destination, NAME_CHARS)),
                                    )
                                    .when(entry.changed, |this| {
                                        this.child(
                                            div()
                                                .text_size(rems(11. / 16.))
                                                .text_color(ui::warning())
                                                .whitespace_normal()
                                                .child(language::text(cx, "session.vault.changed")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .debug_selector(move || format!("vault-switch-{i}"))
                                    .child(
                                        Switch::new(("vault-switch", i))
                                            .checked(entry.on)
                                            .color(ui::accent())
                                            .disabled(changing)
                                            .on_click(cx.listener(
                                                move |state: &mut PopoverState, _: &bool, window, cx| {
                                                    toggle(state, window, cx)
                                                },
                                            )),
                                    ),
                            ),
                    );
                }
                content = content.child(rows);
                let lock = act(VaultAction::Lock, &on_act);
                content = content.child(
                    h_flex().px_2().py_1().justify_end().child(
                        ActionButton::new("vault-lock")
                            .debug_selector(|| "vault-lock".into())
                            .xsmall()
                            .icon(Icon::new(IconName::Lock))
                            .label(language::text(cx, "session.vault.lock"))
                            .on_click(cx.listener(move |state: &mut PopoverState, _, window, cx| {
                                lock(state, window, cx)
                            })),
                    ),
                );
            }
            ui::island(cx)
                .w_full()
                .child(ui::popover_in(
                    ElementId::Name("vault-popover-in".into()),
                    content,
                ))
                .into_any_element()
        })
}

/// The most characters of an entry's name or destination the card shows.
const NAME_CHARS: usize = 120;
/// The most characters of an entry's kind its chip shows.
const KIND_CHARS: usize = 24;

/// `text`, which comes from outside the app, as the card shows it: control
/// characters (line breaks among them) and bidirectional controls dropped,
/// cut to `max` characters with "…".
fn shown(text: &str, max: usize) -> String {
    let mut kept = text.chars().filter(|&c| {
        !c.is_control()
            && !matches!(
                c,
                '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
    });
    let mut out: String = kept.by_ref().take(max).collect();
    if kept.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

fn kind_label(kind: &VaultEntryKind, cx: &App) -> String {
    match kind {
        VaultEntryKind::SshTarget => language::text(cx, "session.vault.kind.ssh_target"),
        VaultEntryKind::HttpCredential => language::text(cx, "session.vault.kind.http_credential"),
        VaultEntryKind::WebLogin => language::text(cx, "session.vault.kind.web_login"),
        VaultEntryKind::Other(kind) => kind.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{
        Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px,
    };
    use pi_rpc::desktop_rpc::{Capabilities, DesktopSession, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
    use pi_rpc::{UiMethod, UiRequest};
    use serde_json::{Value, json};

    use super::{VaultAction, vault_chip};
    use crate::features::session::state::desktop::vault::Vault;

    /// Stands in for the tab: the real slice and session, the real chip,
    /// and the requests the slice hands out.
    struct Host {
        vault: Vault,
        session: DesktopSession,
        sent: Rc<RefCell<Vec<Value>>>,
    }

    impl Host {
        fn pump(&mut self) {
            for send in self.vault.pump(&mut self.session).sends {
                let payload: Value = serde_json::from_str(send.request.payload()).unwrap();
                self.sent.borrow_mut().push(payload);
            }
        }

        fn answer(&mut self, data: Value) {
            let id = self.session.pending().unwrap().0.to_string();
            let record = json!({
                "schema": SCHEMA, "kind": "response", "requestId": id, "ok": true, "data": data,
            });
            let _ = self.vault.apply(
                &mut self.session,
                &UiRequest {
                    id: "ui-1".into(),
                    timeout: None,
                    method: UiMethod::SetWidget {
                        key: WIDGET_KEY.into(),
                        lines: Some(vec![record.to_string()]),
                        placement: None,
                    },
                },
            );
        }
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let acted = cx.entity().downgrade();
            let chip = self.vault.state().map(|state| {
                vault_chip(
                    state,
                    self.vault.changing(),
                    None,
                    Rc::new(|_, _, _| {}),
                    Rc::new(move |action, _, cx| {
                        let _ = acted.update(cx, |host: &mut Host, cx| {
                            match action {
                                VaultAction::Unlock => host.vault.unlock(),
                                VaultAction::Grant { entry, on } => {
                                    host.vault.set_grant(&entry, on)
                                }
                                VaultAction::Lock => host.vault.lock(),
                            };
                            host.pump();
                            cx.notify();
                        });
                    }),
                    cx,
                )
            });
            div()
                .size_full()
                .p_4()
                .flex()
                .flex_col()
                .justify_end()
                .child(div().w(px(600.)).flex().justify_end().children(chip))
        }
    }

    fn locked() -> Value {
        json!({"exists": true, "unlocked": false, "entries": []})
    }

    fn unlocked(on: bool) -> Value {
        json!({"exists": true, "unlocked": true, "entries": [
            {"name": "prod", "kind": "ssh-target", "destination": "deploy@prod", "on": on, "changed": false},
            {"name": "api", "kind": "http-credential", "destination": "https://api.example", "on": false, "changed": true},
        ]})
    }

    fn open(cx: &mut TestAppContext, data: Value) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let sent = Rc::new(RefCell::new(Vec::new()));
        let (host, cx) = cx.add_window_view(|_, _| {
            let mut vault = Vault::default();
            vault.set_capabilities(Capabilities {
                methods: [
                    "get_vault_state",
                    "unlock_vault",
                    "set_vault_grant",
                    "lock_vault",
                ]
                .map(String::from)
                .to_vec(),
                events: vec!["vault_state_changed".into()],
                schema: Some(SCHEMA.into()),
                command: Some(PROMPT_COMMAND.into()),
                widget: Some(WIDGET_KEY.into()),
            });
            Host {
                vault,
                session: DesktopSession::new(),
                sent,
            }
        });
        host.update(cx, |host, cx| {
            host.pump();
            host.answer(data);
            cx.notify();
        });
        cx.run_until_parked();
        (host, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        cx.run_until_parked();
        let at = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
            .center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    fn last_sent(host: &Entity<Host>, cx: &mut VisualTestContext) -> Value {
        host.read_with(cx, |host, _| host.sent.borrow().last().cloned().unwrap())
    }

    #[gpui::test]
    fn a_locked_vault_offers_only_unlock_which_sends_no_params(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, locked());
        click(cx, "vault-chip");
        assert!(cx.debug_bounds("vault-switch-0").is_none());
        assert!(cx.debug_bounds("vault-lock").is_none());
        click(cx, "vault-unlock");
        let sent = last_sent(&host, cx);
        assert_eq!(sent["method"], "unlock_vault");
        assert_eq!(sent["params"], json!({}));
    }

    #[gpui::test]
    fn an_unlocked_vault_lists_each_entry_and_its_switch_asks_the_server(cx: &mut TestAppContext) {
        let (host, cx) = open(cx, unlocked(false));
        click(cx, "vault-chip");
        assert!(cx.debug_bounds("vault-switch-0").is_some());
        assert!(cx.debug_bounds("vault-switch-1").is_some());
        assert!(cx.debug_bounds("vault-unlock").is_none());
        click(cx, "vault-switch-0");
        let sent = last_sent(&host, cx);
        assert_eq!(sent["method"], "set_vault_grant");
        assert_eq!(sent["params"], json!({"entry": "prod", "on": true}));
        // The switch shows the server's answer, not the click.
        assert!(!host.read_with(cx, |host, _| host.vault.state().unwrap().entries[0].on));
        host.update(cx, |host, cx| {
            host.answer(unlocked(true));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(host.read_with(cx, |host, _| host.vault.state().unwrap().entries[0].on));
        click(cx, "vault-lock");
        assert_eq!(last_sent(&host, cx)["method"], "lock_vault");
    }

    #[test]
    fn what_an_entry_shows_has_no_controls_and_is_bounded() {
        assert_eq!(
            super::shown("prod\u{202E}gnp.exe\n\u{2066}db\tbox\u{200F}", 80),
            "prodgnp.exedbbox"
        );
        assert_eq!(
            super::shown(&"a".repeat(30), 24),
            format!("{}…", "a".repeat(23))
        );
        assert_eq!(super::shown(&"a".repeat(24), 24), "a".repeat(24));
    }

    #[gpui::test]
    fn no_vault_means_no_chip(cx: &mut TestAppContext) {
        let (_host, cx) = open(
            cx,
            json!({"exists": false, "unlocked": false, "entries": []}),
        );
        assert!(cx.debug_bounds("vault-chip").is_none());
    }
}
