//! Running one `gentle-secret` request: read it (from argv or stdin, so long
//! commands stay out of argv), check it, wait for the app's answer and print
//! it. Every failure is a JSON `{"error"}` on stdout, like the answers.

use std::io::{Read, Write};

use gentle_core::secret::{Request, answer_line, error, wipe, wipe_answer, wipe_bytes};
use pi_rpc::remote::relay::{SERVER_ENDPOINT_ENV, SERVER_SECRET_ENV};
use serde_json::Value;

use super::server;
use crate::platform::instance;

const USAGE: &str = "usage: gentle-secret --json '<request>' (or --json - to read it from stdin)";

/// Where the request is.
#[derive(Debug, PartialEq)]
enum Source {
    Arg(String),
    Stdin,
}

fn parse_args(args: &[String]) -> Result<Source, String> {
    match args {
        [flag, json] if flag == "--json" && json == "-" => Ok(Source::Stdin),
        [flag, json] if flag == "--json" => Ok(Source::Arg(json.clone())),
        _ => Err(USAGE.into()),
    }
}

/// `gentle-shell-gpui --secret --json <request>`: the exit code (1 for an
/// error; a cancelled or rejected dialog is an answer, 0). Under an agent a
/// `gentle-shell-server` started, its server takes the request; else the
/// app the agent belongs to.
pub fn run(args: Vec<String>) -> i32 {
    let chosen = server::server(
        std::env::var_os(SERVER_SECRET_ENV),
        std::env::var_os(SERVER_ENDPOINT_ENV),
    );
    run_with(
        &args,
        std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        |request| match &chosen {
            None => instance::secret(request),
            Some(Ok(at)) => server::ask(at, request),
            Some(Err(refused)) => Err(refused.clone()),
        },
    )
}

/// [`run`] with its stdin, stdout and the app (`ask`: the checked request
/// to its answer, or the `{"error"}` to print) passed in.
fn run_with(
    args: &[String],
    stdin: impl Read,
    out: &mut impl Write,
    ask: impl FnOnce(&Value) -> Result<Value, Value>,
) -> i32 {
    let mut answer = answer(args, stdin, ask).unwrap_or_else(|e| e);
    let failed = answer.get("error").is_some();
    // Serialized once into a buffer sized up front, so no reallocation
    // leaves a copy of the value behind.
    let line = answer_line(&answer);
    let _ = out.write_all(&line).and_then(|_| out.flush());
    wipe_answer(&mut answer);
    wipe_bytes(line);
    i32::from(failed)
}

fn answer(
    args: &[String],
    mut stdin: impl Read,
    ask: impl FnOnce(&Value) -> Result<Value, Value>,
) -> Result<Value, Value> {
    let text = match parse_args(args).map_err(|e| error("bad_request", e))? {
        Source::Arg(text) => text,
        Source::Stdin => {
            let mut text = String::new();
            stdin
                .read_to_string(&mut text)
                .map_err(|e| error("bad_request", format!("can't read stdin: {e}")))?;
            text
        }
    };
    let checked = Request::parse(&text)
        .map_err(|e| error("bad_request", e))
        .and_then(|_| {
            serde_json::from_str::<Value>(&text).map_err(|e| error("bad_request", e.to_string()))
        });
    wipe(text);
    ask(&checked?)
}

#[cfg(test)]
mod tests {
    use gentle_core::secret::{answered, cancelled, confirmed, error};
    use serde_json::{Value, json};

    use super::{Source, parse_args, run_with};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    const ASK: &str = r#"{"op":"ask","title":"Secret requested"}"#;

    /// Run with `args` and `stdin`, the app answering `app`: the exit code,
    /// the printed line, and the request the app got (None when it got
    /// none).
    fn run(list: &[&str], stdin: &str, app: Result<Value, Value>) -> (i32, String, Option<Value>) {
        let mut out = Vec::new();
        let mut asked = None;
        let code = run_with(&args(list), stdin.as_bytes(), &mut out, |request| {
            asked = Some(request.clone());
            app
        });
        (code, String::from_utf8(out).unwrap(), asked)
    }

    #[test]
    fn the_request_comes_from_json_or_stdin() {
        assert_eq!(
            parse_args(&args(&["--json", r#"{"op":"capabilities"}"#])),
            Ok(Source::Arg(r#"{"op":"capabilities"}"#.into()))
        );
        assert_eq!(parse_args(&args(&["--json", "-"])), Ok(Source::Stdin));
        for bad in [
            &[][..],
            &["--json"][..],
            &["{}"][..],
            &["--json", "{}", "extra"][..],
            &["--yaml", "{}"][..],
        ] {
            assert_eq!(parse_args(&args(bad)), Err(super::USAGE.into()), "{bad:?}");
        }
    }

    /// R3-002: an answer is printed as one line and exits 0, whether it is
    /// a value, a cancel or a rejection; an error answer exits 1.
    #[test]
    fn answers_exit_zero_and_errors_exit_one() {
        for (app, code) in [
            (Ok(answered("canary", true)), 0),
            (Ok(cancelled()), 0),
            (Ok(confirmed(false)), 0),
            (Ok(error("busy", "a secret dialog is already open")), 1),
            (
                Err(error("no_app", "the Gentle Shell app isn't running")),
                1,
            ),
            (
                Err(error("closed", "the app closed before the user answered")),
                1,
            ),
        ] {
            let expected = format!("{}\n", app.clone().unwrap_or_else(|e| e));
            let (exit, printed, asked) = run(&["--json", ASK], "", app);
            assert_eq!((exit, printed), (code, expected));
            assert_eq!(asked, Some(serde_json::from_str::<Value>(ASK).unwrap()));
        }
    }

    /// Bad arguments or a request that isn't one print `bad_request` on
    /// stdout, exit 1, and never reach the app.
    #[test]
    fn a_bad_request_never_reaches_the_app() {
        for (list, stdin) in [
            (&[][..], ""),
            (&["--json"][..], ""),
            (&["--json", "{}", "extra"][..], ""),
            (&["--json", "not json"][..], ""),
            (&["--json", r#"{"op":"eval"}"#][..], ""),
            (&["--json", r#"{"op":"ask","title":"a\u202eb"}"#][..], ""),
            (&["--json", "-"][..], "not json"),
        ] {
            let (exit, printed, asked) = run(list, stdin, Ok(cancelled()));
            assert_eq!(exit, 1, "{list:?}");
            assert!(asked.is_none(), "{list:?} reached the app");
            let printed: Value = serde_json::from_str(&printed).unwrap();
            assert_eq!(printed["error"]["kind"], "bad_request", "{list:?}");
        }
        let (_, printed, _) = run(&["--yaml", "{}"], "", Ok(cancelled()));
        assert_eq!(
            serde_json::from_str::<Value>(&printed).unwrap(),
            error("bad_request", super::USAGE)
        );
    }

    /// `--json -` reads the request from stdin, so long commands stay out of
    /// argv.
    #[test]
    fn the_request_can_come_from_stdin() {
        let request = json!({"op": "confirm", "title": "Run", "question": "Run it?",
            "rows": [{"label": "Command", "value": "x".repeat(4000), "block": true}]});
        let (exit, printed, asked) =
            run(&["--json", "-"], &request.to_string(), Ok(confirmed(true)));
        assert_eq!(exit, 0);
        assert_eq!(printed, "{\"ok\":{\"approved\":true}}\n");
        assert_eq!(asked, Some(request));
    }
}
