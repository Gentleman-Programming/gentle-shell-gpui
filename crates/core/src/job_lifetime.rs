//! Whether a background job ends on its own (tests, builds) or stays up by
//! design (a server, a watcher, a followed log). An unknown command counts as
//! one that ends: the app must not say something finished when it did not.

use std::collections::HashMap;

use serde_json::Value;

use crate::gentle_state::job_from_details;

/// Whether the shell `command` keeps running until something stops it.
pub fn stays_up(command: &str) -> bool {
    let pipelines = pipelines(lex(command));
    // A backgrounded server holds the job open only while the shell waits on it.
    let mut pending = false;
    for (index, pipeline) in pipelines.iter().enumerate() {
        let first = pipeline.stages.first().map(|stage| strip_keywords(stage));
        let program = first.and_then(|words| words.first()).map(String::as_str);
        let up = pipeline_stays_up(&pipelines, index);
        if pipeline.background {
            pending |= up;
        } else if matches!(program, Some("kill" | "pkill")) {
            pending = false;
        } else if up || (pending && program == Some("wait")) {
            return true;
        }
    }
    false
}

/// What each background job's command says about it, by job id. The app and
/// the server feed it the same events.
#[derive(Debug, Default)]
pub struct JobLifetimes {
    /// Calls that started a job and have not ended, by tool call id.
    calls: HashMap<String, bool>,
    jobs: HashMap<String, bool>,
}

impl JobLifetimes {
    /// A `tool_execution_start` event.
    pub fn started(&mut self, event: &Value) {
        self.call(&event["toolCallId"], &event["toolName"], &event["args"]);
    }

    /// A `tool_execution_end` event.
    pub fn ended(&mut self, event: &Value) {
        self.result(
            &event["toolCallId"],
            &event["toolName"],
            &event["result"]["details"],
            true,
        );
    }

    /// Pi's `messages`, in order.
    pub fn history(&mut self, messages: &[Value]) {
        for message in messages {
            match message["role"].as_str() {
                Some("assistant") => {
                    for part in message["content"].as_array().into_iter().flatten() {
                        if part["type"] == "toolCall" {
                            self.call(&part["id"], &part["name"], &part["arguments"]);
                        }
                    }
                }
                Some("toolResult") => self.result(
                    &message["toolCallId"],
                    &message["toolName"],
                    &message["details"],
                    false,
                ),
                _ => {}
            }
        }
    }

    /// Whether job `id` stays up; a job with no known command is read by its
    /// `label`, which older records set to the command.
    pub fn stays_up(&self, id: &str, label: &str) -> bool {
        self.jobs
            .get(id)
            .copied()
            .unwrap_or_else(|| stays_up(label))
    }

    pub fn clear(&mut self) {
        self.calls.clear();
        self.jobs.clear();
    }

    fn call(&mut self, call: &Value, tool: &Value, args: &Value) {
        if starts_job(tool)
            && let (Some(call), Some(command)) = (call.as_str(), args["command"].as_str())
        {
            self.calls.insert(call.to_string(), stays_up(command));
        }
    }

    fn result(&mut self, call: &Value, tool: &Value, details: &Value, live: bool) {
        let known = call.as_str().and_then(|call| self.calls.remove(call));
        let Some(job) = job_from_details(details) else {
            return;
        };
        match known {
            Some(stays_up) => {
                self.jobs.insert(job.id, stays_up);
            }
            // The id belongs to a command that was not seen. History can start
            // after a call already known, so it forgets nothing.
            None if live && starts_job(tool) => {
                self.jobs.remove(&job.id);
            }
            None => {}
        }
    }
}

fn starts_job(tool: &Value) -> bool {
    matches!(tool.as_str(), Some("bash_background" | "monitor"))
}

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    And,
    Or,
    Next,
    Pipe,
    Background,
    Open,
    Close,
}

