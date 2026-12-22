//! `engram`: one of the five reads the app's Memory makes
//! (`pi_rpc::remote::relay::EngramRead`), asked of this machine's own Engram
//! for its owner, as the app asks its own: over HTTP at `ENGRAM_URL`, else
//! on loopback at `ENGRAM_PORT` (or Engram's 7437), with `ENGRAM_HTTP_TOKEN`
//! as a bearer token when set, straight there (never through a proxy the
//! environment names, which would get the token) and never following a
//! redirect. Only `GET`s of those five paths: nothing here writes. The
//! caller reads on a thread of its own: it blocks up to
//! [`wire::ENGRAM_TIMEOUT_MS`].

use std::time::Duration;

use pi_rpc::remote::relay::{self as wire, EngramAnswer, EngramRead};

/// The most of Engram's answer sent on: one exec stream's worth, which the
/// client's wait for an answer is made for.
const ANSWER_LIMIT: usize = wire::EXEC_OUTPUT_LIMIT;

/// The endpoint this machine's agents resolve Engram at, from the
/// environment they inherit: reported per session (`engramUrl`) so a
/// watching desktop probes the agent's true endpoint. Never with URL
/// credentials: the session list reaches every admitted client, owners
/// and tailnet non-owners alike, so any `user:pass@` userinfo in
/// `ENGRAM_URL` stays on this server (its own reads use [`base_url`]
/// unchanged) and only scheme, host, port and path are reported.
pub(crate) fn endpoint() -> String {
    without_userinfo(&base_url())
}

/// `url` with any userinfo (`user:pass@`) in its authority removed; the
/// scheme, host, port, path and query are kept. The authority ends at
/// the first `/`, `?` or `#`, so an `@` in the path is not userinfo. A
/// URL without `://`, or an authority without `@`, is unchanged.
fn without_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let Some(at) = authority.rfind('@') else {
        return url.to_string();
    };
    format!("{scheme}://{}{tail}", &authority[at + 1..])
}

/// Where this machine's Engram listens, from the server's environment.
fn base_url() -> String {
    if let Ok(url) = std::env::var("ENGRAM_URL")
        && !url.trim().is_empty()
    {
        return url.trim().trim_end_matches('/').to_string();
    }
    let port = std::env::var("ENGRAM_PORT")
        .ok()
        .filter(|p| p.parse::<u16>().is_ok())
        .unwrap_or_else(|| "7437".into());
    format!("http://127.0.0.1:{port}")
}

/// Ask this machine's Engram `read`: its status and body (`None` when the
/// body isn't JSON), or why it couldn't be asked.
pub fn read(read: &EngramRead) -> Result<EngramAnswer, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_millis(wire::ENGRAM_TIMEOUT_MS)))
        .build()
        .into();
    let url = base_url();
    let secure = url.starts_with("https://");
    let mut request = agent.get(format!("{url}{}", read.path()));
    if let Ok(token) = std::env::var("ENGRAM_HTTP_TOKEN")
        && !token.is_empty()
    {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.call().map_err(|error| why(&error, secure))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(ANSWER_LIMIT as u64)
        .read_to_string()
        .map_err(|error| match error {
            ureq::Error::BodyExceedsLimit(_) => format!(
                "Engram's answer is larger than {} MiB",
                ANSWER_LIMIT / (1024 * 1024)
            ),
            error => {
                eprintln!("engram read failed: {error}");
                "could not read Engram's answer".into()
            }
        })?;
    Ok(EngramAnswer {
        status,
        body: serde_json::from_str(&body).ok(),
    })
}

/// Why Engram couldn't be asked (over TLS when `secure`), for the client;
/// the cause itself goes to the server's log (not `ENGRAM_URL`'s text,
/// which may hold a password).
fn why(error: &ureq::Error, secure: bool) -> String {
    use std::io::ErrorKind;
    match error {
        ureq::Error::BadUri(_) => eprintln!("engram read failed: ENGRAM_URL is not a URL"),
        error => eprintln!("engram read failed: {error}"),
    }
    match error {
        ureq::Error::Io(error) if error.kind() == ErrorKind::ConnectionRefused => {
            "Engram is not running on this machine".into()
        }
        ureq::Error::Timeout(_) => format!(
            "Engram didn't answer in {} s",
            wire::ENGRAM_TIMEOUT_MS / 1000
        ),
        ureq::Error::BadUri(_) | ureq::Error::Http(_) | ureq::Error::HostNotFound => {
            "ENGRAM_URL on this machine is not an address Engram can be reached at".into()
        }
        ureq::Error::Tls(_) | ureq::Error::Pem(_) | ureq::Error::Rustls(_) => {
            "could not make a secure (TLS) connection to Engram on this machine".into()
        }
        // What isn't TLS where TLS was expected.
        ureq::Error::Io(error) if secure && error.kind() == ErrorKind::InvalidData => {
            "could not make a secure (TLS) connection to Engram on this machine".into()
        }
        _ => "could not reach Engram on this machine".into(),
    }
}

#[cfg(test)]
mod tests {
    /// Set in the copy of the test binary a test runs apart in, the only
    /// one that sets `ENGRAM_URL` (the environment is shared per process).
    const CHILD: &str = "GSS_TEST_ENGRAM_CHILD";

    /// The per-session reported endpoint broadcast in the session list
    /// carries no URL credentials: `ENGRAM_URL`'s userinfo stays on this
    /// server (its own reads still use it via `base_url`), while every
    /// client — owner or not — receives only scheme, host, port and path.
    #[test]
    fn reported_endpoint_carries_no_url_credentials() {
        const TEST: &str = "engram::tests::reported_endpoint_carries_no_url_credentials";
        if std::env::var_os(CHILD).is_some() {
            let reported = super::endpoint();
            assert_eq!(reported, "http://127.0.0.1:7437/base");
            assert!(!reported.contains('@'), "credentials must not be reported");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([TEST, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("ENGRAM_URL", "http://user:secret@127.0.0.1:7437/base")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Userinfo comes out of the authority only: host, port, path and
    /// query survive; an `@` past the authority is path text, not
    /// credentials; no authority, no change.
    #[test]
    fn without_userinfo_strips_only_the_authority() {
        use super::without_userinfo;
        for (url, expected) in [
            (
                "http://user:secret@127.0.0.1:7437/base",
                "http://127.0.0.1:7437/base",
            ),
            ("http://user@127.0.0.1:7437", "http://127.0.0.1:7437"),
            (
                "https://user:secret@[::1]:7437/x?q=1",
                "https://[::1]:7437/x?q=1",
            ),
            ("http://127.0.0.1:7437", "http://127.0.0.1:7437"),
            (
                "http://127.0.0.1:7437/@weird",
                "http://127.0.0.1:7437/@weird",
            ),
            ("not a url", "not a url"),
            ("", ""),
        ] {
            assert_eq!(without_userinfo(url), expected, "{url}");
        }
    }
}
