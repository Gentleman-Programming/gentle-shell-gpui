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

/// How long the host has to answer: it asks another machine for its page for
/// up to 30 s, and Tailscale for its addresses.
const LINK_WAIT: Duration = Duration::from_secs(60);

/// The host itself, as `replace` names it.
const HOST: &str = "this";

/// The address that opens a page, once: whoever has it opens it, so it is
/// never printed nor kept, only handed to what opens it.
pub(crate) struct PageUrl(String);

impl PageUrl {
    #[cfg_attr(not(test), expect(dead_code, reason = "no screen opens one yet"))]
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
#[cfg_attr(not(test), expect(dead_code, reason = "no screen asks for one yet"))]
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