/// Just enough of the shell's words and separators; redirections are dropped.
fn lex(command: &str) -> Vec<Token> {
    let mut chars = command.chars().peekable();
    let mut tokens = Vec::new();
    let mut word: Option<String> = None;
    // The next word is a redirection's target, or a heredoc's delimiter.
    let mut skip = false;
    let mut heredoc = false;
    let mut pending_heredocs: Vec<String> = Vec::new();
    macro_rules! flush {
        () => {
            if let Some(word) = word.take() {
                let target = std::mem::take(&mut skip);
                if std::mem::take(&mut heredoc) {
                    pending_heredocs.push(word);
                } else if !target {
                    tokens.push(Token::Word(word));
                }
            }
        };
    }
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(next) => word.get_or_insert_default().push(next),
            },
            '\'' => {
                let word = word.get_or_insert_default();
                word.extend(chars.by_ref().take_while(|c| *c != '\''));
            }
            '"' => {
                let word = word.get_or_insert_default();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('\n') | None => {}
                            Some(next) => word.push(next),
                        },
                        '$' if chars.peek() == Some(&'(') => substitution(&mut chars, word),
                        c => word.push(c),
                    }
                }
            }
            '`' => {
                let word = word.get_or_insert_default();
                word.push('`');
                for c in chars.by_ref() {
                    word.push(c);
                    if c == '`' {
                        break;
                    }
                }
            }
            '$' if chars.peek() == Some(&'(') => {
                substitution(&mut chars, word.get_or_insert_default());
            }
            '#' if word.is_none() => while chars.next_if(|c| *c != '\n').is_some() {},
            ' ' | '\t' | '\r' => flush!(),
            '\n' => {
                flush!();
                tokens.push(Token::Next);
                for delimiter in pending_heredocs.drain(..) {
                    loop {
                        let mut line = String::new();
                        let mut more = false;
                        for c in chars.by_ref() {
                            if c == '\n' {
                                more = true;
                                break;
                            }
                            line.push(c);
                        }
                        if !more || line.trim() == delimiter {
                            break;
                        }
                    }
                }
            }
            '>' | '<' => {
                // A leading file descriptor belongs to the redirection.
                if word
                    .as_ref()
                    .is_some_and(|word| word.chars().all(|c| c.is_ascii_digit()))
                {
                    word = None;
                }
                flush!();
                skip = true;
                if c == '<' && chars.next_if_eq(&'<').is_some() {
                    heredoc = chars.next_if_eq(&'<').is_none();
                    chars.next_if_eq(&'-');
                } else {
                    while chars.next_if(|c| matches!(c, '>' | '&' | '|')).is_some() {}
                }
            }
            '&' if chars.peek() == Some(&'>') => flush!(),
            '&' | '|' | ';' | '(' | ')' => {
                flush!();
                tokens.push(match c {
                    '&' if chars.next_if_eq(&'&').is_some() => Token::And,
                    '&' => Token::Background,
                    '|' if chars.next_if_eq(&'|').is_some() => Token::Or,
                    '|' => {
                        chars.next_if_eq(&'&');
                        Token::Pipe
                    }
                    ';' => Token::Next,
                    '(' => Token::Open,
                    _ => Token::Close,
                });
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    flush!();
    tokens
}

/// Keep a `$(...)` whole inside its word; the `$` is already read.
fn substitution(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, word: &mut String) {
    word.push('$');
    let mut depth = 0;
    let mut quote = None;
    for c in chars.by_ref() {
        word.push(c);
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            (None, _) => {}
        }
    }
}

struct Pipeline {
    stages: Vec<Vec<String>>,
    background: bool,
    /// The group it is in feeds a stage that closes the pipe early.
    cut: bool,
}

