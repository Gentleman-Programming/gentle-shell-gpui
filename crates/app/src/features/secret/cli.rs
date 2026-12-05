//! Running one `gentle-secret` request: read it (from argv or stdin, so long
//! commands stay out of argv), check it, wait for the app's answer and print
//! it. Every failure is a JSON `{"error"}` on stdout, like the answers.

use std::io::{Read as _, Write as _};

use gentle_core::secret::{Request, error, wipe, wipe_answer};
use serde_json::Value;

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
/// error; a cancelled or rejected dialog is an answer, 0).
pub fn run(args: Vec<String>) -> i32 {
    let mut answer = answer(&args).unwrap_or_else(|e| e);
    let failed = answer.get("error").is_some();
    let mut line = answer.to_string();
    line.push('\n');
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(line.as_bytes()).and_then(|_| out.flush());
    wipe_answer(&mut answer);
    wipe(line);
    i32::from(failed)
}

fn answer(args: &[String]) -> Result<Value, Value> {
    let text = match parse_args(args).map_err(|e| error("bad_request", e))? {
        Source::Arg(text) => text,
        Source::Stdin => {
            let mut text = String::new();
            std::io::stdin()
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
    instance::secret(&checked?).map_err(|message| error("no_app", message))
}

#[cfg(test)]
mod tests {
    use super::{Source, parse_args};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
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
}
