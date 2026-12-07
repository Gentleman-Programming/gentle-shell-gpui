//! Remote access: the machines this computer reaches, added from one field
//! (a pairing link, or a server's SSH or tailnet address); then sharing
//! this machine: as a host (on or off, where it listens and the address
//! other machines reach it by), its pairing code, the device asking to pair
//! and its paired devices, and whether it is reachable from the tailnet,
//! with its tailnet address as a QR, and while it is the host, Phone
//! access with the `tailscale serve` command. Each machine may be made the
//! host, which keeps the machine list every computer shares. Listening,
//! pairing, revoking, keeping machines connected and the host are
//! `features::remote`'s.

use gentle_core::remote_host::{RemoteHost, parse_listen, parse_port, parse_reach};
use gentle_core::remote_machines::{HostOffer, NewMachine, THIS_MACHINE};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{
    Tone, actions, field, item, list_row, note, section, section_described, setting, stacked,
    switch,
};
use crate::features::remote;
use crate::shared::button::ActionButton;
use crate::shared::{language, qr, ui};

/// The fields a person types into, in the order shown.
#[derive(Clone, Copy)]
enum Field {
    Address,
    Port,
    Reach,
}

impl Field {
    const ALL: [Field; 3] = [Field::Address, Field::Port, Field::Reach];

    /// Its place in [`Self::ALL`], and in [`RemoteUi`]'s arrays.
    fn index(self) -> usize {
        match self {
            Field::Address => 0,
            Field::Port => 1,
            Field::Reach => 2,
        }
    }

    /// The catalog key of its label.
    fn label(self) -> &'static str {
        match self {
            Field::Address => "settings.remote.field.listen",
            Field::Port => "settings.remote.field.port",
            Field::Reach => "settings.remote.field.reach",
        }
    }

    /// The catalog key of what it is for.
    fn hint(self) -> &'static str {
        match self {
            Field::Address => "settings.remote.field.listen_hint",
            Field::Port => "settings.remote.field.port_hint",
            Field::Reach => "settings.remote.field.reach_hint",
        }
    }

    fn text(self, setting: &RemoteHost) -> String {
        match self {
            Field::Address => setting.listen.to_string(),
            Field::Port => setting.port.to_string(),
            Field::Reach => setting.reach.clone(),
        }
    }

    /// `setting` with this field set to `text`, or why `text` is refused.
    fn apply(self, setting: RemoteHost, text: &str) -> Result<RemoteHost, &'static str> {
        Ok(match self {
            Field::Address => RemoteHost {
                listen: parse_listen(text)?,
                ..setting
            },
            Field::Port => RemoteHost {
                port: parse_port(text)?,
                ..setting
            },
            Field::Reach => RemoteHost {
                reach: parse_reach(text)?,
                ..setting
            },
        })
    }
}

