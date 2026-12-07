//! Remote access → Who's connected: for each machine this computer reaches
//! (this one included), a tree of everything connected to its
//! `gentle-shell-server` right now, grouped by how it got there (on that
//! machine, SSH, Tailscale, a paired device), with the sessions each one
//! follows. The servers say it (`clients`), and say it again as it changes.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::remote::relay::{ClientInfo, SessionInfo, Via};

use super::SettingsView;
use super::layout::{item, section_described};
use crate::features::remote;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The ways in, in the order they show.
const WAYS: [Via; 4] = [Via::Here, Via::Ssh, Via::Tailnet, Via::Paired];

/// How long the rails' stubs reach towards a node.
const STUB: f32 = 14.;

/// How far down a node's first line of text sits its middle.
const STUB_DROP: f32 = 9.;

/// A machine as the section draws it, copied out of the remote state.
struct Shown {
    /// Its key fingerprint: what a revealed address is kept under.
    key: String,
    name: String,
    clients: Option<Vec<ClientInfo>>,
    sessions: Vec<SessionInfo>,
}

struct Way {
    icon: IconName,
    color: Hsla,
    label: &'static str,
    unnamed: &'static str,
}

fn way(via: Via) -> Way {
    match via {
        Via::Here => Way {
            icon: IconName::Monitor,
            color: ui::accent(),
            label: "settings.remote.connections.via.here",
            unnamed: "settings.remote.connections.unnamed.here",
        },
        Via::Ssh => Way {
            icon: IconName::KeyRound,
            color: ui::info(),
            label: "settings.remote.connections.via.ssh",
            unnamed: "settings.remote.connections.unnamed.ssh",
        },
        Via::Tailnet => Way {
            icon: IconName::Globe,
            color: ui::teal(),
            label: "settings.remote.connections.via.tailnet",
            unnamed: "settings.remote.connections.unnamed.tailnet",
        },
        Via::Paired => Way {
            icon: IconName::Smartphone,
            color: ui::purple(),
            label: "settings.remote.connections.via.paired",
            unnamed: "settings.remote.connections.unnamed.paired",
        },
    }
}

/// A line off the trunk, then `node`: the line meets the node's first line
/// of text, whatever follows it.
fn branch(node: impl IntoElement) -> Div {
    h_flex()
        .items_start()
        .child(
            div()
                .flex_none()
                .mt(px(STUB_DROP))
                .w(px(STUB))
                .h(px(1.))
                .bg(ui::border()),
        )
        .child(div().flex_1().min_w_0().pl_2().child(node))
}

/// A trunk: its children hang off a line on its left.
fn trunk() -> Div {
    v_flex()
        .ml(px(14.))
        .gap_2()
        .border_l_1()
        .border_color(ui::border())
        .py_1()
}

impl SettingsView {
    pub(super) fn remote_connections_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Route,
            language::text(cx, "settings.remote.connections.section"),
            language::text(cx, "settings.remote.connections.description"),
        );
        let Some(state) = remote::get(cx) else {
            return section;
        };
        let hide = self.remote.hide_addresses;
        let (icon, label, tip) = if hide {
            (
                IconName::Eye,
                "settings.remote.connections.show",
                "settings.remote.connections.show_tip",
            )
        } else {
            (
                IconName::EyeOff,
                "settings.remote.connections.hide",
                "settings.remote.connections.hide_tip",
            )
        };
        let toggle = h_flex().justify_end().child(
            ActionButton::new("remote-hide-addresses")
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .label(language::text(cx, label))
                .tooltip(language::text(cx, tip))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.remote.hide_addresses = !this.remote.hide_addresses;
                    this.remote.revealed.clear();
                    cx.notify();
                })),
        );
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let machines: Vec<Shown> = state
            .machines()
            .iter()
            .filter(|machine| machine.state == remote::MachineState::Connected)
            .map(|machine| Shown {
                key: machine.saved.fingerprint.clone(),
                name: machine.saved.name.clone(),
                clients: machine.clients.clone(),
                sessions: machine.sessions.clone(),
            })
            .collect();
        let trees: Vec<AnyElement> = machines
            .iter()
            .map(|machine| match &machine.clients {
                Some(clients) => self
                    .machine_tree(machine, clients, now_ms, hide, cx)
                    .into_any_element(),
                None => item()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(
                        language::text(cx, "settings.remote.connections.unsupported")
                            .replace("{machine}", &machine.name),
                    )
                    .into_any_element(),
            })
            .collect();
        if trees.is_empty() {
            return section.child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.remote.connections.none")),
            );
        }
        section.child(toggle).children(trees)
    }
}

