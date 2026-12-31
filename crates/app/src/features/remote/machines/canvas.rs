//! Request a private gateway link from the configured host.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CanvasLinkError {
    NoHost,
    UnknownMachine,
    Unsupported,
    Disconnected,
    Refused,
    MachineRefused,
    MachineMissing,
    PairedOnly,
    OutOfReach,
    TooOld,
    OwnPort,
    NoAnswer,
    NoPort,
    InvalidReply,
    HostChanged,
}

/// The receiver closes if the host disconnects or changes before answering.
pub(crate) fn canvas_link(
    target: &str,
    port: u16,
    path: &str,
    cx: &mut App,
) -> Result<async_channel::Receiver<Result<String, CanvasLinkError>>, CanvasLinkError> {
    if !cx.has_global::<Remote>() {
        return Err(CanvasLinkError::NoHost);
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    let host = machines.host.clone().ok_or(CanvasLinkError::NoHost)?;
    if target.is_empty()
        || target == "this"
        || target == remote_machines::THIS_MACHINE
        || !machines.list.iter().any(|m| m.saved.fingerprint == target)
    {
        return Err(CanvasLinkError::UnknownMachine);
    }
    let connection = machines
        .host_connection()
        .ok_or(CanvasLinkError::Disconnected)?;
    let host_machine = machines
        .list
        .iter_mut()
        .find(|m| m.saved.fingerprint == host)
        .ok_or(CanvasLinkError::NoHost)?;
    let other = target != host;
    if other && !host_machine.links_machines {
        return Err(CanvasLinkError::Unsupported);
    }
    machines.opens += 1;
    let id = format!("canvas-{}", machines.opens);
    connection
        .send(&wire::page_link(
            &id,
            other.then_some(target),
            port,
            path,
            None,
        ))
        .map_err(|_| CanvasLinkError::Disconnected)?;
    let (sender, receiver) = async_channel::bounded(1);
    host_machine
        .canvas_links
        .insert(id.clone(), (target.to_owned(), sender));
    // As with agent requests, a connected but silent host must release the waiter.
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(90))
            .await;
        cx.update(|cx| {
            if cx.has_global::<Remote>()
                && let Some(machine) = cx
                    .global_mut::<Remote>()
                    .machines
                    .list
                    .iter_mut()
                    .find(|machine| machine.saved.fingerprint == host)
            {
                machine.canvas_links.remove(&id);
            }
        });
    })
    .detach();
    Ok(receiver)
}

pub(super) fn receive(fingerprint: &str, message: &Value, cx: &mut App) -> bool {
    if !matches!(message["type"].as_str(), Some("page_link" | "error")) {
        return false;
    }
    let Some(id) = message["id"].as_str() else {
        return false;
    };
    if !cx.has_global::<Remote>() {
        return false;
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    let Some(host_machine) = machines
        .list
        .iter_mut()
        .find(|m| m.saved.fingerprint == fingerprint)
    else {
        return false;
    };
    let Some((target, sender)) = host_machine.canvas_links.remove(id) else {
        return false;
    };
    let valid_target = machines.list.iter().any(|m| m.saved.fingerprint == target);
    let result = if machines.host.as_deref() != Some(fingerprint) || !valid_target {
        Err(CanvasLinkError::HostChanged)
    } else if message["type"] == "error" {
        Err(match message["reason"].as_str() {
            None => CanvasLinkError::Refused,
            Some("machine") => CanvasLinkError::MachineMissing,
            Some("paired") => CanvasLinkError::PairedOnly,
            Some("out-of-reach") => CanvasLinkError::OutOfReach,
            Some("too-old") => CanvasLinkError::TooOld,
            Some("own-port") => CanvasLinkError::OwnPort,
            Some("no-answer") => CanvasLinkError::NoAnswer,
            Some("no-port") => CanvasLinkError::NoPort,
            Some(_) => CanvasLinkError::MachineRefused,
        })
    } else {
        message["url"]
            .as_str()
            .filter(|url| gentle_core::web::canvas_gateway_origin(url).is_some())
            .map(str::to_owned)
            .ok_or(CanvasLinkError::InvalidReply)
    };
    let _ = sender.try_send(result);
    true
}