pub(super) struct RemoteUi {
    /// One input per [`Field`], in its order.
    inputs: [Entity<InputState>; Field::ALL.len()],
    /// Why the text in each field was refused; the setting kept its value.
    refused: [Option<&'static str>; Field::ALL.len()],
    /// Add a machine: a pairing link, or a server's SSH or tailnet address.
    machine_add: Entity<InputState>,
    /// The name this computer goes by on the machines it pairs with; asked
    /// for only while `machine_add` holds a pairing link.
    machine_device: Entity<InputState>,
    /// The new name of the machine being renamed, whose key is `renaming`.
    machine_name: Entity<InputState>,
    renaming: Option<String>,
    /// Why the name typed was refused.
    name_refused: Option<&'static str>,
    /// The add count last seen: a newer one clears `machine_add`.
    seen_adds: u64,
    /// Who's connected shows addresses hidden ([`hide_addresses`]), for a
    /// screen others see.
    ///
    /// [`hide_addresses`]: gentle_core::remote_machines::hide_addresses
    pub(super) hide_addresses: bool,
    /// The hidden addresses clicked open, by `<machine key>/<client id>`.
    pub(super) revealed: std::collections::HashSet<String>,
    _inputs: Vec<Subscription>,
}

impl RemoteUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let setting = remote::get(cx).map(|remote| remote.setting().clone());
        let inputs = Field::ALL.map(|field| {
            let text = setting.as_ref().map(|s| field.text(s)).unwrap_or_default();
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(text, window, cx);
                state
            })
        });
        let mut subscriptions: Vec<Subscription> = Field::ALL
            .iter()
            .zip(&inputs)
            .map(|(field, input)| {
                let field = *field;
                cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.apply_remote_field(field, cx);
                    }
                })
            })
            .collect();
        let machine_add = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(
                cx,
                "settings.remote.machines.add_placeholder",
            ))
        });
        let host_name = sysinfo::System::host_name().unwrap_or_default();
        let machine_device = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(host_name, window, cx);
            state
        });
        let machine_name = cx.new(|cx| InputState::new(window, cx));
        subscriptions.push(cx.subscribe(
            &machine_add,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.add_machine(cx),
                // This computer's name shows while the text is a link.
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        ));
        subscriptions.push(
            cx.subscribe(&machine_name, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.apply_machine_name(cx);
                }
            }),
        );
        subscriptions.push(
            cx.observe_global_in::<remote::Remote>(window, |this, window, cx| {
                this.clear_added_field(window, cx)
            }),
        );
        Self {
            inputs,
            refused: [None; Field::ALL.len()],
            machine_add,
            machine_device,
            machine_name,
            renaming: None,
            name_refused: None,
            seen_adds: remote::get(cx).map_or(0, |state| state.adds()),
            hide_addresses: true,
            revealed: Default::default(),
            _inputs: subscriptions,
        }
    }
}

impl SettingsView {
    /// Open on Remote access (the title bar's Host chip, the sidebar).
    pub(crate) fn show_remote_access(&mut self, cx: &mut Context<Self>) {
        self.navigate_to(super::navigation::SettingsPage::RemoteAccess, cx);
    }