impl SettingsView {
    /// One machine's server and what hangs off it.
    fn machine_tree(
        &self,
        machine: &Shown,
        clients: &[ClientInfo],
        now_ms: i64,
        hide: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let count = if clients.len() == 1 {
            language::text(cx, "settings.remote.connections.count_one")
        } else {
            language::text(cx, "settings.remote.connections.count")
                .replace("{n}", &clients.len().to_string())
        };
        let server = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .size(px(24.))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(ui::accent().opacity(0.14))
                    .child(Icon::new(IconName::Server).small().text_color(ui::accent())),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(ui::fg())
                            .child(machine.name.clone()),
                    )
                    .child(
                        div().truncate().text_xs().text_color(ui::muted()).child(
                            language::text(cx, "settings.remote.connections.server")
                                .replace("{count}", &count),
                        ),
                    ),
            );
        let mut groups = Vec::new();
        for via in WAYS {
            let members: Vec<&ClientInfo> = clients.iter().filter(|c| c.via == via).collect();
            if members.is_empty() {
                continue;
            }
            let way = way(via);
            let head = h_flex()
                .gap_1p5()
                .items_center()
                .child(Icon::new(way.icon).xsmall().text_color(way.color))
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, way.label).to_uppercase()),
                );
            let nodes: Vec<Div> = members
                .into_iter()
                .map(|client| branch(self.client_node(machine, client, &way, now_ms, hide, cx)))
                .collect();
            groups.push(branch(
                v_flex().gap_2().child(head).child(trunk().children(nodes)),
            ));
        }
        v_flex()
            .gap_1()
            .child(server)
            .child(trunk().children(groups))
    }

    /// One client: what it is called, and where from, since when and what it
    /// follows.
    fn client_node(
        &self,
        machine: &Shown,
        client: &ClientInfo,
        way: &Way,
        now_ms: i64,
        hide: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = client
            .name
            .clone()
            .unwrap_or_else(|| language::text(cx, way.unnamed));
        let since = gentle_core::sessions::relative_time(now_ms, client.since as i64, &|key| {
            language::text(cx, key)
        });
        // Hidden, an address shows itself while clicked open, and hides again
        // on the next click.
        let address = client.address.as_ref().map(|address| {
            let key = format!("{}/{}", machine.key, client.id);
            if !hide {
                return div().child(address.clone()).into_any_element();
            }
            let open = self.remote.revealed.contains(&key);
            let text = if open {
                address.clone()
            } else {
                gentle_core::remote_machines::hide_addresses(address)
            };
            div()
                .id(SharedString::from(format!("remote-address-{key}")))
                .cursor_pointer()
                .text_color(ui::muted())
                .hover(|style| style.text_color(ui::fg()))
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.remote.revealed.remove(&key) {
                        this.remote.revealed.insert(key.clone());
                    }
                    cx.notify();
                }))
                .into_any_element()
        });
        let sessions = &machine.sessions;
        let mut details: Vec<String> = Vec::new();
        details.push(
            language::text(cx, "settings.remote.connections.since").replace("{time}", &since),
        );
        details.push(if client.sessions.is_empty() {
            language::text(cx, "settings.remote.connections.idle")
        } else {
            let titles: Vec<&str> = client
                .sessions
                .iter()
                .map(|id| {
                    sessions
                        .iter()
                        .find(|session| &session.id == id)
                        .map_or(id.as_str(), |session| session.title.as_str())
                })
                .collect();
            language::text(cx, "settings.remote.connections.following")
                .replace("{sessions}", &titles.join(", "))
        });
        v_flex()
            .min_w_0()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(way.color))
                    .child(div().truncate().text_sm().text_color(ui::fg()).child(name))
                    .when(client.you, |row| {
                        row.child(ui::chip(
                            language::text(cx, "settings.remote.connections.you"),
                            ui::accent(),
                        ))
                    }),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .pl(px(15.))
                    .text_xs()
                    .text_color(ui::faint())
                    .when_some(address, |row, address| {
                        row.child(address).child("\u{a0}·\u{a0}")
                    })
                    .child(details.join(" · ")),
            )
    }
}
