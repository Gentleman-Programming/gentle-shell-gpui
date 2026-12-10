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

use gentle_core::docs::{
    Listing, Report, Standing, Walk, install_outcome, last_line, markdown_files, title,
};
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
    /// Why `docs/` on another machine couldn't be listed, naming it.
    list_failed: String,
}

impl Words {
    fn read(view: &DocsView, cx: &App) -> Self {
        Self {
            no_node: language::text(cx, "docs.error.no_node"),
            couldnt_run: language::text(cx, "docs.error.couldnt_run_prefix"),
            no_report: language::text(cx, "docs.error.no_report_prefix"),
            list_failed: view.on_machine("docs.documents.list_failed_on", cx),
        }
    }
}

/// What the machine it acts on can do for this app, as its server said in
/// its `hello`: run programs (`exec`), read files (`files`). Always here;
/// `None` while that machine isn't connected, so it isn't known.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Reach {
    exec: Option<bool>,
    files: Option<bool>,
}

impl Reach {
    const HERE: Self = Self {
        exec: Some(true),
        files: Some(true),
    };
}

/// A look at `docs/`: the documents, or why they can't be listed; their
/// report, or why there is none; whether the list may miss some.
struct Loaded {
    docs: Result<Vec<Doc>, String>,
    report: Option<Report>,
    note: Option<String>,
    incomplete: bool,
}

pub struct DocsView {
    /// Where it acts: here, or a folder on another machine.
    folder: Folder,
    skill: SkillState,
    /// The documents once read, or why they can't be listed.
    docs: Option<Result<Vec<Doc>, String>>,
    /// Why the documents' standing is unknown.
    check_note: Option<String>,
    /// Some folder under `docs/` couldn't be read in full.
    incomplete: bool,
    head: Option<String>,
    /// What its machine could do when it last looked: what it shows.
    reach: Reach,
    /// The row asking for a name, open.
    asking: Option<Ask>,
    name: Entity<InputState>,
    _load: Task<()>,
    _install: Task<()>,
    _renderer: Subscription,
    _machines: Subscription,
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
            incomplete: false,
            head: None,
            reach: Reach::HERE,
            asking: None,
            name,
            _load: Task::ready(()),
            _install: Task::ready(()),
            _renderer: cx.observe_global::<crate::features::files::DiagramRendererState>(
                |_, cx| cx.notify(),
            ),
            // Its machine connects, reconnects or says what its server
            // does: it looks again.
            _machines: cx.observe_global::<remote::Remote>(|this, cx| {
                if this.reach_now(cx) != this.reach {
                    this.reload(cx);
                }
            }),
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

    /// What its machine can do now.
    fn reach_now(&self, cx: &App) -> Reach {
        match self.machine() {
            None => Reach::HERE,
            Some(machine) => Reach {
                exec: remote::runs_exec_now(machine, cx),
                files: remote::reads_files_now(machine, cx),
            },
        }
    }

    /// Whether it can run programs where it acts (install the skill, run
    /// `docs-check`), as it last looked.
    fn runs_programs(&self) -> bool {
        self.reach.exec == Some(true)
    }

    /// Why it can't do what `can` says, as it last looked: `outdated`'s
    /// note when its server doesn't do it for this app, that the machine
    /// isn't connected when that isn't known; `None` when it can.
    fn why_not(&self, can: Option<bool>, outdated: &'static str, cx: &App) -> Option<String> {
        match can {
            Some(true) => None,
            Some(false) => Some(self.on_machine(outdated, cx)),
            None => Some(self.on_machine("docs.remote.not_connected", cx)),
        }
    }

    /// `key`'s text with the machine it acts on in place of `{}`.
    fn on_machine(&self, key: &'static str, cx: &App) -> String {
        let name = self.machine().map_or("", Runner::name);
        language::text(cx, key).replace("{}", name)
    }