fn pipelines(tokens: Vec<Token>) -> Vec<Pipeline> {
    let mut pipelines: Vec<Pipeline> = Vec::new();
    let mut stages: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    // Where the current `a && b` list starts, and the lists around its group,
    // so a trailing `&` backgrounds all of it.
    let mut list = 0;
    let mut outer: Vec<usize> = Vec::new();
    // Where each open group starts, and the one a `)` just closed.
    let mut groups: Vec<usize> = Vec::new();
    let mut closed = 0;
    // The pipelines a `| (` feeds, until the group's first one is read.
    let mut feeding: Option<std::ops::Range<usize>> = None;
    for token in tokens.into_iter().chain([Token::Next]) {
        match token {
            Token::Word(word) => words.push(word),
            Token::Pipe => stages.push(std::mem::take(&mut words)),
            separator => {
                let feeds_group = separator == Token::Open && words.is_empty();
                if !words.is_empty() {
                    stages.push(std::mem::take(&mut words));
                }
                if !stages.is_empty() {
                    let first = strip_openers(&stages[0]).first().map(String::as_str);
                    if matches!(first, Some("{" | "while" | "until" | "for" | "if")) {
                        outer.push(list);
                        list = pipelines.len();
                    } else if matches!(first, Some("}" | "done" | "fi")) {
                        list = outer.pop().unwrap_or(list);
                    }
                    for word in &stages[0] {
                        match word.as_str() {
                            "{" | "while" | "until" | "for" | "if" => groups.push(pipelines.len()),
                            "}" | "done" | "fi" => closed = groups.pop().unwrap_or(0),
                            "do" | "then" | "else" | "!" => {}
                            _ => break,
                        }
                    }
                    // `(…) | head`, `{ …; } | head`, `while …; done | head`.
                    let after_group =
                        stages[0].is_empty() || matches!(first, Some("}" | "done" | "fi"));
                    let mut start = if after_group { closed } else { pipelines.len() };
                    if closes_pipe(&stages[1..]) {
                        for pipeline in pipelines.iter_mut().skip(start) {
                            pipeline.cut = true;
                        }
                    }
                    if let Some(fed) = feeding.take() {
                        // A group nested in this one feeds from there too.
                        start = fed.start;
                        if closes_pipe(&stages) {
                            for pipeline in &mut pipelines[fed] {
                                pipeline.cut = true;
                            }
                        }
                    }
                    pipelines.push(Pipeline {
                        stages: std::mem::take(&mut stages),
                        background: false,
                        cut: false,
                    });
                    if feeds_group {
                        feeding = Some(start..pipelines.len());
                    }
                }
                match separator {
                    Token::Background => {
                        for pipeline in pipelines.iter_mut().skip(list) {
                            pipeline.background = true;
                        }
                        list = pipelines.len();
                    }
                    Token::Next => list = pipelines.len(),
                    Token::Open => {
                        groups.push(pipelines.len());
                        outer.push(list);
                        list = pipelines.len();
                    }
                    Token::Close => {
                        closed = groups.pop().unwrap_or(0);
                        list = outer.pop().unwrap_or(list);
                    }
                    _ => {}
                }
            }
        }
    }
    pipelines
}

/// The words after `do`, `then` and `else`, keeping what opens a group.
fn strip_openers(words: &[String]) -> &[String] {
    let skipped = words
        .iter()
        .take_while(|word| matches!(word.as_str(), "do" | "then" | "else"))
        .count();
    &words[skipped..]
}

/// The words from the program on, without keywords and assignments.
fn strip_keywords(words: &[String]) -> &[String] {
    let skipped = words
        .iter()
        .take_while(|word| {
            matches!(
                word.as_str(),
                "do" | "then" | "else" | "elif" | "if" | "!" | "{" | "exec"
            ) || is_assignment(word)
        })
        .count();
    &words[skipped..]
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let name = name.strip_suffix('+').unwrap_or(name);
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// `head -n -5` leaves out the last lines, so it waits for them.
fn reads_to_the_end(head: &[String]) -> bool {
    head.iter().any(|word| {
        ["-n-", "-c-", "--lines=-", "--bytes=-"]
            .iter()
            .any(|flag| word.starts_with(flag))
    }) || head.windows(2).any(|pair| {
        matches!(pair[0].as_str(), "-n" | "-c" | "--lines" | "--bytes") && pair[1].starts_with('-')
    })
}

/// `head` and a first-match `grep` close the pipe, which ends the job.
fn closes_pipe(later: &[Vec<String>]) -> bool {
    later.iter().any(|stage| {
        let words = strip_keywords(stage);
        match words.first().map(|word| base_name(word)) {
            Some("head") => !reads_to_the_end(words),
            Some("grep") => words.iter().any(|word| {
                short_flag(word, &['m', 'q'])
                    || word == "--quiet"
                    || word.starts_with("--max-count")
            }),
            _ => false,
        }
    })
}

fn pipeline_stays_up(pipelines: &[Pipeline], index: usize) -> bool {
    let stages = &pipelines[index].stages;
    let Some((first, later)) = stages.split_first() else {
        return false;
    };
    if pipelines[index].cut {
        return false;
    }
    if endless_loop(pipelines, index) {
        return true;
    }
    // `entr` is fed through a pipe and waits for the next change.
    let watches = later.iter().any(|stage| {
        strip_keywords(stage)
            .first()
            .is_some_and(|program| base_name(program) == "entr")
    });
    !closes_pipe(later) && (watches || command_stays_up(strip_keywords(first)))
}

/// `while true` with nothing inside that leaves it.
fn endless_loop(pipelines: &[Pipeline], index: usize) -> bool {
    let first_words = |index: usize| strip_keywords(strip_openers(&pipelines[index].stages[0]));
    let head = strip_openers(&pipelines[index].stages[0]);
    if !matches!(
        (
            head.first().map(String::as_str),
            head.get(1).map(String::as_str)
        ),
        (Some("while"), Some("true" | ":"))
    ) {
        return false;
    }
    let mut depth = 0;
    for next in index + 1..pipelines.len() {
        match first_words(next).first().map(String::as_str) {
            Some("while" | "until" | "for") => depth += 1,
            Some("done") if depth == 0 => break,
            Some("done") => depth -= 1,
            Some("break" | "exit") => return false,
            _ => {}
        }
    }
    true
}

/// A short flag cluster such as `-qE` holding one of `letters`.
fn short_flag(word: &str, letters: &[char]) -> bool {
    word.strip_prefix('-')
        .is_some_and(|flags| !flags.starts_with('-') && flags.contains(letters))
}

fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// `words` past the leading flags, the ones in `valued` with their value.
fn after_flags<'a>(mut words: &'a [String], valued: &[&str]) -> &'a [String] {
    while let Some(word) = words.first() {
        if word == "--" {
            return &words[1..];
        }
        if !word.starts_with('-') || word.len() == 1 {
            break;
        }
        let skipped = if valued.contains(&word.as_str()) {
            2
        } else {
            1
        };
        words = &words[skipped.min(words.len())..];
    }
    words
}