    /// A machine added: empty Add a machine.
    fn clear_added_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adds) = remote::get(cx).map(|state| state.adds()) else {
            return;
        };
        if adds == self.remote.seen_adds {
            return;
        }
        self.remote.seen_adds = adds;
        self.remote
            .machine_add
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// Take what was typed in `field`: a valid value is saved and applied,
    /// an invalid one is refused with the reason and changes nothing.
    fn apply_remote_field(&mut self, field: Field, cx: &mut Context<Self>) {
        let Some(setting) = remote::get(cx).map(|remote| remote.setting().clone()) else {
            return;
        };
        let text = self.remote.inputs[field.index()]
            .read(cx)
            .value()
            .to_string();
        let applied = field.apply(setting, &text);
        self.remote.refused[field.index()] = applied.as_ref().err().copied();
        if let Ok(setting) = applied {
            remote::set(setting, cx);
        }
        cx.notify();
    }

    pub(super) fn remote_host_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Server,
            language::text(cx, "settings.remote.this_machine"),
        );
        let Some(state) = remote::get(cx) else {
            return section.child(note(
                Tone::Info,
                language::text(cx, "settings.remote.unavailable"),
            ));
        };
        let setting_now = state.setting().clone();
        let status = match (state.listening(), state.error()) {
            (Some(address), _) => Some(note(
                Tone::Success,
                language::text(cx, "settings.remote.listening").replace("{}", &address.to_string()),
            )),
            (None, Some(error)) => Some(note(
                Tone::Danger,
                language::text(cx, "settings.remote.not_listening").replace("{}", error),
            )),
            (None, None) => None,
        };
        let unsaved = state.save_error().map(|error| {
            note(
                Tone::Danger,
                language::text(cx, "settings.remote.unsaved").replace("{}", error),
            )
        });
        // Switching on with no address to be reached at is refused under
        // that field, as a typed value is.
        let host = switch(
            "remote-host",
            setting_now.enabled,
            cx.listener(|this, on: &bool, _, cx| {
                if let Some(setting) = remote::get(cx).map(|remote| remote.setting().clone()) {
                    match setting.switched(*on) {
                        Ok(setting) => remote::set(setting, cx),
                        Err(reason) => this.remote.refused[Field::Reach.index()] = Some(reason),
                    }
                }
                cx.notify();
            }),
        );
        section
            .child(setting(
                language::text(cx, "settings.remote.host"),
                Some(language::text(cx, "settings.remote.host_hint").into()),
                host,
            ))
            .children(
                status
                    .into_iter()
                    .chain(unsaved)
                    .map(|line| div().pb_2().child(line)),
            )
            .children(Field::ALL.map(|field| self.remote_field(field, cx)))
    }

    /// One of the host's fields: its name and what it is for, the field at
    /// its right (Enter or leaving it applies it), and why a value was
    /// refused under it.
    fn remote_field(&self, which: Field, cx: &App) -> Div {
        let refused = self.remote.refused[which.index()];
        setting(
            language::text(cx, which.label()),
            Some(language::text(cx, which.hint()).into()),
            v_flex()
                .w(rems(240. / 16.))
                .max_w_full()
                .gap_1()
                .child(field(
                    Input::new(&self.remote.inputs[which.index()])
                        .appearance(false)
                        .small(),
                    refused.is_some(),
                ))
                .children(
                    refused.map(|reason| div().text_xs().text_color(ui::danger()).child(reason)),
                ),
        )
    }

    pub(super) fn remote_pairing_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Link,
            language::text(cx, "settings.remote.pair.section"),
            language::text(cx, "settings.remote.pair.description"),
        );
        let Some(state) = remote::get(cx).filter(|remote| remote.listening().is_some()) else {
            let on = remote::get(cx).is_some_and(|remote| remote.setting().enabled);
            return section.child(note(
                Tone::Info,
                language::text(
                    cx,
                    if on {
                        "settings.remote.pair.until_listening"
                    } else {
                        "settings.remote.pair.switch_on"
                    },
                ),
            ));
        };
        let asking = state
            .pairing_request()
            .map(|request| pairing_request(request, cx));
        let shown = state.pairing();
        let code: Option<AnyElement> = match shown {
            None => None,
            Some(Err(error)) => Some(note(Tone::Danger, error.clone()).into_any_element()),
            Some(Ok(pairing)) => Some(
                shareable(
                    "remote-pairing",
                    pairing.qr.clone(),
                    pairing.link.clone(),
                    language::text(cx, "settings.remote.pair.scan"),
                    language::text(cx, "settings.remote.pair.copy_link"),
                    Some(
                        language::text(cx, "settings.remote.pair.valid_for").replace(
                            "{}",
                            &(pi_rpc::remote::CODE_LIFETIME.as_secs() / 60).to_string(),
                        ),
                    ),
                    cx,
                )
                .into_any_element(),
            ),
        };
        let has_code = matches!(shown, Some(Ok(_)));
        let create = ActionButton::new("remote-new-code")
            .small()
            .icon(Icon::new(IconName::Link))
            .label(language::text(
                cx,
                if has_code {
                    "settings.remote.pair.new_code"
                } else {
                    "settings.remote.pair.create"
                },
            ))
            .on_click(|_, _, cx| remote::new_pairing(cx));
        let create = if has_code {
            create.secondary()
        } else {
            create.primary()
        };
        section
            .children(asking)
            .children(code)
            .child(actions().child(create))
    }

    /// Reachable from the tailnet: the switch, how the server's tailnet
    /// listener stands under it and, while it listens there with a name,
    /// the address as a QR another of the owner's devices scans. Phone
    /// access comes first while this machine is the host.
    pub(super) fn remote_tailnet_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Globe,
            language::text(cx, "settings.remote.tailnet.section"),
        );
        let phone = self.remote_phone_rows(cx);
        let section = section.children(phone);
        let Some(state) = remote::get(cx) else {
            return section;
        };
        // Dimmed while this machine's server isn't connected.
        let on = state.tailnet_on();
        let status = match (on, state.tailnet_error()) {
            (Some(true), Some(error)) => Some(note(
                Tone::Danger,
                language::text(cx, "settings.remote.tailnet.not_listening").replace("{}", error),
            )),
            (Some(true), None) => Some(note(
                Tone::Success,
                language::text(cx, "settings.remote.tailnet.listening"),
            )),
            _ => None,
        };
        let tailnet = state
            .tailnet()
            .map(|tailnet| (tailnet.qr.clone(), tailnet.address.clone()));
        let toggle = switch(
            "remote-tailnet",
            on == Some(true),
            cx.listener(|_, on: &bool, _, cx| {
                remote::set_tailnet(*on, cx);
                cx.notify();
            }),
        )
        .disabled(on.is_none());
        section
            .child(
                setting(
                    language::text(cx, "settings.remote.tailnet.switch"),
                    Some(language::text(cx, "settings.remote.tailnet.switch_hint").into()),
                    toggle,
                )
                .when(on.is_none(), |row| row.opacity(0.6)),
            )
            .children(status.map(|line| div().pb_2().child(line)))
            .children(tailnet.map(|(qr, address)| {
                shareable(
                    "remote-tailnet",
                    qr,
                    address,
                    language::text(cx, "settings.remote.tailnet.hint"),
                    language::text(cx, "settings.remote.tailnet.copy"),
                    None,
                    cx,
                )
            }))
    }

    /// Phone access, while this machine is the host: the switch, how it
    /// stands and, while it serves, the exact `tailscale serve` command that
    /// puts it on the owner's tailnet.
    fn remote_phone_rows(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = remote::get(cx)?;
        if state.host() != Some(THIS_MACHINE) {
            return None;
        }
        let web = state.web().cloned();
        let on = web.as_ref().map(|web| web.on);
        let status = match &web {
            Some(web) if web.on => Some(match &web.error {
                Some(error) => note(
                    Tone::Danger,
                    language::text(cx, "settings.remote.web.not_serving").replace("{}", error),
                ),
                None => note(
                    Tone::Success,
                    language::text(cx, "settings.remote.web.serving").replace(
                        "{}",
                        &format!("http://127.0.0.1:{}/{}/", web.port, web.prefix),
                    ),
                ),
            }),
            _ => None,
        };
        let toggle = switch(
            "remote-web",
            on == Some(true),
            cx.listener(|_, on: &bool, _, cx| {
                remote::set_web(*on, cx);
                cx.notify();
            }),
        )
        .disabled(on.is_none());
        let rows = v_flex()
            .child(
                setting(
                    language::text(cx, "settings.remote.web.switch"),
                    Some(language::text(cx, "settings.remote.web.switch_hint").into()),
                    toggle,
                )
                .when(on.is_none(), |row| row.opacity(0.6)),
            )
            .children(status.map(|line| div().pb_2().child(line)));
        let Some(serving) = web.filter(|web| web.on && web.error.is_none()) else {
            return Some(rows);
        };
        let command = format!(
            "tailscale serve --bg http://127.0.0.1:{}/{}",
            serving.port, serving.prefix
        );
        let copied = language::text(cx, "session.view.copied");
        let copy = command.clone();
        Some(
            rows.child(stacked(
                language::text(cx, "settings.remote.web.command"),
                None,
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        ui::well_box()
                            .id("remote-web-command")
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .text_color(ui::fg())
                            .child(command),
                    )
                    .child(
                        ActionButton::new("remote-copy-web-command")
                            .xsmall()
                            .secondary()
                            .icon(Icon::new(IconName::Copy))
                            .label(language::text(cx, "settings.remote.web.copy"))
                            .on_click(move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                window.push_notification(Notification::success(copied.clone()), cx);
                            }),
                    ),
            )),
        )
    }

    pub(super) fn remote_devices_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Smartphone,
            language::text(cx, "settings.remote.devices.section"),
        );
        let Some(state) = remote::get(cx) else {
            return section;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let rows: Vec<Stateful<Div>> = state
            .devices()
            .iter()
            .enumerate()
            .map(|(ix, device)| {
                let key = device.key.clone();
                let short: String = device.key.chars().take(12).collect();
                let added = gentle_core::sessions::relative_time(
                    now_ms,
                    device.added as i64 * 1000,
                    &|key| language::text(cx, key),
                );
                let added = language::text(cx, "settings.remote.devices.added")
                    .replace("{added}", &added)
                    .replace("{key}", &short);
                list_row(("remote-device", ix))
                    .py_1p5()
                    .child(
                        Icon::new(IconName::Smartphone)
                            .small()
                            .text_color(ui::muted()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .text_color(ui::fg())
                                    .child(device.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(ui::faint())
                                    .child(added),
                            ),
                    )
                    .child(
                        ActionButton::new(("remote-revoke", ix))
                            .xsmall()
                            .secondary()
                            .icon(Icon::new(IconName::Unlink))
                            .label(language::text(cx, "settings.remote.devices.revoke"))
                            .tooltip(language::text(cx, "settings.remote.devices.revoke_tip"))
                            .on_click(move |_, _, cx| remote::revoke(&key, cx)),
                    )
            })
            .collect();
        let empty = rows.is_empty();
        section
            .children(
                state
                    .devices_error()
                    .map(|error| div().pb_2().child(note(Tone::Danger, error.to_string()))),
            )
            .when(empty, |section| {
                section.child(
                    div()
                        .py_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.remote.devices.none")),
                )
            })
            .child(v_flex().gap_0p5().children(rows))
    }
}