    /// List `docs/` and, with the skill at hand, check each document.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.reach = self.reach_now(cx);
        if let Some(why) = self.why_not(self.reach.files, "docs.remote.no_files", cx) {
            self.docs = Some(Err(why));
            self.check_note = None;
            self.incomplete = false;
            self.head = None;
            self._load = Task::ready(());
            cx.notify();
            return;
        }
        let folder = self.folder.clone();
        // Why the documents' standing is unknown, when it can't be checked.
        let cannot_run = self.why_not(self.reach.exec, "docs.remote.no_exec", cx);
        let script = match (&self.skill, cannot_run) {
            (_, Some(why)) => Err(why),
            (SkillState::Ready(dir), None) => Ok(check_script(&folder, dir)),
            _ => Err(language::text(cx, "docs.note.install_skill")),
        };
        // The look runs off the UI thread: its messages carry these words.
        let words = Words::read(self, cx);
        self._load = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load(&folder, script, &words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.head = loaded.report.as_ref().and_then(|r| r.head.clone());
                this.docs = Some(loaded.docs);
                this.check_note = loaded.note;
                this.incomplete = loaded.incomplete;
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
                        )
                        .map(drop)
                        .map_err(|output| last_line(&output));
                    };
                    let argv = ["gentle-shell", "install", SKILL_SOURCE];
                    match run_there(machine, &folder, &argv, EXEC_MAX_TIMEOUT_MS) {
                        Ok(out) => {
                            install_outcome(out.code, &format!("{}{}", out.stdout, out.stderr))
                        }
                        Err(why) => Err(last_line(&why)),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skill = match result {
                    Ok(()) => SkillState::JustInstalled,
                    Err(line) => SkillState::Failed(
                        line.unwrap_or_else(|| language::text(cx, "docs.error.install_fallback")),
                    ),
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
/// relative to it, and whether the list may miss some; why they can't be
/// listed on another machine, naming it (`words.list_failed`).
fn list_docs(folder: &Folder, words: &Words) -> Result<Walk, String> {
    let Some(machine) = folder.machine() else {
        let root = folder.path();
        return Ok(markdown_files(|relative| {
            let entries = fs::read_dir(local_path(root, relative)).ok()?;
            Some(Listing {
                entries: entries
                    .flatten()
                    .map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        (name, entry.path().is_dir())
                    })
                    .collect(),
                truncated: false,
            })
        }));
    };
    // The runner's reasons start with the machine's name, which the words
    // already say.
    let failed = |why: String| {
        let prefix = format!("{}: ", machine.name());
        let why = why.strip_prefix(&prefix).unwrap_or(&why);
        format!("{} {why}", words.list_failed)
    };
    // Why `docs/` itself couldn't be listed: no `docs/` is no documents,
    // anything else is said.
    let mut unlisted = None;
    let walk = markdown_files(
        |relative| match machine.list(&folder.join(relative), true) {
            Ok(listing) => Some(Listing {
                entries: listing
                    .entries
                    .into_iter()
                    .map(|entry| (entry.name, entry.is_dir))
                    .collect(),
                truncated: listing.truncated,
            }),
            Err(why) => {
                if relative == "docs" {
                    unlisted = Some(why);
                }
                None
            }
        },
    );
    let Some(why) = unlisted else {
        return Ok(walk);
    };
    let listing = machine.list(folder.path(), true).map_err(failed)?;
    // A cut-short listing can't tell `docs/` is missing.
    match listing.truncated || listing.entries.iter().any(|entry| entry.name == "docs") {
        true => Err(failed(why)),
        false => Ok(Walk::default()),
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
fn load(folder: &Folder, script: Result<PathBuf, String>, words: &Words) -> Loaded {
    let Walk {
        files: paths,
        incomplete,
    } = match list_docs(folder, words) {
        Ok(walk) => walk,
        Err(why) => {
            return Loaded {
                docs: Err(why),
                report: None,
                note: None,
                incomplete: false,
            };
        }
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
    Loaded {
        docs: Ok(docs),
        report,
        note,
        incomplete,
    }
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