/// The command a wrapper runs, when `words` starts with one.
fn unwrapped(words: &[String]) -> Option<&[String]> {
    let (program, rest) = words.split_first()?;
    let sub = rest.first().map(String::as_str);
    Some(match base_name(program) {
        "nohup" => rest,
        "env" => after_flags(rest, &["-u", "-C", "-S", "--unset", "--chdir"]),
        "sudo" => after_flags(rest, &["-u", "-g", "-h", "-p", "-C", "-r", "-t", "--user"]),
        "time" => after_flags(rest, &["-o", "-f"]),
        "stdbuf" => after_flags(rest, &["-i", "-o", "-e"]),
        "npx" | "bunx" => after_flags(rest, &["-p", "--package"]),
        "mise" if matches!(sub, Some("exec" | "x")) => {
            let end = rest.iter().position(|word| word == "--")?;
            &rest[end + 1..]
        }
        "uv" | "poetry" | "pipenv" if sub == Some("run") => after_flags(
            &rest[1..],
            &[
                "--with",
                "--python",
                "-p",
                "--env-file",
                "--directory",
                "--project",
                "--group",
                "--extra",
            ],
        ),
        "bundle" if sub == Some("exec") => &rest[1..],
        "pnpm" if matches!(sub, Some("exec" | "dlx")) => after_flags(&rest[1..], &["--package"]),
        _ => return None,
    })
}

fn command_stays_up(mut words: &[String]) -> bool {
    while let Some(inner) = unwrapped(words) {
        words = strip_keywords(inner);
    }
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let name = base_name(program);
    if matches!(name, "timeout" | "gh")
        || args.iter().any(|arg| arg == "--help" || arg == "--version")
    {
        return false;
    }
    if matches!(name, "bash" | "sh" | "zsh") {
        return shell_stays_up(args);
    }
    if takes_watch(program) {
        // Package managers hand the script what follows `--`.
        let forwards = matches!(name, "npm" | "pnpm" | "yarn" | "bun");
        let mut options = args.iter().take_while(|arg| forwards || *arg != "--");
        if options.any(|arg| arg == "--watch" || arg == "--watch=true") {
            return true;
        }
    }
    program_stays_up(name, args)
        || ((program.contains('/') || program.ends_with(".sh")) && server_script(name))
}

/// Whether `--watch` asks `program` to keep running: a project's own script,
/// or a tool known to have it. In `rg --watch` it is only text.
fn takes_watch(program: &str) -> bool {
    program.starts_with("./")
        || program == "@tailwindcss/cli"
        || base_name(program).starts_with("python3.")
        || matches!(
            base_name(program),
            "npm"
                | "pnpm"
                | "yarn"
                | "bun"
                | "node"
                | "deno"
                | "tsx"
                | "python"
                | "python3"
                | "tsc"
                | "vue-tsc"
                | "svelte-check"
                | "jest"
                | "vitest"
                | "mocha"
                | "ava"
                | "react-scripts"
                | "webpack"
                | "rollup"
                | "esbuild"
                | "vite"
                | "tsup"
                | "parcel"
                | "babel"
                | "swc"
                | "ng"
                | "nx"
                | "sass"
                | "postcss"
                | "tailwindcss"
                | "kubectl"
        )
}

fn shell_stays_up(args: &[String]) -> bool {
    let mut inline = false;
    for arg in args {
        if arg.starts_with('-') {
            inline |= short_flag(arg, &['c']);
        } else if inline {
            return stays_up(arg);
        } else {
            return server_script(base_name(arg));
        }
    }
    false
}