impl SettingsView {
    /// Add the machine typed in Add a machine: pair with it from its link,
    /// or reach it at its server's address.
    fn add_machine(&mut self, cx: &mut Context<Self>) {
        let text = self.remote.machine_add.read(cx).value().to_string();
        let device = self.remote.machine_device.read(cx).value().to_string();
        remote::add_machine(&text, &device, cx);
        cx.notify();
    }

    /// Rename the machine being renamed to what was typed; an empty name is
    /// refused and the field stays.
    fn apply_machine_name(&mut self, cx: &mut Context<Self>) {
        let Some(fingerprint) = self.remote.renaming.clone() else {
            return;
        };
        let name = self.remote.machine_name.read(cx).value().to_string();
        self.remote.name_refused = remote::rename_machine(&fingerprint, &name, cx).err();
        if self.remote.name_refused.is_none() {
            self.remote.renaming = None;
        }
        cx.notify();
    }

    pub(super) fn remote_machines_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Monitor,
            language::text(cx, "settings.remote.machines.section"),
            language::text(cx, "settings.remote.machines.hint"),
        );
        let Some(state) = remote::get(cx) else {
            return section;
        };
        let machines: Vec<Listed> = state
            .machines()
            .iter()
            .map(|machine| {
                let sessions = machine
                    .sessions
                    .iter()
                    .map(|info| (info.id.clone(), info.title.clone(), machine.status(info)))
                    .collect();
                let open_error = machine.open_error.clone();
                let host = HostPart {
                    offer: machine.host_offer(),
                    is_host: state.host() == Some(machine.saved.fingerprint.as_str()),
                };
                (
                    machine.saved.clone(),
                    machine.state.clone(),
                    sessions,
                    open_error,
                    host,
                )
            })
            .collect();
        let adding = state.adding_machine();
        // While the other machine's owner confirms this computer.
        let confirming = state.confirming().map(|code| {
            note(
                Tone::Info,
                language::text(cx, "settings.remote.machines.confirming").replace("{}", code),
            )
        });
        // The last add's outcome, under the field.
        let outcome = state
            .add_machine_error()
            .map(|error| note(Tone::Danger, error.to_string()))
            .or_else(|| {
                state
                    .added_machine()
                    .map(|added| note(Tone::Success, added.to_string()))
            });
        let list_error = state.machines_error().map(str::to_string);
        let items: Vec<Div> = machines
            .iter()
            .enumerate()
            .map(|(ix, listed)| self.machine_item(ix, listed, cx))
            .collect();
        // This computer's name there matters only when pairing.
        let pairing = matches!(
            NewMachine::parse(&self.remote.machine_add.read(cx).value()),
            Ok(NewMachine::PairingLink)
        );
        let add = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        ui::field()
                            .flex_1()
                            .min_w_0()
                            .child(Icon::new(IconName::Plus).small().text_color(ui::faint()))
                            .child(
                                Input::new(&self.remote.machine_add)
                                    .appearance(false)
                                    .small(),
                            ),
                    )
                    .child(
                        ActionButton::new("remote-add-machine")
                            .primary()
                            .label(language::text(cx, "settings.remote.machines.add"))
                            .loading(adding)
                            .disabled(adding)
                            .on_click(cx.listener(|this, _, _, cx| this.add_machine(cx))),
                    ),
            )
            .when(pairing, |add| {
                add.child(
                    h_flex()
                        .gap_3()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(cx, "settings.remote.machines.device")),
                        )
                        .child(
                            div().flex_1().min_w(rems(180. / 16.)).child(field(
                                Input::new(&self.remote.machine_device)
                                    .appearance(false)
                                    .small(),
                                false,
                            )),
                        ),
                )
            })
            .children(confirming)
            .children(outcome);
        section
            .children(list_error.map(|error| div().pb_2().child(note(Tone::Danger, error))))
            .children(items)
            .child(stacked(
                language::text(cx, "settings.remote.machines.add_title"),
                Some(language::text(cx, "settings.remote.machines.add_hint").into()),
                add,
            ))
    }

    /// One machine: a tile, its name (or the field renaming it) and where it
    /// is, chips for whether it is the host and how its connection stands,
    /// Make host, Rename and Remove; then its sessions with Open, and New
    /// session. This machine shows how its server stands only: its sessions
    /// are under Workspaces in the sidebar, where new ones start too. A
    /// Windows machine says why it can't be the host.
    fn machine_item(&self, ix: usize, listed: &Listed, cx: &mut Context<Self>) -> Div {
        let (saved, connection, sessions, open_error, host) = listed;
        let (open_error, host) = (open_error.as_deref(), *host);
        let fingerprint = saved.fingerprint.clone();
        let renaming = self.remote.renaming.as_deref() == Some(fingerprint.as_str());
        let (label, color, reason) = match connection {
            remote::MachineState::Connecting => {
                ("settings.remote.machines.connecting", ui::muted(), None)
            }
            remote::MachineState::Connected => {
                ("settings.remote.machines.connected", ui::success(), None)
            }
            remote::MachineState::Unreachable(why) => (
                "settings.remote.machines.unreachable",
                ui::warning(),
                Some((Tone::Warning, why)),
            ),
            remote::MachineState::Refused(why) => (
                "settings.remote.machines.refused",
                ui::danger(),
                Some((Tone::Danger, why)),
            ),
        };
        let label = language::text(cx, label);
        let connected = matches!(connection, remote::MachineState::Connected);
        let make_host = (host.offer == HostOffer::Offered && !host.is_host).then(|| {
            let fingerprint = fingerprint.clone();
            ActionButton::new(("remote-make-host", ix))
                .xsmall()
                .secondary()
                .icon(Icon::new(IconName::Crown))
                .label(language::text(cx, "settings.remote.machines.make_host"))
                .tooltip(language::text(cx, "settings.remote.machines.make_host_tip"))
                .disabled(!connected)
                .on_click(move |_, window, cx| {
                    if let Err(why) = remote::make_host(&fingerprint, cx) {
                        window.push_notification(Notification::warning(why), cx);
                    }
                })
        });
        let windows = (host.offer == HostOffer::Windows).then(|| {
            note(
                Tone::Info,
                language::text(cx, "settings.remote.machines.host_windows"),
            )
        });
        let name: AnyElement = if renaming {
            v_flex()
                .gap_1()
                .child(field(
                    Input::new(&self.remote.machine_name)
                        .appearance(false)
                        .small(),
                    self.remote.name_refused.is_some(),
                ))
                .children(
                    self.remote
                        .name_refused
                        .map(|reason| div().text_xs().text_color(ui::danger()).child(reason)),
                )
                .into_any_element()
        } else {
            div()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(ui::fg())
                .child(saved.name.clone())
                .into_any_element()
        };
        let rename = {
            let (fingerprint, current) = (fingerprint.clone(), saved.name.clone());
            cx.listener(move |this, _, window, cx| {
                this.remote.renaming = Some(fingerprint.clone());
                this.remote.name_refused = None;
                this.remote.machine_name.update(cx, |state, cx| {
                    state.set_value(current.clone(), window, cx);
                    state.focus(window, cx);
                });
                cx.notify();
            })
        };
        let head = h_flex()
            .gap_3()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .size(rems(30. / 16.))
                    .rounded_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(ui::well())
                    .child(
                        Icon::new(if saved.is_this_machine() {
                            IconName::Monitor
                        } else {
                            IconName::Server
                        })
                        .small()
                        .text_color(ui::muted()),
                    ),
            )
            .child(
                v_flex().flex_1().min_w_0().gap_0p5().child(name).child(
                    div()
                        .truncate()
                        .text_color(ui::faint())
                        // An address in the code font; This machine's line is words.
                        .when(saved.is_this_machine(), |line| line.text_xs())
                        .when(!saved.is_this_machine(), |line| {
                            line.text_size(ui::code_rems(11.)).font_family(ui::mono())
                        })
                        .child(saved.address()),
                ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1p5()
                    .items_center()
                    .when(host.is_host, |row| {
                        row.child(ui::chip(
                            language::text(cx, "settings.remote.machines.host_chip"),
                            ui::accent(),
                        ))
                    })
                    .child(ui::chip(label, color))
                    .children(make_host)
                    // This machine is always there, under its own name.
                    .when(!saved.is_this_machine(), |row| {
                        row.child(
                            ActionButton::new(("remote-rename-machine", ix))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::Pencil))
                                .tooltip(language::text(cx, "settings.remote.machines.rename"))
                                .on_click(rename),
                        )
                        .child(
                            ActionButton::new(("remote-remove-machine", ix))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::Trash))
                                .tooltip(language::text(
                                    cx,
                                    if saved.is_server() {
                                        "settings.remote.machines.remove_server_tip"
                                    } else {
                                        "settings.remote.machines.remove_tip"
                                    },
                                ))
                                .on_click(move |_, _, cx| remote::remove_machine(&fingerprint, cx)),
                        )
                    }),
            );
        let reason = reason.map(|(tone, why)| note(tone, why.clone()));
        let sessions = (!saved.is_this_machine()).then(|| {
            let opening = remote::opening_session(&saved.fingerprint, cx);
            let browse = saved.fingerprint.clone();
            v_flex()
                .gap_0p5()
                .pl(rems(42. / 16.))
                .children(sessions.iter().enumerate().map(|(n, (id, title, status))| {
                    session_row((ix, n), saved, id, title, status.as_ref(), cx)
                }))
                .child(
                    h_flex().pt_1().child(
                        ActionButton::new(("remote-new-session", ix))
                            .xsmall()
                            .secondary()
                            .icon(Icon::new(IconName::Plus))
                            .label(language::text(cx, "settings.remote.machines.new_session"))
                            .loading(opening)
                            .disabled(opening)
                            .tooltip(language::text(
                                cx,
                                "settings.remote.machines.new_session_tip",
                            ))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                window.dispatch_action(
                                    Box::new(remote::BrowseMachine(browse.clone())),
                                    cx,
                                )
                            })),
                    ),
                )
                .children(
                    open_error.map(|why| div().pt_1().child(note(Tone::Danger, why.to_string()))),
                )
        });
        item()
            .child(head)
            .children(reason)
            .children(windows)
            .children(sessions)
    }
}

