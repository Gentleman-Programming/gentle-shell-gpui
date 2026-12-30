//! URLs the app can show in its in-app browser. The auto-open path only
//! follows loopback servers printed by a dev command; the explicit
//! `gentle-open` tool and `/web` accept any http(s) URL.

use std::net::Ipv4Addr;

/// The first `http(s)` URL in `text`, trimmed of the punctuation logs add.
pub fn http_url(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut best: Option<(usize, &'static str)> = None;
    for scheme in ["http://", "https://"] {
        if let Some(at) = lower.find(scheme)
            && best.is_none_or(|(best_at, _)| at < best_at)
        {
            best = Some((at, scheme));
        }
    }
    let (at, scheme) = best?;
    let rest = &text[at..];
    let end = rest
        .char_indices()
        .find(|(_, c)| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '"' | '\'' | '`' | '<' | '>' | '(' | ')' | '{' | '}' | ',' | ';'
                )
        })
        .map(|(index, _)| index)
        .unwrap_or(rest.len());
    let mut url = rest[..end]
        .trim_end_matches(['.', ',', ':', ';', '!', '?'])
        .to_string();
    // A log may wrap the URL in brackets (`[http://localhost:3000]`), but an
    // IPv6 host keeps its own closing bracket (`http://[::1]`).
    if url.ends_with(']') {
        let authority = url.get(scheme.len()..).unwrap_or_default();
        if !authority.starts_with('[') || authority.matches(']').count() > 1 {
            url.pop();
        }
    }
    let authority = url.get(scheme.len()..)?;
    let host = authority.split(['/', '?', '#']).next()?;
    if host.is_empty() || host.contains('@') {
        return None;
    }
    Some(url)
}

/// The first local development URL (`localhost`, `127.0.0.1` or `[::1]`) in
/// `text`. Only these are opened automatically; an arbitrary URL needs the
/// explicit tool.
pub fn loopback_url(text: &str) -> Option<String> {
    let url = http_url(text)?;
    let scheme_len = if url
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        8
    } else {
        7
    };
    let authority = url.get(scheme_len..)?;
    let hostport = authority.split(['/', '?', '#']).next()?;
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
    // A placeholder (`localhost:${PORT}`, `:PORT`) is no address to open.
    .then(|| loadable_url(&url).map(|_| url))
    .flatten()
}

/// A URL that reaches the very device it is opened on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalAddress {
    /// A page of the machine it was written on: its port there (80 when it
    /// names none) and its path, query and fragment.
    Page { port: u16, path: String },
    /// One that has no page to open from another device: why, and which it
    /// is (`scheme://host[:port]`, never its user or password).
    Closed { why: Closed, address: String },
}

/// Why a [`LocalAddress`] has no page to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// It carries a user or a password.
    User,
    Https,
    /// Its host isn't `localhost`, `127.0.0.1`, `[::1]` or `0.0.0.0`.
    Host,
}

/// The local address `url` is, as a browser reads it (`127.1` is
/// `127.0.0.1`); `None` for any other, or none. The rules of the phone's
/// `localAddress` (`crates/server/web/links.js`): the same links open on both.
pub fn local_address(url: &str) -> Option<LocalAddress> {
    let url = url::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    // Whether it reaches the device itself, and whether as a page does.
    let (local, page) = match url.host()? {
        url::Host::Domain(name) => {
            let name = name.strip_suffix('.').unwrap_or(name);
            let under = name.strip_suffix(".localhost");
            let page = name == "localhost";
            (page || under.is_some_and(|name| !name.is_empty()), page)
        }
        url::Host::Ipv4(ip) => {
            let page = ip == Ipv4Addr::LOCALHOST || ip.is_unspecified();
            (page || ip.is_loopback(), page)
        }
        url::Host::Ipv6(ip) => {
            let mapped = ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback());
            let local = ip.is_loopback() || ip.is_unspecified() || mapped;
            (local, ip.is_loopback())
        }
    };
    if !local {
        return None;
    }
    let user = !url.username().is_empty() || url.password().is_some_and(|it| !it.is_empty());
    let why = match (user, url.scheme()) {
        (true, _) => Closed::User,
        (_, "https") => Closed::Https,
        _ if !page => Closed::Host,
        _ => {
            let port = url.port_or_known_default()?;
            let mut path = url.path().to_string();
            for (mark, part) in [('?', url.query()), ('#', url.fragment())] {
                if let Some(part) = part.filter(|part| !part.is_empty()) {
                    path.push(mark);
                    path.push_str(part);
                }
            }
            return Some(LocalAddress::Page { port, path });
        }
    };
    let address = url.origin().ascii_serialization();
    Some(LocalAddress::Closed { why, address })
}

/// `path` (with its query and fragment) on the server of the web page `url`,
/// and nothing else of it; `None` when `url` isn't a page's.
pub fn on_its_server(url: &str, path: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let page = url.join(path).ok()?;
    let same = matches!(url.scheme(), "http" | "https") && url.origin() == page.origin();
    same.then(|| page.into())
}