fn server_script(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem,
        "dev" | "serve" | "server" | "start-server" | "run-server" | "runserver" | "watch"
    )
}

/// A package script or task named for a server or watcher.
fn server_task(task: &str) -> bool {
    task.ends_with(":watch")
        || [
            "dev",
            "start",
            "serve",
            "watch",
            "preview",
            "storybook",
            "runserver",
        ]
        .iter()
        .any(|name| {
            task.strip_prefix(name)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '-']))
        })
}

fn program_stays_up(name: &str, args: &[String]) -> bool {
    let has = |wanted: &[&str]| args.iter().any(|arg| wanted.contains(&arg.as_str()));
    let flag = |letters: &[char]| args.iter().any(|arg| short_flag(arg, letters));
    // The first argument that is neither a flag nor a flag's value.
    let sub = |valued: &[&str]| after_flags(args, valued).first().map(String::as_str);
    let first = sub(&[]);
    match name {
        "python" | "python3" | "py" => python_stays_up(args),
        _ if name.starts_with("python3.") => python_stays_up(args),
        "manage.py" => matches!(first, Some("runserver" | "runserver_plus")),
        "django-admin" => matches!(first, Some("runserver" | "runserver_plus")),
        "uvicorn" | "gunicorn" | "hypercorn" | "daphne" | "puma" | "http-server"
        | "live-server" | "json-server" | "nodemon" | "redis-server" | "postgres" | "mongod"
        | "ngrok" | "watchexec" | "entr" => true,
        "flask" => sub(&["--app", "-A", "--env-file", "-e"]) == Some("run"),
        "rails" => matches!(first, Some("s" | "server")),
        "php" => has(&["-S"]) || (first.map(base_name) == Some("artisan") && has(&["serve"])),
        "artisan" | "symfony" => first == Some("serve"),
        "hugo" => matches!(first, Some("serve" | "server")),
        "jekyll" | "mkdocs" | "trunk" | "ng" => first == Some("serve"),
        "next" | "nuxt" | "astro" | "remix" | "wrangler" => {
            matches!(first, Some("dev" | "start" | "preview"))
        }
        "vite" => !has(&["build", "optimize"]),
        "webpack" => first == Some("serve"),
        "expo" | "react-scripts" => first == Some("start"),
        "gatsby" => matches!(first, Some("develop" | "serve")),
        "storybook" => first == Some("dev"),
        "caddy" => first == Some("run"),
        "cloudflared" => has(&["tunnel"]),
        "ollama" => first == Some("serve"),
        "celery" => has(&["worker", "beat", "flower"]),
        "docker" if first == Some("compose") => {
            compose_stays_up(after_flags(args, &[]).get(1..).unwrap_or_default())
        }
        "docker" => first == Some("logs") && (flag(&['f']) || has(&["--follow"])),
        "docker-compose" => compose_stays_up(args),
        "kubectl" => {
            let command = sub(&["-n", "--namespace", "--context", "--kubeconfig"]);
            command == Some("port-forward")
                || (command == Some("logs") && (has(&["-f", "--follow"])))
        }
        "journalctl" => flag(&['f']) || has(&["--follow"]),
        "tail" => flag(&['f', 'F']) || has(&["--follow"]),
        "cargo" | "dotnet" => first == Some("watch"),
        "mvn" | "mvnw" => has(&["spring-boot:run"]),
        "gradle" | "gradlew" => args.iter().any(|arg| arg.ends_with("bootRun")),
        "mix" => first == Some("phx.server"),
        "sleep" => first == Some("infinity"),
        "tsc" => has(&["-w"]),
        "ssh" => flag(&['N']),
        "mise" if matches!(first, Some("run" | "r")) => after_flags(args, &[])
            .get(1)
            .is_some_and(|task| server_task(task)),
        "node" => first.is_some_and(|script| {
            let script = base_name(script);
            // `server.test.js` is a test of the server, not the server.
            script.matches('.').count() <= 1 && server_script(script)
        }),
        "npm" | "pnpm" | "yarn" | "bun" => package_stays_up(name, args),
        "make" | "just" | "task" => after_flags(args, &["-C", "-f", "-j", "--directory"])
            .iter()
            .find(|arg| !is_assignment(arg) && !arg.starts_with('-'))
            .is_some_and(|task| server_task(task)),
        _ => false,
    }
}