/// A saved machine, how its connection stands, its sessions, why the last
/// one it was asked to start didn't, and its part as the host.
type Listed = (
    remote::SavedMachine,
    remote::MachineState,
    Vec<(
        String,
        String,
        Option<gentle_core::remote_machines::SessionStatus>,
    )>,
    Option<String>,
    HostPart,
);

/// A machine's part as the host: whether its item offers Make host, and
/// whether it is the host.
#[derive(Clone, Copy)]
struct HostPart {
    offer: HostOffer,
    is_host: bool,
}

/// One of a machine's sessions: its title, what it does, and Open, which
/// never yields; it opens as a tab of the shown workspace.
fn session_row(
    ix: (usize, usize),
    machine: &remote::SavedMachine,
    id: &str,
    title: &str,
    status: Option<&gentle_core::remote_machines::SessionStatus>,
    cx: &App,
) -> Stateful<Div> {
    let at = remote::SessionRef {
        machine: machine.fingerprint.clone(),
        machine_name: machine.name.clone(),
        session: id.to_string(),
        title: title.to_string(),
    };
    list_row(SharedString::from(format!(
        "remote-session-{}-{}",
        ix.0, ix.1
    )))
    .items_center()
    .child(
        Icon::new(IconName::MessageSquare)
            .xsmall()
            .text_color(ui::muted()),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_xs()
            .text_color(ui::fg())
            .child(title.to_string()),
    )
    .children(status.map(|status| {
        let detail: SharedString = status.detail.clone().into();
        div()
            .id(SharedString::from(format!(
                "remote-session-status-{}-{}",
                ix.0, ix.1
            )))
            .flex_none()
            .text_xs()
            .text_color(remote::status_color(status.tone))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
            })
            .child(status.short.clone())
    }))
    .child(
        ActionButton::new(SharedString::from(format!(
            "remote-open-session-{}-{}",
            ix.0, ix.1
        )))
        .xsmall()
        .secondary()
        .flex_none()
        .icon(Icon::new(IconName::ExternalLink))
        .label(language::text(cx, "settings.remote.machines.open"))
        .tooltip(language::text(cx, "settings.remote.machines.open_tip"))
        .on_click(move |_, window, cx| {
            window.dispatch_action(Box::new(remote::OpenSession(at.clone())), cx)
        }),
    )
}

