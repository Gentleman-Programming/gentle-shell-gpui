//! Recognize the private, background root proxy created by the manual setup.

use serde_json::Value;

/// Return the browser URL, never the upstream target. `target` must come from
/// the current phone listener, and status from a successful local CLI probe.
/// A result describes configuration, not reachability from a phone.
pub fn verified_https_url(status: &str, target: &str) -> Option<String> {
    let status: Value = serde_json::from_str(status).ok()?;
    let config = status.as_object()?;
    if config.keys().any(|key| {
        !matches!(
            key.as_str(),
            "TCP" | "Web" | "AllowFunnel" | "Foreground" | "Services"
        )
    }) {
        return None;
    }
    // Named services have their own TCP/Web tables. This probe selects only
    // the node's top-level route; valid service entries are not candidates.
    if let Some(services) = config.get("Services") {
        services.as_object()?;
    }
    // The daemon can merge foreground configurations into its effective config.
    if let Some(foreground) = config.get("Foreground")
        && !foreground.as_object()?.is_empty()
    {
        return None;
    }
    let web = config.get("Web")?.as_object()?;
    let mut matching = web.iter().filter(|(_, server)| {
        server.pointer("/Handlers/~1/Proxy").and_then(Value::as_str) == Some(target)
    });
    let (host_port, server) = matching.next()?;
    if matching.next().is_some() || server.get("Handlers")?.as_object()?.len() != 1 {
        return None;
    }
    let handler = server.pointer("/Handlers/~1")?.as_object()?;
    if handler.len() != 1 {
        return None;
    }
    let (host, port) = host_port.rsplit_once(':')?;
    let number = port.parse::<u16>().ok()?;
    if number == 0 || port != number.to_string() || !valid_host(host) {
        return None;
    }
    let tcp = config.get("TCP")?.get(port)?.as_object()?;
    if tcp.len() != 1 || tcp.get("HTTPS")?.as_bool() != Some(true) {
        return None;
    }
    // Empty maps are omitted by the documented Go ServeConfig JSON encoding.
    if let Some(funnel) = config.get("AllowFunnel") {
        let funnel = funnel.as_object()?;
        if funnel.values().any(|value| !value.is_boolean())
            || funnel.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case(host_port) && value.as_bool() == Some(true)
            })
        {
            return None;
        }
    }
    Some(if number == 443 {
        format!("https://{host}/")
    } else {
        format!("https://{host_port}/")
    })
}

fn valid_host(host: &str) -> bool {
    let Some(name) = host.strip_suffix(".ts.net") else {
        return false;
    };
    name.contains('.')
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}
