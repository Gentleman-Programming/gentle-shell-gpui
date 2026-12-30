//! Links to pages an agent serves: this app asks the owner's host for one
//! (`page_link`, over the connection it keeps to it, whether the host is this
//! computer or another), and gets the address that opens the page once and
//! within a minute, or why there is none.

use std::time::Duration;

use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::{App, Task};
use pi_rpc::remote::relay::{self as wire, PageAt};
use serde_json::Value;

use super::Remote;
use super::machines::{Machine, Machines, machine};
use crate::shared::language;

/// How long the host has to answer: it asks another machine for its page for
/// up to 30 s, and Tailscale for its addresses.
const LINK_WAIT: Duration = Duration::from_secs(60);

/// The host itself, as `replace` names it.
const HOST: &str = "this";

/// How the server's own text begins when the host shares no links, and what the
/// one says that found nothing to replace: neither has a name of its own. The
/// phone tells them so too (`crates/server/web/app.js`).
const LINKS_OFF: &str = "links aren't shared from this machine";
const REPLACE_GONE: &str = "leave --replace out";

/// A page of another machine, as a local link of one of its sessions says it.
#[derive(Clone, Debug)]
pub(crate) struct MachinePage {
    /// Its machine's key, and what the person calls it.
    pub machine: String,
    pub name: String,
    pub port: u16,
    /// Its query and fragment too.
    pub path: String,
}

impl MachinePage {
    /// Whether what `other` is on serves it too.
    pub(crate) fn beside(&self, other: &Self) -> bool {
        self.machine == other.machine && self.port == other.port
    }

    pub(crate) fn is(&self, other: &Self) -> bool {
        self.beside(other) && self.path == other.path
    }

    /// What it is called everywhere, as on the phone.
    pub(crate) fn called(&self) -> String {
        called(self.port, &self.name)
    }
}

fn called(port: u16, machine: &str) -> String {
    format!(":{port} · {machine}")
}

/// What `page`, one of [`NoLink::Full`]'s, is called.
pub(crate) fn open_page_called(page: &PageAt, cx: &App) -> String {
    let name = match &page.machine {
        Some(machine) => name_of(machine, cx),
        None => host_name(cx),
    };
    called(page.port, &name)
}

/// What the person calls the machine whose key is `key`: that, when it isn't
/// in this app's list.
fn name_of(key: &str, cx: &App) -> String {
    let mut machines = super::get(cx)
        .into_iter()
        .flat_map(|remote| remote.machines());
    let machine = machines.find(|machine| machine.saved.fingerprint == key);
    match machine {
        Some(machine) if machine.saved.is_this_machine() => {
            language::text(cx, "settings.remote.this_machine")
        }
        Some(machine) => machine.saved.name.clone(),
        None => key.to_string(),
    }
}

fn host_name(cx: &App) -> String {
    let host = super::get(cx).and_then(|remote| remote.host());
    host.map_or_else(String::new, |host| name_of(host, cx))
}

/// The address that opens a page, once: whoever has it opens it, so it is
/// never printed nor kept, only handed to what opens it.
pub(crate) struct PageUrl(String);

impl PageUrl {
    pub(crate) fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for PageUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PageUrl(…)")
    }
}

/// What came of asking for a link.
pub(crate) type Made = Result<PageUrl, NoLink>;

/// Why there is no link to a page.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoLink {
    /// No machine is the host.
    NoHost,
    /// The host isn't connected, or its connection ended before it answered.
    HostAway,
    /// The host makes no links for this app: its server is from before them,
    /// or this computer may not run programs there.
    NotOffered,
    /// The page's machine isn't in the host's list.
    Machine,
    /// Its machine was only added with a pairing link, which the host can't
    /// reach it by.
    Paired,
    OutOfReach,
    /// Its machine's server is too old to open its pages.
    TooOld,
    /// Its port is one of its machine's own services'.
    OwnPort,
    NoAnswer,
    Busy,
    /// The answer didn't come in time.
    Late,
    /// Every address has a page: which, the host's own with no machine. One
    /// of them, as `replace`, gives its address up.
    Full(Vec<PageAt>),
    /// Anything else, as the host says it.
    Refused(String),
}

impl NoLink {
    /// It in plain words, with what to do when there is something.
    pub(crate) fn text(&self, cx: &App) -> String {
        let key = match self {
            Self::NoHost => "remote.page_link.no_host",
            Self::HostAway => "remote.page_link.host_away",
            Self::NotOffered => "remote.page_link.not_offered",
            Self::Machine => "phone.ui.pages_reason_machine",
            Self::Paired => "phone.ui.pages_reason_paired",
            Self::OutOfReach => "phone.ui.pages_reason_out_of_reach",
            Self::TooOld => "phone.ui.pages_reason_too_old",
            Self::OwnPort => "phone.ui.pages_reason_own_port",
            Self::NoAnswer => "phone.ui.pages_reason_no_answer",
            Self::Busy => "phone.ui.pages_reason_busy",
            Self::Late => "remote.page_link.late",
            Self::Full(_) => "phone.ui.pages_full_title",
            Self::Refused(why) if why.starts_with(LINKS_OFF) => "phone.ui.pages_off_body",
            Self::Refused(why) if why.is_empty() => "remote.page_link.no_reason",
            Self::Refused(why) => return why.clone(),
        };
        language::text(cx, key).replace("{host}", &host_name(cx))
    }