/// Something another device takes by scanning or pasting (a pairing link,
/// the tailnet address): its QR, what to do with it, the text in a well,
/// Copy, and an optional line under it.
fn shareable(
    id: &'static str,
    qr: std::rc::Rc<qr::Qr>,
    text: String,
    hint: String,
    copy: String,
    footnote: Option<String>,
    cx: &App,
) -> Div {
    let copied = language::text(cx, "session.view.copied");
    let copy_text = text.clone();
    h_flex()
        .gap_4()
        .flex_wrap()
        .items_start()
        .child(
            div()
                .flex_none()
                .p_2()
                .rounded_lg()
                .bg(ui::well())
                .child(qr::view(qr, rems(168. / 16.))),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w(rems(220. / 16.))
                .gap_2()
                .child(div().text_xs().text_color(ui::muted()).child(hint))
                .child(
                    ui::well_box()
                        .id(id)
                        .px_3()
                        .py_2()
                        .text_color(ui::fg())
                        .child(text),
                )
                .child(
                    h_flex().child(
                        ActionButton::new(SharedString::from(format!("{id}-copy")))
                            .xsmall()
                            .secondary()
                            .icon(Icon::new(IconName::Copy))
                            .label(copy)
                            .on_click(move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                                window.push_notification(Notification::success(copied.clone()), cx);
                            }),
                    ),
                )
                .children(footnote.map(|line| div().text_xs().text_color(ui::faint()).child(line))),
        )
}

