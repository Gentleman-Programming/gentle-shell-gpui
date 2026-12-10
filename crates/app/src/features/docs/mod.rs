//! Architecture docs: one screen to set up and drive the `architecture-docs`
//! skill (ADRs, C4, data model, states, flows… kept in sync with the code)
//! for a folder: the workspace's, or, when the focused tab works on another
//! machine, its folder there ([`Folder`]). It installs what is missing — the
//! skill into Gentle Shell, on that machine through its `gentle-shell-server`;
//! the diagram renderer into the app — lists the documents with how current
//! each is, and starts agent tabs that write or update them.
//!
//! The agent does the writing; this screen only asks. Document standing
//! comes from the skill's own `docs-check` script (`gentle_core::docs`).

mod view;

use std::fs;
use std::path::{Path, PathBuf};

use gentle_core::docs::{Report, Standing, markdown_files, title};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use pi_rpc::remote::relay::{EXEC_MAX_TIMEOUT_MS, Exec};

use crate::features::backend::Folder;
use crate::features::remote::{self, Runner};
use crate::shared::language;

/// How long `docs-check` may run on another machine.
const CHECK_TIMEOUT_MS: u64 = 120_000;
/// The most of a document read on another machine for its title.
const TITLE_BYTES: u64 = 64 * 1024;

/// The skill, and where Gentle Shell installs it from.
pub const SKILL: &str = "architecture-docs";
pub(super) const SKILL_SOURCE: &str = "git:github.com/ismaelosuna7824/gentle-architecture-docs";

pub enum DocsEvent {
    Close,
    /// Start an agent tab in the folder with this prompt.
    Run(String),
    /// Show this document: a path of the folder, on its machine.
    Open(PathBuf),
}

/// One document under `docs/`.
#[derive(Clone)]
struct Doc {
    path: PathBuf,
    /// Relative to the folder, `/`-separated (as the report names it).
    relative: String,
    title: String,
    standing: Option<Standing>,
    notes: Vec<String>,
}

/// What the agent can be asked for. `Feature` and `Decision` need a name,
/// typed in the row before it runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Project,
    Feature,
    Decision,
    Update,
}

impl Ask {
    const ALL: [Ask; 4] = [Ask::Project, Ask::Feature, Ask::Decision, Ask::Update];

    fn command(self) -> &'static str {
        match self {
            Ask::Project => "init",
            Ask::Feature => "feature",
            Ask::Decision => "adr",
            Ask::Update => "update",
        }
    }

    fn needs_name(self) -> bool {
        matches!(self, Ask::Feature | Ask::Decision)
    }
}

#[derive(Clone)]
enum SkillState {
    Missing,
    Installing,
    /// Installed from here; agent tabs started from now on have it.
    JustInstalled,
    Ready(PathBuf),
    Failed(String),
}

/// The text a look at `docs/` builds its messages from: it runs on the
/// background executor, where there is no `&App` to read the interface
/// language from, so the screen resolves these before handing the job over.
struct Words {
    no_node: String,
    couldnt_run: String,
    no_report: String,
}

impl Words {
    fn read(cx: &App) -> Self {
        Self {
            no_node: language::text(cx, "docs.error.no_node"),
            couldnt_run: language::text(cx, "docs.error.couldnt_run_prefix"),
            no_report: language::text(cx, "docs.error.no_report_prefix"),
        }
    }
}

pub struct DocsView {
    /// Where it acts: here, or a folder on another machine.
    folder: Folder,
    skill: SkillState,
    /// The documents once read, or why they can't be listed.
    docs: Option<Result<Vec<Doc>, String>>,
    /// Why the documents' standing is unknown.
    check_note: Option<String>,
    head: Option<String>,
    /// The row asking for a name, open.
    asking: Option<Ask>,
    name: Entity<InputState>,
    _load: Task<()>,
    _install: Task<()>,
    _renderer: Subscription,
    _name: Subscription,
}

impl EventEmitter<DocsEvent> for DocsView {}