fn python_stays_up(args: &[String]) -> bool {
    let mut args = args;
    while let Some((arg, rest)) = args.split_first() {
        match arg.as_str() {
            "-c" => return false,
            "-m" => {
                return match rest.split_first() {
                    Some((module, rest)) if module == "http.server" => {
                        !rest.iter().any(|arg| arg == "-h")
                    }
                    Some((module, rest)) => {
                        let name = if module == "django" {
                            "django-admin"
                        } else {
                            module
                        };
                        program_stays_up(name, rest)
                    }
                    None => false,
                };
            }
            "-X" | "-W" => args = rest.get(1..).unwrap_or_default(),
            flag if flag.starts_with('-') => args = rest,
            script => {
                return base_name(script) == "manage.py"
                    && matches!(
                        rest.first().map(String::as_str),
                        Some("runserver" | "runserver_plus")
                    );
            }
        }
    }
    false
}

/// What follows `docker compose` or `docker-compose`.
fn compose_stays_up(args: &[String]) -> bool {
    let args = after_flags(
        args,
        &[
            "-f",
            "--file",
            "-p",
            "--project-name",
            "--profile",
            "--project-directory",
            "--env-file",
        ],
    );
    let Some((command, args)) = args.split_first() else {
        return false;
    };
    match command.as_str() {
        "up" => !args.iter().any(|arg| {
            short_flag(arg, &['d'])
                || matches!(
                    arg.split('=').next(),
                    Some("--detach" | "--wait" | "--abort-on-container-exit" | "--exit-code-from")
                )
        }),
        "logs" => args
            .iter()
            .any(|arg| short_flag(arg, &['f']) || arg == "--follow"),
        _ => false,
    }
}