    /// The page that was to give its address up has none any more, or the
    /// one asked for has its own.
    pub(crate) fn nothing_replaced(&self) -> bool {
        matches!(self, Self::Refused(why) if why.contains(REPLACE_GONE))
    }
}

/// What the host's answer to a `page_link` says.
pub(super) fn read(message: &Value) -> Made {
    if message["type"] == "page_link"
        && let Some(url) = message["url"].as_str()
    {
        return Ok(PageUrl(url.to_string()));
    }
    let pages = wire::parse_open_pages(message);
    if !pages.is_empty() {
        return Err(NoLink::Full(pages));
    }
    Err(match message["reason"].as_str() {
        Some("machine") => NoLink::Machine,
        Some("paired") => NoLink::Paired,
        Some("out-of-reach") => NoLink::OutOfReach,
        Some("too-old") => NoLink::TooOld,
        Some("own-port") => NoLink::OwnPort,
        Some("no-answer") => NoLink::NoAnswer,
        Some("busy") => NoLink::Busy,
        Some("late") => NoLink::Late,
        _ => NoLink::Refused(message["message"].as_str().unwrap_or_default().to_string()),
    })
}

/// Ask the owner's host for a link to `path` on what the machine whose key is
/// `machine` serves on `port`, in the place of the page at `replace` when
/// given, one of [`NoLink::Full`]'s.
pub(crate) fn page_link(
    machine: &str,
    port: u16,
    path: &str,
    replace: Option<&PageAt>,
    cx: &mut App,
) -> Task<Made> {
    let (host, id, answered) = match ask(machine, port, path, replace, cx) {
        Ok(asked) => asked,
        Err(no) => return Task::ready(Err(no)),
    };
    let deadline = cx.background_executor().timer(LINK_WAIT);
    cx.spawn(async move |cx| {
        // Closed unanswered, the connection ended.
        let answer = async { answered.recv().await.unwrap_or(Err(NoLink::HostAway)) };
        let late = async {
            deadline.await;
            Err(NoLink::Late)
        };
        let made = smol::future::or(answer, late).await;
        cx.update(|cx| {
            if let Some(host) = self::machine(&host, cx) {
                host.linking.remove(&id);
            }
        });
        made
    })
}

/// Send the host the request: the host's key, the request's id and where its
/// answer comes.
fn ask(
    machine: &str,
    port: u16,
    path: &str,
    replace: Option<&PageAt>,
    cx: &mut App,
) -> Result<(String, String, async_channel::Receiver<Made>), NoLink> {
    if !cx.has_global::<Remote>() {
        return Err(NoLink::NoHost);
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    let key = machines.host.clone().ok_or(NoLink::NoHost)?;
    let connection = machines.host_connection().ok_or(NoLink::HostAway)?;
    let named = named(machine, &key, machines)?;
    // Its port alone may be two machines' page.
    let replace = replace.map(|page| PageAt {
        machine: page.machine.clone().or(Some(HOST.into())),
        port: page.port,
    });
    machines.opens += 1;
    let id = format!("page-link-{}", machines.opens);
    connection
        .send(&wire::page_link(
            &id,
            named.as_deref(),
            port,
            path,
            replace.as_ref(),
        ))
        .map_err(|_| NoLink::HostAway)?;
    let (answer, answered) = async_channel::bounded(1);
    let host = self::machine(&key, cx).ok_or(NoLink::HostAway)?;
    // Whoever asked for those is gone.
    host.linking.retain(|_, waiting| !waiting.is_closed());
    host.linking.insert(id.clone(), answer);
    Ok((key, id, answered))
}

/// The key the list of the host, whose own is `host`, has for the machine
/// this app knows by `machine`; none for the host itself, by any address it
/// is known to be the same by. This computer is there by another address of
/// its own, or isn't: its name here would be the host's own there.
/// [`NoLink::NotOffered`] when the host makes no links for this app.
fn named(machine: &str, host: &str, machines: &Machines) -> Result<Option<String>, NoLink> {
    let known = |key: &str| {
        let mut list = machines.list.iter();
        list.find(|machine| machine.saved.fingerprint == key)
    };
    let same = |a: &Machine, b: &Machine| {
        (a.is_this_computer() && b.is_this_computer())
            || (a.instance.is_some() && a.instance == b.instance)
    };
    let host = known(host).ok_or(NoLink::HostAway)?;
    if !host.links_machines {
        return Err(NoLink::NotOffered);
    }
    if known(machine).is_some_and(|machine| same(machine, host)) {
        return Ok(None);
    }
    if machine != THIS_MACHINE {
        return Ok(Some(machine.to_string()));
    }
    let list = machines.list.iter();
    let listed = list.filter(|it| it.is_this_computer() && !it.saved.is_this_machine());
    // The host can't reach it by a pairing link's.
    let listed = listed.min_by_key(|it| !it.saved.is_server());
    let listed = listed.ok_or(NoLink::Machine)?;
    Ok(Some(listed.saved.fingerprint.clone()))
}