/// A device asking to pair: its name, the code it shows, and Confirm or
/// Deny, which never yield.
fn pairing_request(request: &pi_rpc::remote::PairingRequest, cx: &App) -> Div {
    let (confirm, deny) = (request.key.clone(), request.key.clone());
    v_flex()
        .mb_3()
        .p_4()
        .gap_3()
        .rounded_lg()
        .bg(ui::accent().opacity(0.06))
        .border_1()
        .border_color(ui::accent().opacity(0.35))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(IconName::Smartphone)
                        .small()
                        .text_color(ui::accent()),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::fg())
                        .child(
                            language::text(cx, "settings.remote.pair.asks")
                                .replace("{}", &request.name),
                        ),
                ),
        )
        .child(
            div()
                .font_family(ui::mono())
                .text_size(ui::code_rems(26.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::fg())
                .child(request.code.clone()),
        )
        .child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.remote.pair.confirm_hint")),
        )
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    ActionButton::new("remote-deny-device")
                        .small()
                        .secondary()
                        .icon(Icon::new(IconName::X))
                        .label(language::text(cx, "settings.remote.pair.deny"))
                        .on_click(move |_, _, cx| remote::decide(&deny, false, cx)),
                )
                .child(
                    ActionButton::new("remote-confirm-device")
                        .small()
                        .primary()
                        .icon(Icon::new(IconName::Check))
                        .label(language::text(cx, "settings.remote.pair.confirm"))
                        .on_click(move |_, _, cx| remote::decide(&confirm, true, cx)),
                ),
        )
}