fn package_stays_up(manager: &str, args: &[String]) -> bool {
    const VALUED: &[&str] = &[
        "--filter",
        "-F",
        "--prefix",
        "-C",
        "--dir",
        "--cwd",
        "-w",
        "--workspace",
    ];
    let args = after_flags(args, VALUED);
    match args.split_first() {
        Some((run, rest)) if run == "run" || run == "run-script" => after_flags(rest, VALUED)
            .first()
            .is_some_and(|task| server_task(task)),
        Some((task, _)) => server_task(task) || (manager != "npm" && command_stays_up(args)),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn servers_watchers_and_followers_stay_up() {
        let commands = [
            "python manage.py runserver",
            "python3 manage.py runserver_plus 0.0.0.0:8000",
            "cd app && uv run python manage.py runserver 0.0.0.0:8000",
            ".venv/bin/python -u manage.py runserver",
            "./manage.py runserver",
            "django-admin runserver",
            "python -m django runserver",
            "python -m http.server 8080",
            "python -m uvicorn app:app",
            "python -m flask --app x run",
            "uvicorn app:app --reload",
            "gunicorn app.wsgi",
            "hypercorn app:app",
            "daphne app.asgi:application",
            "flask --app hello run",
            "rails s",
            "bin/rails server -p 3000",
            "bundle exec puma",
            "php -S localhost:8000",
            "php artisan serve",
            "symfony serve",
            "hugo server -D",
            "bundle exec jekyll serve",
            "mkdocs serve",
            "trunk serve",
            "ng serve",
            "next dev",
            "npx --yes nuxt preview",
            "astro dev",
            "wrangler dev",
            "vite",
            "vite --port 3000",
            "./node_modules/.bin/vite preview",
            "webpack serve",
            "expo start",
            "react-scripts start",
            "gatsby develop",
            "storybook dev -p 6006",
            "http-server .",
            "live-server",
            "json-server db.json",
            "nodemon index.js",
            "redis-server",
            "postgres -D data",
            "mongod --dbpath data",
            "caddy run",
            "ngrok http 3000",
            "cloudflared tunnel run",
            "ollama serve",
            "celery -A proj worker -l info",
            "celery -A proj beat",
            "celery -A proj flower",
            "docker compose up",
            "docker compose -f dev.yml up --build",
            "docker-compose up",
            "docker logs -f web",
            "docker compose logs --follow web",
            "kubectl port-forward svc/web 8080:80",
            "kubectl -n prod logs -f deploy/web",
            "journalctl -fu nginx",
            "tail -f app.log",
            "tail -n 100 -F app.log",
            "cargo watch -x test",
            "dotnet watch run",
            "watchexec -e rs cargo test",
            "ls src/*.rs | entr cargo test",
            "entr -c make test",
            "mvn -q spring-boot:run",
            "./gradlew bootRun",
            "gradle :app:bootRun",
            "mix phx.server",
            "sleep infinity",
            "tsc -w",
            "tsc --noEmit --watch",
            "jest --watch",
            "ssh -N -L 8080:localhost:80 host",
            "npm run dev",
            "npm start",
            "pnpm dev",
            "pnpm --filter web dev",
            "pnpm -C app run start:local",
            "yarn serve",
            "yarn vite",
            "pnpm exec next dev",
            "bun run preview",
            "npm --prefix web run storybook",
            "npm run css:watch",
            "make dev",
            "make -C app runserver",
            "just watch",
            "task serve",
            "mise run dev",
            "mise r serve",
            "node server.js",
            "node --env-file=.env src/server.mjs",
            "./scripts/dev.sh",
            "bash start-server.sh",
            "sh ./run-server",
            "PORT=3000 npm run dev",
            "nohup env DEBUG=1 sudo -u web python manage.py runserver",
            "time stdbuf -oL tail -f log",
            "mise exec node@lts -- npm run dev",
            "poetry run flask run",
            "pipenv run python manage.py runserver",
            "exec vite",
            "bash -lc \"cd app && npm run dev\"",
            "sh -c 'python manage.py runserver'",
            "python manage.py runserver 2>&1 | tee server.log",
            "npm run dev &> dev.log",
            "npm run dev >&2",
            "npm run dev > out.log 2>&1",
            "python manage.py \\\nrunserver",
            "echo starting; npm run dev # then wait",
            "python manage.py runserver & wait",
            "npm run dev & npm run css:watch & wait",
            "(cd api && python manage.py runserver) & wait",
            "while true; do date; sleep 5; done",
            "while :; do ./check; sleep 1; done",
            "tail -f log | grep ERROR",
            "(tail -f log) | grep ERROR",
            "tail -f log | (grep ERROR)",
            "tail -f log | head -n -1",
            "tail -f log | (head --lines=-1)",
            "npm run dev & date | (head -n 1); wait",
            "(npm run dev); echo done | head -n 1",
            "npm test -- --watch",
            "npx vitest --watch",
            "python build.py --watch",
            "python3.12 build.py --watch",
            "./build --watch",
            "(pytest) | head -n 1; npm run dev",
            "if true; then npm run dev; fi",
            "docker compose up -d && docker compose logs -f",
        ];
        for command in commands {
            assert!(stays_up(command), "stays up: {command}");
        }
    }

    #[test]
    fn everything_else_ends_on_its_own() {
        let commands = [
            "",
            "python manage.py test",
            "python manage.py migrate",
            "pytest",
            "pytest tests/test_server.py -k runserver",
            "npm test",
            "npm run test:dev",
            "npm run build",
            "npm install",
            "cargo test",
            "cargo build --release",
            "vite build",
            "next build",
            "docker compose up -d && pytest",
            "docker compose up --detach",
            "docker compose up --wait",
            "docker compose up --abort-on-container-exit",
            "docker compose up --exit-code-from tests",
            "docker logs web",
            "kubectl logs deploy/web",
            "tail -n 50 app.log",
            "journalctl -u nginx",
            "jest --watch=false",
            "timeout 10 python manage.py runserver",
            "python manage.py runserver --help",
            "vite --version",
            "gh pr checks 12 --watch",
            "gh run watch",
            "until curl -s localhost:8000; do sleep 1; done",
            "while true; do curl -s localhost && break; sleep 1; done",
            "for i in 1 2 3; do pytest; done",
            "python manage.py runserver & sleep 3; pytest; kill $!",
            "npm run dev & sleep 3; npm test; pkill -f vite; wait",
            "npm run dev &",
            "nohup python manage.py runserver > log 2>&1 &",
            "(npm run dev) & sleep 1; npm test",
            "{ npm run dev; } & sleep 1; npm test",
            "while true; do date; done & sleep 1; pytest",
            "tail -f log | grep -q ready",
            "tail -f log | grep -m1 ready",
            "tail -f log | head -n 5",
            "(tail -f log) | head -n 5",
            "tail -f log | (head -n 5)",
            "tail -f log | (cat | (head -n 1))",
            "tail -f log | head -5",
            "(tail -f log) | (head -n 5)",
            "while true; do date; done | ((grep x | head -n 1); echo done)",
            "{ echo start; tail -f log; } | grep -q ready",
            "(while true; do date; done) | head -n 1",
            "while true; do date; done | head -n 1",
            "{ while true; do date; done; } | head -n 1",
            "rg -- --watch .",
            "rg -e --watch src",
            "jest -- --watch",
            "echo 'npm run dev'",
            "echo \"a; npm run dev\"",
            "git commit -m \"$(date); tail -f\"",
            "# npm run dev",
            "cat > run.sh <<'EOF'\nnpm run dev\nEOF\nchmod +x run.sh",
            "bash -c 'pytest'",
            "sh ./scripts/test.sh",
            "grep -rn runserver .",
            "node scripts/check.js",
            "node server.test.js",
            "mise run test",
            "make test",
            "uv run pytest",
            "ssh host uptime",
        ];
        for command in commands {
            assert!(!stays_up(command), "ends: {command}");
        }
    }

    fn start(call: &str, tool: &str, command: &str) -> Value {
        json!({"type": "tool_execution_start", "toolCallId": call, "toolName": tool,
            "args": {"command": command, "label": "job"}})
    }

    fn end(call: &str, tool: &str, id: Value) -> Value {
        json!({"type": "tool_execution_end", "toolCallId": call, "toolName": tool,
            "result": {"details": {"gentleJobs": {"jobId": id, "status": "running"}}}})
    }

    #[test]
    fn a_job_is_read_by_the_command_its_call_ran() {
        let mut lifetimes = JobLifetimes::default();
        lifetimes.started(&start("c1", "bash_background", "npm run dev"));
        lifetimes.ended(&end("c1", "bash_background", json!("job-1")));
        lifetimes.started(&start("c2", "monitor", "pytest"));
        lifetimes.ended(&end("c2", "monitor", json!(2)));
        assert!(lifetimes.stays_up("job-1", "neutral"));
        // The command decides, whatever the label says.
        assert!(!lifetimes.stays_up("2", "npm run dev"));
        // Unknown: the label may be the command.
        assert!(lifetimes.stays_up("job-9", "npm run dev"));
        assert!(!lifetimes.stays_up("job-9", "neutral"));
        lifetimes.clear();
        assert!(!lifetimes.stays_up("job-1", "neutral"));
    }

    #[test]
    fn only_job_starting_calls_count_and_a_failed_one_is_forgotten() {
        let mut lifetimes = JobLifetimes::default();
        lifetimes.started(&start("c1", "bash", "npm run dev"));
        lifetimes.ended(&end("c1", "bash", json!("job-1")));
        assert!(!lifetimes.stays_up("job-1", "neutral"));
        lifetimes.started(&start("c2", "bash_background", "npm run dev"));
        lifetimes
            .ended(&json!({"toolCallId": "c2", "toolName": "bash_background", "isError": true}));
        lifetimes.ended(&end("c2", "bash_background", json!("job-2")));
        assert!(!lifetimes.stays_up("job-2", "neutral"));
    }

    #[test]
    fn a_job_id_reused_by_an_unseen_call_drops_what_was_known() {
        let mut lifetimes = JobLifetimes::default();
        lifetimes.started(&start("c1", "bash_background", "npm run dev"));
        lifetimes.ended(&end("c1", "bash_background", json!("job-1")));
        lifetimes.ended(&end("c9", "bash_background", json!("job-1")));
        assert!(!lifetimes.stays_up("job-1", "neutral"));
    }

    /// A page of history can start at a result whose call is on the one before.
    #[test]
    fn a_page_cut_after_the_call_keeps_what_was_known() {
        let mut lifetimes = JobLifetimes::default();
        lifetimes.started(&start("c1", "bash_background", "npm run dev"));
        lifetimes.ended(&end("c1", "bash_background", json!("job-1")));
        lifetimes.history(&[
            json!({"role": "toolResult", "toolCallId": "c1", "toolName": "bash_background",
            "details": {"gentleJobs": {"jobId": "job-1", "status": "running"}}}),
        ]);
        assert!(lifetimes.stays_up("job-1", "neutral"));
    }

    #[test]
    fn a_loaded_conversation_teaches_the_same_and_the_last_wins() {
        let call = |id: &str, command: &str| {
            json!({"role": "assistant", "content": [
                {"type": "text", "text": "Starting."},
                {"type": "toolCall", "id": id, "name": "bash_background",
                    "arguments": {"command": command}},
            ]})
        };
        let result = |id: &str, job: &str| {
            json!({"role": "toolResult", "toolCallId": id, "toolName": "bash_background",
                "details": {"gentleJobs": {"jobId": job, "status": "running"}}})
        };
        let mut lifetimes = JobLifetimes::default();
        lifetimes.history(&[
            call("c1", "npm run dev"),
            result("c1", "job-1"),
            call("c2", "pytest"),
            result("c2", "job-2"),
            call("c3", "tail -f log"),
            result("c3", "job-2"),
        ]);
        assert!(lifetimes.stays_up("job-1", "neutral"));
        assert!(lifetimes.stays_up("job-2", "neutral"));
    }
}