impl DocsView {
    /// `skill_dir`: where an open agent tab on `folder`'s machine found the
    /// skill, if one did.
    pub fn new(
        folder: Folder,
        skill_dir: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let name_sub = cx.subscribe(&name, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit(cx);
            }
        });
        let mut this = Self {
            folder,
            skill: skill_dir.map_or(SkillState::Missing, SkillState::Ready),
            docs: None,
            check_note: None,
            head: None,
            asking: None,
            name,
            _load: Task::ready(()),
            _install: Task::ready(()),
            _renderer: cx.observe_global::<crate::features::files::DiagramRendererState>(
                |_, cx| cx.notify(),
            ),
            _name: name_sub,
        };
        this.reload(cx);
        this
    }

    /// An agent tab now reports where the skill lives.
    pub fn set_skill_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(dir) = dir else { return };
        if matches!(&self.skill, SkillState::Ready(known) if *known == dir) {
            return;
        }
        self.skill = SkillState::Ready(dir);
        self.reload(cx);
    }

    fn skill_ready(&self) -> bool {
        matches!(self.skill, SkillState::Ready(_) | SkillState::JustInstalled)
    }

    /// The other machine it acts on; `None` here.
    pub fn machine(&self) -> Option<&Runner> {
        self.folder.machine()
    }

    /// Whether it can run programs where it acts (install the skill, run
    /// `docs-check`): always here; there, when that machine's server runs
    /// them for this app.
    fn runs_programs(&self, cx: &App) -> bool {
        self.machine()
            .is_none_or(|machine| remote::offers_exec(machine, cx) == Some(true))
    }

    /// Whether it can read the documents where it acts: always here; there,
    /// when that machine's server reads its files for this app.
    fn reads_files(&self, cx: &App) -> bool {
        self.machine()
            .is_none_or(|machine| remote::offers_files(machine, cx) == Some(true))
    }

    /// `key`'s text with the machine it acts on in place of `{}`.
    fn on_machine(&self, key: &'static str, cx: &App) -> String {
        let name = self.machine().map_or("", Runner::name);
        language::text(cx, key).replace("{}", name)
    }

    /// List `docs/` and, with the skill at hand, check each document.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.reads_files(cx) {
            self.docs = Some(Err(self.on_machine("docs.remote.no_files", cx)));
            self.check_note = None;
            self.head = None;
            self._load = Task::ready(());
            cx.notify();
            return;
        }
        let folder = self.folder.clone();
        // Why the documents' standing is unknown, when it can't be checked.
        let script = match &self.skill {
            _ if !self.runs_programs(cx) => Err(self.on_machine("docs.remote.no_exec", cx)),
            SkillState::Ready(dir) => Ok(check_script(&folder, dir)),
            _ => Err(language::text(cx, "docs.note.install_skill")),
        };
        // The look runs off the UI thread: its messages carry these words.
        let words = Words::read(cx);
        self._load = cx.spawn(async move |this, cx| {
            let (docs, report, note) = cx
                .background_executor()
                .spawn(async move { load(&folder, script, &words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.head = report.as_ref().and_then(|r| r.head.clone());
                this.docs = Some(docs);
                this.check_note = note;
                cx.notify();
            });
        });
    }

    fn install_skill(&mut self, cx: &mut Context<Self>) {
        self.skill = SkillState::Installing;
        let folder = self.folder.clone();
        self._install = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(machine) = folder.machine() else {
                        return crate::features::setup::run_gentle_shell(
                            &folder,
                            &["install", SKILL_SOURCE],
                        );
                    };
                    let argv = ["gentle-shell", "install", SKILL_SOURCE];
                    let out = run_there(machine, &folder, &argv, EXEC_MAX_TIMEOUT_MS)?;
                    let text = format!("{}{}", out.stdout, out.stderr);
                    if out.code == Some(0) {
                        Ok(text)
                    } else {
                        Err(text)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skill = match result {
                    Ok(_) => SkillState::JustInstalled,
                    Err(output) => {
                        let line = output
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .map(str::trim)
                            .map(str::to_string)
                            .unwrap_or_else(|| language::text(cx, "docs.error.install_fallback"));
                        SkillState::Failed(line)
                    }
                };
                cx.notify();
            });
        });
        cx.notify();
    }

    /// A click on an action: run it, or open its row for the name it needs.
    fn ask(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        if !ask.needs_name() {
            cx.emit(DocsEvent::Run(format!("/skill:{SKILL} {}", ask.command())));
            return;
        }
        let placeholder = match ask {
            Ask::Feature => language::text(cx, "docs.placeholder.feature"),
            _ => language::text(cx, "docs.placeholder.decision"),
        };
        self.asking = Some(ask);
        self.name.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder(placeholder, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Run the open row with the name typed in it.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(ask) = self.asking else { return };
        let name = self.name.read(cx).value().trim().to_string();
        if !name.is_empty() {
            cx.emit(DocsEvent::Run(format!(
                "/skill:{SKILL} {} {name}",
                ask.command()
            )));
        }
    }

    fn cancel_ask(&mut self, cx: &mut Context<Self>) {
        self.asking = None;
        cx.notify();
    }
}

/// The skill's `docs-check.mjs` in its folder `dir`, a path of `folder`'s
/// machine.
fn check_script(folder: &Folder, dir: &Path) -> PathBuf {
    match folder.machine() {
        None => dir.join("scripts").join("docs-check.mjs"),
        Some(_) => PathBuf::from(gentle_core::remote_path::join(
            &dir.to_string_lossy(),
            "scripts/docs-check.mjs",
        )),
    }
}

/// `relative` (`/`-separated) inside `root`, a folder of this computer's,
/// joined the way this computer joins its paths.
fn local_path(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(root.to_path_buf(), |path, name| path.join(name))
}