/// Whether two URLs show the same page, so one browser card serves both: the
/// same scheme, host and port (any letter case) and the same path, query and
/// fragment, a trailing `/` aside.
pub fn same_page(a: &str, b: &str) -> bool {
    page_key(a) == page_key(b)
}

/// What two URLs of the [`same_page`] have in common.
pub fn page_key(url: &str) -> (String, &str) {
    let url = url.trim().trim_end_matches('/');
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(at);
    (
        format!(
            "{}://{}",
            scheme.to_ascii_lowercase(),
            host.to_ascii_lowercase()
        ),
        tail,
    )
}

/// `url` as a web view can load it: parsed and written back by the URL
/// standard (spaces and non-ASCII percent-encoded, the host punycoded), or
/// `None` when it isn't an absolute URL (empty, a bare word, a host or port
/// no parser accepts). WebKit aborts the app on a URL it can't parse (wry
/// unwraps the `NSURL`), so nothing reaches a web view without this.
pub fn loadable_url(url: &str) -> Option<String> {
    url::Url::parse(url).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::{
        Closed, LocalAddress, http_url, loadable_url, local_address, loopback_url, on_its_server,
        same_page,
    };

    // The cases of `crates/server/web/tests/links.test.mjs`.
    #[test]
    fn a_page_of_a_local_address_is_its_port_and_its_path_query_and_fragment() {
        for (url, port, path) in [
            ("http://localhost:5173", 5173, "/"),
            ("http://localhost", 80, "/"),
            (
                "http://127.0.0.1:8000/docs?a=1&b=%20#top",
                8000,
                "/docs?a=1&b=%20#top",
            ),
            ("http://[::1]:3000/x", 3000, "/x"),
            ("http://0.0.0.0:4000/", 4000, "/"),
            // As a browser reads them, not as they are written.
            ("HTTP://LocalHost:80/A b", 80, "/A%20b"),
            ("http://localhost.:5173/", 5173, "/"),
            ("http://127.1:5173/", 5173, "/"),
            ("http://2130706433:5173/", 5173, "/"),
            ("http:///localhost:5173/ñ", 5173, "/%C3%B1"),
            ("http://local\thost:5173/a/../b", 5173, "/b"),
            ("http://localhost:5173/a?#", 5173, "/a"),
        ] {
            let page = LocalAddress::Page {
                port,
                path: path.into(),
            };
            assert_eq!(local_address(url), Some(page), "{url}");
        }
    }

    #[test]
    fn the_other_addresses_of_the_device_itself_say_why_they_dont_open() {
        for (url, why, address) in [
            (
                "https://localhost:5173/a",
                Closed::Https,
                "https://localhost:5173",
            ),
            ("https://127.0.0.1", Closed::Https, "https://127.0.0.1"),
            (
                "http://app.localhost:3000/a",
                Closed::Host,
                "http://app.localhost:3000",
            ),
            (
                "http://127.0.0.2:3000",
                Closed::Host,
                "http://127.0.0.2:3000",
            ),
            ("http://[::]:8000/", Closed::Host, "http://[::]:8000"),
            (
                "http://[::ffff:127.0.0.1]:8000/",
                Closed::Host,
                "http://[::ffff:7f00:1]:8000",
            ),
            (
                "http://me:secret@localhost:3000/",
                Closed::User,
                "http://localhost:3000",
            ),
            (
                "http://example.com@127.0.0.1:3000/",
                Closed::User,
                "http://127.0.0.1:3000",
            ),
        ] {
            let closed = LocalAddress::Closed {
                why,
                address: address.into(),
            };
            assert_eq!(local_address(url), Some(closed), "{url}");
        }
    }

    #[test]
    fn any_other_address_isnt_local() {
        for url in [
            "https://example.com",
            "http://localhost.example.com:5173",
            "http://localhost@example.com/",
            "http://example.com/?u=http://localhost:5173",
            "http://192.168.1.4:5173",
            "http://studio:5173",
            "https://studio.tail.ts.net",
            "http://128.0.0.1",
            "http://notlocalhost",
            "mailto:me@localhost",
            "ftp://localhost",
            "localhost:5173",
            "http://localhost:${PORT}",
            "http://localhost:PORT",
            "http://localhost:70000",
            "http://",
            "",
        ] {
            assert_eq!(local_address(url), None, "{url}");
        }
    }

    #[test]
    fn a_path_on_a_pages_server_keeps_nothing_else_of_it() {
        let once = "https://h.ts.net:8444/__gentle/open?code=secret";
        for (path, page) in [
            ("/", "https://h.ts.net:8444/"),
            ("/docs?a=1#b", "https://h.ts.net:8444/docs?a=1#b"),
        ] {
            assert_eq!(on_its_server(once, path).as_deref(), Some(page));
        }
        assert_eq!(on_its_server(once, "//elsewhere/"), None);
        for url in ["", "garbage", "file:///tmp/a", "http://localhost:$"] {
            assert_eq!(on_its_server(url, "/"), None, "{url}");
        }
    }

    #[test]
    fn a_web_view_only_gets_urls_it_can_parse() {
        // Valid pages load as they are.
        for url in [
            "about:blank",
            "about:blank#x",
            "http://localhost:5173/",
            "http://127.0.0.1:59156/fGw3aH90/",
            "http://[::1]:4000/",
            "https://example.com/docs?q=1#top",
            "gentleui://localhost/page",
            "http://gentleui.localhost/page",
            // Scheme rules belong to whoever opens the page, not here.
            "javascript:alert(1)",
        ] {
            assert_eq!(loadable_url(url).as_deref(), Some(url), "{url}");
        }
        // What the URL standard fixes up is sent fixed up: spaces and
        // non-ASCII percent-encoded, the host punycoded and lowercased.
        for (url, loaded) in [
            ("https://example.com/a b", "https://example.com/a%20b"),
            (
                "https://example.com/ñandú",
                "https://example.com/%C3%B1and%C3%BA",
            ),
            ("https://exämple.com/", "https://xn--exmple-cua.com/"),
            ("HTTP://LocalHost:3000", "http://localhost:3000/"),
            (" http://localhost:3000/ ", "http://localhost:3000/"),
        ] {
            assert_eq!(loadable_url(url).as_deref(), Some(loaded), "{url}");
        }
        // WebKit can't parse these (wry would abort the app).
        for url in [
            "",
            "   ",
            "garbage",
            "https://",
            "http://exa mple.com/",
            "http://foo|bar.com/",
            "http://[::1",
            // A tool printing a template literal, `http://localhost:${PORT}`,
            // as `loopback_url` picks it out.
            "http://localhost:$",
            "http://localhost:3000│",
        ] {
            assert_eq!(loadable_url(url), None, "{url:?}");
        }
    }

    #[test]
    fn one_page_whatever_the_trailing_slash_or_host_case() {
        let canvas = "http://127.0.0.1:59156/fGw3aH90/";
        assert!(same_page(canvas, "http://127.0.0.1:59156/fGw3aH90"));
        assert!(same_page("HTTP://LocalHost:3000/", "http://localhost:3000"));
        assert!(same_page(
            "http://localhost:3000/a?b=1",
            "http://localhost:3000/a?b=1"
        ));
        // Another token, port, path or query is another page.
        assert!(!same_page(canvas, "http://127.0.0.1:59156/other/"));
        assert!(!same_page(canvas, "http://127.0.0.1:59157/fGw3aH90/"));
        assert!(!same_page(
            "http://localhost:3000/a",
            "http://localhost:3000/A"
        ));
        assert!(!same_page(
            "http://localhost:3000/a?b=1",
            "http://localhost:3000/a?b=2"
        ));
        assert!(!same_page(
            "http://localhost:3000/",
            "https://localhost:3000/"
        ));
    }

    #[test]
    fn finds_a_dev_server_url_in_log_lines() {
        assert_eq!(
            loopback_url("  ➜  Local:   http://localhost:5173/  ").as_deref(),
            Some("http://localhost:5173/")
        );
        assert_eq!(
            loopback_url("\u{1b}[32mhttp://127.0.0.1:3000\u{1b}[0m").as_deref(),
            Some("http://127.0.0.1:3000")
        );
        assert_eq!(
            loopback_url("ready on (http://localhost:8080)").as_deref(),
            Some("http://localhost:8080")
        );
    }

    #[test]
    fn keeps_paths_and_query_strings() {
        assert_eq!(
            loopback_url("http://127.0.0.1:3000/app?tab=1,").as_deref(),
            Some("http://127.0.0.1:3000/app?tab=1")
        );
        assert_eq!(
            loopback_url("https://[::1]:8443/login").as_deref(),
            Some("https://[::1]:8443/login")
        );
    }

    #[test]
    fn takes_the_first_url_of_the_output() {
        assert_eq!(
            loopback_url("local http://localhost:3000 network http://localhost:4000").as_deref(),
            Some("http://localhost:3000")
        );
    }

    #[test]
    fn only_loopback_hosts_open_automatically() {
        assert_eq!(
            http_url("https://example.com/app").as_deref(),
            Some("https://example.com/app")
        );
        assert_eq!(loopback_url("https://example.com/app"), None);
        assert_eq!(loopback_url("http://localhost.evil.com"), None);
        assert_eq!(loopback_url("http://user@localhost:3000"), None);
        assert_eq!(loopback_url("localhost:3000"), None);
        assert_eq!(loopback_url("http://"), None);
    }

    #[test]
    fn placeholders_in_output_open_no_page() {
        // A template literal or a README the agent printed is not a server.
        for text in [
            "listening on `http://localhost:${PORT}`",
            "open http://localhost:PORT",
            "http://127.0.0.1:%d",
        ] {
            assert_eq!(loopback_url(text), None, "{text}");
        }
        assert_eq!(
            loopback_url("ready on http://localhost:3000"),
            Some("http://localhost:3000".into())
        );
    }

    #[test]
    fn accepts_a_bare_loopback_host() {
        assert_eq!(
            loopback_url("http://localhost").as_deref(),
            Some("http://localhost")
        );
        assert_eq!(
            loopback_url("http://[::1]/").as_deref(),
            Some("http://[::1]/")
        );
    }
}