/// Blocking: `argv` in `folder`, on `machine`, through its server, for at
/// most `timeout_ms`.
fn run_there(
    machine: &Runner,
    folder: &Folder,
    argv: &[&str],
    timeout_ms: u64,
) -> Result<pi_rpc::remote::relay::ExecOutput, String> {
    machine.run(&Exec {
        cwd: folder.path().to_string_lossy().into_owned(),
        argv: argv.iter().map(|arg| arg.to_string()).collect(),
        timeout_ms: Some(timeout_ms),
        ..Default::default()
    })
}

/// Blocking: the Markdown files under `folder`'s `docs/`, `/`-separated and
/// relative to it; why they can't be listed on another machine.
fn list_docs(folder: &Folder) -> Result<Vec<String>, String> {
    let Some(machine) = folder.machine() else {
        let root = folder.path();
        return Ok(markdown_files(|relative| {
            let entries = fs::read_dir(local_path(root, relative)).ok()?;
            Some(
                entries
                    .flatten()
                    .map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        (name, entry.path().is_dir())
                    })
                    .collect(),
            )
        }));
    };
    // Why `docs/` itself couldn't be listed: no `docs/` is no documents,
    // anything else is said.
    let mut failed = None;
    let paths = markdown_files(
        |relative| match machine.list(&folder.join(relative), true) {
            Ok(listing) => Some(
                listing
                    .entries
                    .into_iter()
                    .map(|entry| (entry.name, entry.is_dir))
                    .collect(),
            ),
            Err(why) => {
                if relative == "docs" {
                    failed = Some(why);
                }
                None
            }
        },
    );
    let Some(why) = failed else {
        return Ok(paths);
    };
    let listing = machine.list(folder.path(), true)?;
    match listing.entries.iter().any(|entry| entry.name == "docs") {
        true => Err(why),
        false => Ok(Vec::new()),
    }
}

/// Blocking: the text of `folder`'s document `relative` (its first
/// [`TITLE_BYTES`] on another machine); empty when it can't be read.
fn read_doc(folder: &Folder, relative: &str) -> String {
    match folder.machine() {
        None => fs::read_to_string(local_path(folder.path(), relative)).unwrap_or_default(),
        Some(machine) => machine
            .read(&folder.join(relative), TITLE_BYTES)
            .map(|file| String::from_utf8_lossy(&file.data).into_owned())
            .unwrap_or_default(),
    }
}

/// Blocking: the documents under `folder`'s `docs/` with their standing
/// from `script` (the skill's `docs-check.mjs`), or why there is none; why
/// they can't be listed.
fn load(
    folder: &Folder,
    script: Result<PathBuf, String>,
    words: &Words,
) -> (Result<Vec<Doc>, String>, Option<Report>, Option<String>) {
    let paths = match list_docs(folder) {
        Ok(paths) => paths,
        Err(why) => return (Err(why), None, None),
    };
    let (report, note) = match script {
        Err(note) => (None, Some(note)),
        Ok(_) if paths.is_empty() => (None, None),
        Ok(script) => match check(folder, &script, words) {
            Ok(report) => (Some(report), None),
            Err(error) => (None, Some(error)),
        },
    };
    let docs = paths
        .into_iter()
        .map(|relative| {
            let path = match folder.machine() {
                None => local_path(folder.path(), &relative),
                Some(_) => folder.join(&relative),
            };
            let text = read_doc(folder, &relative);
            let title = title(&text)
                .map(str::to_string)
                .or_else(|| {
                    text.lines()
                        .find_map(|l| l.strip_prefix("# ").map(|t| t.trim().to_string()))
                })
                .unwrap_or_else(|| relative.clone());
            let (standing, notes) = match &report {
                Some(report) => (
                    Some(report.standing(&relative)),
                    report.about(&relative).map(|f| f.message.clone()).collect(),
                ),
                None => (None, Vec::new()),
            };
            Doc {
                path,
                relative,
                title,
                standing,
                notes,
            }
        })
        .collect();
    (Ok(docs), report, note)
}

/// Blocking: `node <script> --json` in `folder`, on its machine; its exit
/// code doesn't count, only the report it prints.
fn check(folder: &Folder, script: &Path, words: &Words) -> Result<Report, String> {
    let (stdout, stderr) = match folder.machine() {
        None => {
            let node = pi_rpc::find_program("node").ok_or_else(|| words.no_node.clone())?;
            let out = pi_rpc::command(&node)
                .arg(script)
                .arg("--json")
                .current_dir(folder.path())
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("{} {e}", words.couldnt_run))?;
            (
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        }
        Some(machine) => {
            let script = script.to_string_lossy();
            let out = run_there(
                machine,
                folder,
                &["node", &script, "--json"],
                CHECK_TIMEOUT_MS,
            )
            .map_err(|e| format!("{} {e}", words.couldnt_run))?;
            (out.stdout, out.stderr)
        }
    };
    Report::parse(&stdout).ok_or_else(|| {
        format!(
            "{}{}",
            words.no_report,
            stderr
                .lines()
                .next()
                .map(|l| format!(": {l}"))
                .unwrap_or_default()
        )
    })
}
