//! Where the screen reads and writes: Gentle Shell's homes, the installed
//! `gentle-pi` package and the agents discoverable from them, or Gentle
//! Shell's config stores over Desktop RPC ([`Remote`] through a
//! [`ConfigPort`]) when the tab's Shell serves them.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use gentle_core::profiles::{
    AgentEntry, AgentSource, CORE_AGENTS, OrchestratorMode, ProfilesFile, Routing,
    normalize_routing, parse_agent_name,
};
use pi_rpc::desktop_rpc::{
    ApplyProfileOutcome, ApplyProfileResult, ClearProfileBindingResult, ConfigErrorCode,
    ConfigState, ConfigStore, ConfigWrite, ProfileApplyErrorCode, ProfileApplyMode,
    ProfileDraftSave, ProfileNote, SaveProfileResult, SaveProfileStatus, SetConfigResult,
};
use serde_json::{Map, Value, json};

/// Every location the screen reads or writes, resolved once off the UI thread.
#[derive(Clone, Debug)]
pub struct Env {
    pub cwd: PathBuf,
    pub agent_home: PathBuf,
    pub config_home: PathBuf,
    pub home: PathBuf,
    /// The installed `gentle-pi` package (for built-in agent directories).
    pub package_root: Option<PathBuf>,
}

impl Env {
    pub(super) fn resolve(cwd: PathBuf) -> Self {
        let homes = pi_rpc::resolve_homes();
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let package_root = pi_rpc::resolve_backend(&cwd)
            .ok()
            .and_then(|spec| pi_rpc::gentle_pi_root(&spec));
        Self {
            cwd,
            agent_home: homes.agent,
            config_home: homes.config,
            home,
            package_root,
        }
    }

    pub(super) fn profiles_path(&self) -> PathBuf {
        self.config_home.join("profiles.json")
    }

    pub(super) fn models_path(&self) -> PathBuf {
        self.config_home.join("models.json")
    }

    pub(super) fn settings_path(&self) -> PathBuf {
        self.agent_home.join("settings.json")
    }

    pub(super) fn subagents_path(&self, source: AgentSource) -> PathBuf {
        match source {
            AgentSource::Project => self.cwd.join(".pi").join("subagents.json"),
            _ => self.agent_home.join("subagents.json"),
        }
    }
}

/// `listAgentFilesRecursive`: `.md` but not `.chain.md`, skipping `skills/`.
fn list_agent_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if kind.is_dir() {
            if name != "skills" {
                list_agent_files(&entry.path(), out);
            }
        } else if kind.is_file() && name.ends_with(".md") && !name.ends_with(".chain.md") {
            out.push(entry.path());
        }
    }
}

fn agents_in(dir: &Path, source: AgentSource) -> Vec<AgentEntry> {
    let mut files = Vec::new();
    list_agent_files(dir, &mut files);
    files
        .into_iter()
        .filter_map(|path| {
            let name = parse_agent_name(&fs::read_to_string(&path).ok()?)?;
            Some(AgentEntry { name, source, path })
        })
        .collect()
}

/// `discoverableNonBuiltinAgentRoots`, deduplicated by canonical path with
/// later-root precedence (and the package-managed root's lexical path kept).
fn non_builtin_roots(env: &Env) -> Vec<(PathBuf, AgentSource)> {
    let roots = [
        (env.agent_home.join("agents"), AgentSource::User, true),
        (env.agent_home.join("subagents"), AgentSource::User, false),
        (env.home.join(".agents"), AgentSource::User, false),
        (env.cwd.join(".agents"), AgentSource::Project, false),
        (
            env.cwd.join(".pi").join("agents"),
            AgentSource::Project,
            false,
        ),
        (
            env.cwd.join(".pi").join("subagents"),
            AgentSource::Project,
            false,
        ),
    ];
    let mut unique: Vec<(PathBuf, (PathBuf, AgentSource, bool))> = Vec::new();
    for (dir, source, managed) in roots {
        let canonical = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if let Some(index) = unique.iter().position(|(c, _)| *c == canonical) {
            let (_, existing) = unique.remove(index);
            let managed_dir = if existing.2 {
                Some(existing.0)
            } else if managed {
                Some(dir.clone())
            } else {
                None
            };
            let is_managed = managed_dir.is_some();
            unique.push((canonical, (managed_dir.unwrap_or(dir), source, is_managed)));
        } else {
            unique.push((canonical, (dir, source, managed)));
        }
    }
    unique
        .into_iter()
        .map(|(_, (dir, source, _))| (dir, source))
        .collect()
}

fn builtin_dirs(env: &Env) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for package in ["pi-subagents-j0k3r", "pi-subagents"] {
        if let Some(root) = &env.package_root {
            dirs.push(root.join("..").join(package).join("agents"));
        }
        dirs.push(
            env.cwd
                .join(".pi")
                .join("npm")
                .join("node_modules")
                .join(package)
                .join("agents"),
        );
        dirs.push(
            env.home
                .join(".local")
                .join("lib")
                .join("node_modules")
                .join(package)
                .join("agents"),
        );
    }
    dirs
}

/// `listDiscoverableAgents`: built-ins, then user and project roots; a later
/// definition of the same name wins. Core agents first, the rest sorted.
pub fn discover_agents(env: &Env) -> Vec<AgentEntry> {
    let mut all = Vec::new();
    for dir in builtin_dirs(env) {
        all.extend(agents_in(&dir, AgentSource::Builtin));
    }
    for (dir, source) in non_builtin_roots(env) {
        all.extend(agents_in(&dir, source));
    }
    let mut by_name: Vec<AgentEntry> = Vec::new();
    for agent in all {
        match by_name.iter_mut().find(|a| a.name == agent.name) {
            Some(slot) => *slot = agent,
            None => by_name.push(agent),
        }
    }
    let mut ordered: Vec<AgentEntry> = CORE_AGENTS
        .iter()
        .filter_map(|core| by_name.iter().find(|a| a.name == *core).cloned())
        .collect();
    let mut rest: Vec<AgentEntry> = by_name
        .into_iter()
        .filter(|a| !CORE_AGENTS.contains(&a.name.as_str()))
        .collect();
    rest.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    ordered.extend(rest);
    ordered
}

/// The agents of the roots Gentle Shell 5.0.0's `list_agent_definitions`
/// does not read (it covers `<agent home>/agents`, `<agent home>/subagents`,
/// `<cwd>/.pi/agents` and `<cwd>/.pi/subagents`): the built-in package
/// agents, `~/.agents` and `<cwd>/.agents`. The screen joins them to what
/// such a Shell reported, so its routing table keeps listing every agent;
/// a Shell whose answer carries `source` already lists them.
pub fn uncovered_agents(env: &Env) -> Vec<AgentEntry> {
    let mut agents = Vec::new();
    for dir in builtin_dirs(env) {
        agents.extend(agents_in(&dir, AgentSource::Builtin));
    }
    agents.extend(agents_in(&env.home.join(".agents"), AgentSource::User));
    agents.extend(agents_in(&env.cwd.join(".agents"), AgentSource::Project));
    agents
}

// ---------------------------------------------------------------------------
// Gentle Shell's config stores over Desktop RPC
// ---------------------------------------------------------------------------

/// One config request the tab's session accepted on the screen's behalf.
pub(crate) type ConfigTicket = u64;

/// Where the screen's stores live on this tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigSupport {
    /// The Shell has not reported its capabilities yet: wait, never guess.
    NotReady,
    /// The Shell confirms it lacks the config methods (or there is no Shell
    /// to ask): the direct-file path.
    Legacy,
    /// The Desktop channel failed on this backend: neither path is safe to
    /// pick, so the screen says so.
    Unavailable,
    /// `get_config` and `set_config` are served.
    Rpc,
}

/// Why a config request did not produce its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigFailure {
    /// The capabilities do not list the method.
    Unsupported,
    /// The server answered `unsupported_method` for it.
    UnsupportedMethod,
    /// Capabilities are not known yet.
    NotReady,
    /// The server did not answer in time.
    Timeout,
    /// The backend was replaced or the channel stopped before the answer.
    Dropped,
    /// A documented config failure (`revision_conflict`, `invalid_data`…).
    Rejected {
        code: ConfigErrorCode,
        message: String,
    },
    /// A transport, decoding or request failure.
    Failure(String),
    /// Make default is writing the files: no store write is sent until it
    /// finishes.
    Held,
    /// Gentle Shell is applying a profile (`apply_profile`): no store write
    /// is sent until it answers.
    Applying,
    /// A documented `apply_profile` failure (`unknown_profile`,
    /// `profile_apply_busy`, `profiles_unavailable`).
    ApplyRefused {
        code: ProfileApplyErrorCode,
        message: String,
    },
}

impl ConfigFailure {
    /// Only these mean the direct-file path; every other failure is reported
    /// and never falls back to writing files.
    pub(crate) fn is_legacy(&self) -> bool {
        matches!(self, Self::Unsupported | Self::UnsupportedMethod)
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::Unsupported | Self::UnsupportedMethod => {
                "This Gentle Shell does not serve its configuration to Desktop.".to_string()
            }
            Self::NotReady => {
                "Gentle Shell is still starting in this tab; try again in a moment.".to_string()
            }
            Self::Timeout => {
                "Gentle Shell did not answer in time; nothing is confirmed.".to_string()
            }
            Self::Dropped => {
                "Gentle Shell restarted before it answered; nothing is confirmed.".to_string()
            }
            Self::Rejected { code, message } => match code {
                ConfigErrorCode::RevisionConflict => {
                    "The configuration changed in Gentle Shell since it was read.".to_string()
                }
                ConfigErrorCode::InvalidData => {
                    format!("Gentle Shell refused the data ({message}).")
                }
                ConfigErrorCode::WriteFailed => {
                    format!("Gentle Shell could not write it ({message}).")
                }
                ConfigErrorCode::ConfigUnavailable => {
                    format!("Gentle Shell's configuration is unavailable ({message}).")
                }
                ConfigErrorCode::ProfileApplyBusy => {
                    "Gentle Shell is applying a profile right now, so nothing was written."
                        .to_string()
                }
                ConfigErrorCode::UnknownStore | ConfigErrorCode::ReadOnly => {
                    format!("Gentle Shell refused the request ({code}: {message}).")
                }
            },
            Self::Failure(reason) => format!("The configuration request failed ({reason})."),
            Self::Held => "Make default is still writing the files; wait for Make default to finish, then save again.".to_string(),
            Self::Applying => "Gentle Shell is still applying a profile; wait for it to finish, then try again.".to_string(),
            Self::ApplyRefused { code, message } => match code {
                ProfileApplyErrorCode::UnknownProfile => {
                    format!("Gentle Shell has no saved profile by that name ({message}).")
                }
                ProfileApplyErrorCode::ProfileApplyBusy => {
                    "Gentle Shell is already applying a profile; nothing was written. Try again once it finishes.".to_string()
                }
                ProfileApplyErrorCode::ProfilesUnavailable => {
                    format!("Gentle Shell's profiles are unavailable in this tab ({message}).")
                }
            },
        }
    }
}

/// What a ticket was answered with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConfigOutcome {
    Read(ConfigState),
    Written(SetConfigResult),
    Applied(ApplyProfileResult),
    Saved(SaveProfileResult),
    /// A `clear_profile_binding` answer; the screen takes it itself.
    Cleared(ClearProfileBindingResult),
    Failed(ConfigFailure),
}

/// One `apply_profile` request: run the `/gentle:profiles` screen's Make
/// default (`Default`) or Use in this session (`Session`) on a saved
/// profile. `confirmation` is set only when resending the token of a dialog
/// the human approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileApply {
    pub(crate) profile: String,
    pub(crate) mode: ProfileApplyMode,
    pub(crate) confirmation: Option<String>,
    /// The screen's unsaved edits, only for a Shell that lists `save_profile`.
    pub(crate) draft: Option<Value>,
    /// The saved definition the draft was edited against, or `null` when it
    /// did not exist.
    pub(crate) base: Option<Value>,
    /// The save choice of a `default` apply with a draft.
    pub(crate) save: Option<ProfileDraftSave>,
}

impl ProfileApply {
    /// The first request, without a token.
    pub(crate) fn new(profile: impl Into<String>, mode: ProfileApplyMode) -> Self {
        Self {
            profile: profile.into(),
            mode,
            confirmation: None,
            draft: None,
            base: None,
            save: None,
        }
    }

    /// An apply carrying the screen's unsaved edits and the saved definition
    /// they were edited against. `save` is required in `default` mode and
    /// refused in `session` mode.
    pub(crate) fn drafted(
        profile: impl Into<String>,
        mode: ProfileApplyMode,
        draft: Value,
        base: Value,
        save: Option<ProfileDraftSave>,
    ) -> Self {
        Self {
            profile: profile.into(),
            mode,
            confirmation: None,
            draft: Some(draft),
            base: Some(base),
            save,
        }
    }

    /// The same request, resent with the token of the approved dialog.
    pub(crate) fn confirmed(&self, token: impl Into<String>) -> Self {
        Self {
            confirmation: Some(token.into()),
            ..self.clone()
        }
    }
}

/// One `save_profile` request: save one profile through Gentle Shell's own
/// screen Save. `confirmation` is set only when resending an approved routing
/// refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileSave {
    pub(crate) profile: String,
    pub(crate) draft: Value,
    pub(crate) base: Value,
    pub(crate) confirmation: Option<String>,
}

impl ProfileSave {
    /// The first request, without a token.
    pub(crate) fn new(profile: impl Into<String>, draft: Value, base: Value) -> Self {
        Self {
            profile: profile.into(),
            draft,
            base,
            confirmation: None,
        }
    }

    /// The same request with `base` moved to the definition just saved and
    /// the approved routing-refresh token.
    pub(crate) fn confirmed(&self, token: impl Into<String>, base: Value) -> Self {
        Self {
            base,
            confirmation: Some(token.into()),
            ..self.clone()
        }
    }
}

/// The screen's unsaved edits to one profile, as Gentle Shell's `draft` and
/// the `base` it was edited against (see the protocol's `Applying a draft`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileDraft {
    /// The edits: the routing, and an option only when it differs from the
    /// stored one (an omitted option means unchanged, so the Shell keeps the
    /// stored one).
    pub(crate) draft: Value,
    /// The saved definition the screen last read: its routing and stored
    /// workflow options (an omitted option is the profile's default), or
    /// `null` when the profile did not exist.
    pub(crate) base: Value,
}

impl ProfileDraft {
    /// The unsaved edits of `name`: `file` is the store the screen last read
    /// (the definition `name` had there is the `base` and the options the
    /// edits are compared with), and the routing and workflow options the
    /// screen shows now. `None` when nothing changed: there is no draft to
    /// send.
    pub(crate) fn edits(
        file: &ProfilesFile,
        name: &str,
        edited: &Routing,
        edited_mode: OrchestratorMode,
        edited_controlled: bool,
    ) -> Option<Self> {
        let shown = file.get(name).cloned().unwrap_or_default();
        let normalized =
            |routing: &Routing| normalize_routing(&routing.to_json()).unwrap_or_default();
        let stored_mode = file.orchestrator_mode(name);
        let stored_controlled = file.controlled_engineering(name);
        let options_changed = edited_mode != stored_mode || edited_controlled != stored_controlled;
        if normalized(edited) == normalized(&shown) && !options_changed {
            return None;
        }
        let mut draft = Map::new();
        draft.insert("config".into(), edited.to_json());
        if edited_mode != stored_mode {
            draft.insert("orchestratorMode".into(), json!(edited_mode.as_str()));
        }
        if edited_controlled != stored_controlled {
            draft.insert("controlledEngineering".into(), json!(edited_controlled));
        }
        Some(Self {
            draft: Value::Object(draft),
            base: base_definition(file, name),
        })
    }

    /// Use in this session with unsaved edits: a `session` apply carrying the
    /// draft (`save` is refused in `session` mode).
    pub(crate) fn use_in_session(&self, profile: &str) -> ProfileApply {
        ProfileApply::drafted(
            profile,
            ProfileApplyMode::Session,
            self.draft.clone(),
            self.base.clone(),
            None,
        )
    }

    /// Make default with unsaved edits: save the draft with the default
    /// (`Draft`) or apply the saved version (`Saved`).
    pub(crate) fn make_default(&self, profile: &str, save: ProfileDraftSave) -> ProfileApply {
        ProfileApply::drafted(
            profile,
            ProfileApplyMode::Default,
            self.draft.clone(),
            self.base.clone(),
            Some(save),
        )
    }

    /// Save the draft through Gentle Shell's `save_profile`.
    pub(crate) fn save(&self, profile: &str) -> ProfileSave {
        ProfileSave::new(profile, self.draft.clone(), self.base.clone())
    }
}

/// The saved definition the screen last read for `name`: its routing, plus
/// the workflow options that are not the profile's defaults (`organic`, off
/// are omitted). `null` when the store has no such profile.
fn base_definition(file: &ProfilesFile, name: &str) -> Value {
    let Some(routing) = file.get(name) else {
        return Value::Null;
    };
    let mut base = Map::new();
    base.insert("config".into(), routing.to_json());
    if file.orchestrator_mode(name) != OrchestratorMode::Organic {
        base.insert(
            "orchestratorMode".into(),
            json!(file.orchestrator_mode(name).as_str()),
        );
    }
    if file.controlled_engineering(name) {
        base.insert("controlledEngineering".into(), json!(true));
    }
    Value::Object(base)
}

/// The definition a save just wrote: the draft's routing and options, with an
/// option the draft omitted (unchanged) taken from `base`. This is the `base`
/// an approved routing refresh resends.
pub(crate) fn saved_definition(draft: &Value, base: &Value) -> Value {
    let mut saved = Map::new();
    if let Some(config) = draft.get("config") {
        saved.insert("config".into(), config.clone());
    }
    for option in ["orchestratorMode", "controlledEngineering"] {
        if let Some(value) = draft.get(option).or_else(|| base.get(option)) {
            saved.insert(option.into(), value.clone());
        }
    }
    Value::Object(saved)
}

/// What the screen does with Gentle Shell's answer to an apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ApplyAnswer {
    /// Show Gentle Shell's dialog exactly. Only the human's Apply sends
    /// `retry`; Cancel sends nothing. A confirmation is asked again (never
    /// answered here) even for a request that already carried a token: the
    /// text or the profile changed since it was shown.
    Confirm {
        title: String,
        message: String,
        retry: Box<ProfileApply>,
    },
    /// Finished. `applied` is whether Gentle Shell applied it; the notes
    /// say how, or why not.
    Done {
        applied: bool,
        notes: Vec<ProfileNote>,
    },
    /// The stored profile no longer matches `base`: nothing was written and
    /// nothing was bound. The screen shows its conflict notice and keeps the
    /// draft; the notes say why.
    Stale { notes: Vec<ProfileNote> },
}

impl ApplyAnswer {
    pub(super) fn new(request: &ProfileApply, result: ApplyProfileResult) -> Self {
        match result.outcome {
            ApplyProfileOutcome::ConfirmationRequired(confirmation) => Self::Confirm {
                title: confirmation.title,
                message: confirmation.message,
                retry: Box::new(request.confirmed(confirmation.token)),
            },
            ApplyProfileOutcome::Applied(notes) => Self::Done {
                applied: true,
                notes,
            },
            ApplyProfileOutcome::NotApplied(notes) => Self::Done {
                applied: false,
                notes,
            },
            // Nothing was written; the notes say the profile changed elsewhere.
            ApplyProfileOutcome::Stale(notes) => Self::Stale { notes },
        }
    }
}

/// What the screen does with Gentle Shell's answer to a `save_profile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SaveAnswer {
    /// Saved, and Gentle Shell offers the guarded global apply that brings
    /// the routing in line: show its dialog exactly. Approving resends
    /// `retry`; declining sends nothing and the save stays.
    Refresh {
        notes: Vec<ProfileNote>,
        title: String,
        message: String,
        retry: Box<ProfileSave>,
    },
    /// Saved; the notes are the screen's notices.
    Saved(Vec<ProfileNote>),
    /// The stored profile no longer matches `base`: nothing was written. The
    /// screen shows its conflict notice and keeps the draft; the notes say
    /// why.
    Stale(Vec<ProfileNote>),
    /// The store could not be written; the notes say why.
    NotSaved(Vec<ProfileNote>),
}

impl SaveAnswer {
    pub(super) fn new(request: &ProfileSave, result: SaveProfileResult) -> Self {
        match result.status {
            SaveProfileStatus::Saved => match result.confirmation {
                // Approving resends the same draft against the definition that
                // was just saved, with the token.
                Some(confirmation) => Self::Refresh {
                    notes: result.notes,
                    title: confirmation.title,
                    message: confirmation.message,
                    retry: Box::new(request.confirmed(
                        confirmation.token,
                        saved_definition(&request.draft, &request.base),
                    )),
                },
                None => Self::Saved(result.notes),
            },
            SaveProfileStatus::Stale => Self::Stale(result.notes),
            SaveProfileStatus::NotSaved => Self::NotSaved(result.notes),
        }
    }
}

/// A store that changed on the server (`config_changed`, with its new read
/// revision), or that may have while events were lost (`revision: None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigChange {
    pub(crate) store: ConfigStore,
    pub(crate) revision: Option<String>,
}

/// Where the screen's config requests go: the tab's Desktop session in the
/// app, a recording double in tests.
pub(crate) trait ConfigPort {
    fn get(&mut self, store: ConfigStore) -> Result<ConfigTicket, ConfigFailure>;
    fn set(
        &mut self,
        write: ConfigWrite,
        expected_revision: String,
    ) -> Result<ConfigTicket, ConfigFailure>;
    fn apply(&mut self, request: ProfileApply) -> Result<ConfigTicket, ConfigFailure>;
    fn save(&mut self, request: ProfileSave) -> Result<ConfigTicket, ConfigFailure>;
}

/// Every store the screen reads: the three it writes and the three it only
/// shows. The settings stores (`persona`, `banner`, `notifications`) are
/// Configuration's.
pub(super) const SCREEN_STORES: [ConfigStore; 6] = [
    ConfigStore::Profiles,
    ConfigStore::Models,
    ConfigStore::ProfileFallbacks,
    ConfigStore::Subagents,
    ConfigStore::Pins,
    ConfigStore::ManagedAssets,
];

/// What one answer meant for the screen. `K` is what the screen wants done
/// once its write lands; it comes back exactly once, or is dropped with the
/// write when the direct-file path takes over.
pub(super) enum Landed<K> {
    /// Not a ticket this screen holds (late, repeated, or another screen's).
    Ignored,
    /// A store read was adopted.
    Read(ConfigStore),
    /// The re-read after a revision conflict was adopted.
    Refreshed(ConfigStore),
    /// A store read failed; the last good state (if any) is kept.
    ReadFailed(ConfigStore, ConfigFailure),
    /// The write landed; its re-read state was adopted.
    Written(K, SetConfigResult),
    /// The store changed since it was read: it is being re-read, and the
    /// write is not retried.
    Conflict(K, ConfigStore),
    /// Gentle Shell is applying a profile (started anywhere) and wrote
    /// nothing; the write is not retried, and the edit stays to save again
    /// once the apply finishes.
    Busy(K, ConfigStore),
    /// The write was refused or lost; nothing was adopted.
    Rejected(K, ConfigFailure),
    /// The Shell lacks the methods: the screen switches to the direct-file
    /// path.
    Legacy(ConfigFailure),
    /// Gentle Shell answered the apply (a confirmation, applied, or not
    /// applied); the hold on writes is released.
    Applied(ProfileApply, ApplyProfileResult),
    /// The apply was refused or lost. Never a reason to switch to the files:
    /// the screen says why and nothing is retried.
    ApplyFailed(ProfileApply, ConfigFailure),
    /// Gentle Shell answered the save (saved, stale, or not saved); the hold
    /// on writes is released.
    Saved(ProfileSave, SaveProfileResult),
    /// The save was refused or lost. Never a reason to switch to the files.
    SaveFailed(ProfileSave, ConfigFailure),
}

/// The screen's view of Gentle Shell's config stores: the last state read
/// for each, and the tickets still open. Pure on purpose: requests go out
/// through a [`ConfigPort`] and answers come back through [`Self::land`].
pub(super) struct Remote<K> {
    states: HashMap<ConfigStore, ConfigState>,
    failures: HashMap<ConfigStore, ConfigFailure>,
    reads: HashMap<ConfigTicket, ConfigStore>,
    writes: HashMap<ConfigTicket, (ConfigStore, K)>,
    /// Stores being re-read after a revision conflict.
    conflicted: HashSet<ConfigStore>,
    /// Stores asked for again while a read of them was open: one more read
    /// follows that one, so its answer cannot predate the request.
    dirty: HashSet<ConfigStore>,
    /// Make default is writing the files: every write is refused.
    held: bool,
    /// The `apply_profile` request Gentle Shell has not answered yet: every
    /// write is refused until it does.
    applying: Option<(ConfigTicket, ProfileApply)>,
    /// The `save_profile` request Gentle Shell has not answered yet: every
    /// write is refused until it does.
    saving: Option<(ConfigTicket, ProfileSave)>,
}

impl<K> Remote<K> {
    pub(super) fn new() -> Self {
        Self {
            states: HashMap::new(),
            failures: HashMap::new(),
            reads: HashMap::new(),
            writes: HashMap::new(),
            conflicted: HashSet::new(),
            dirty: HashSet::new(),
            held: false,
            applying: None,
            saving: None,
        }
    }

    /// Make default starts writing the files: refuse every store write
    /// until [`Self::release`].
    pub(super) fn hold(&mut self) {
        self.held = true;
    }

    /// Make default finished (or failed): writes may go out again.
    pub(super) fn release(&mut self) {
        self.held = false;
    }

    pub(super) fn held(&self) -> bool {
        self.held
    }

    /// No read or write of `store` is open or owed: its state is the
    /// freshest this screen can know.
    pub(super) fn settled(&self, store: ConfigStore) -> bool {
        !self.reads.values().any(|reading| *reading == store)
            && !self.writes.values().any(|(writing, _)| *writing == store)
            && !self.dirty.contains(&store)
    }

    /// The last state read for `store`.
    pub(super) fn state(&self, store: ConfigStore) -> Option<&ConfigState> {
        self.states.get(&store)
    }

    /// Why the last read of `store` failed, while it has not succeeded since.
    pub(super) fn failure(&self, store: ConfigStore) -> Option<&ConfigFailure> {
        self.failures.get(&store)
    }

    /// Reads are still open.
    pub(super) fn loading(&self) -> bool {
        !self.reads.is_empty()
    }

    /// Writes are still open.
    pub(super) fn writing(&self) -> bool {
        !self.writes.is_empty()
    }

    /// An `apply_profile` request is still open.
    pub(super) fn applying(&self) -> bool {
        self.applying.is_some()
    }

    /// A `save_profile` request is still open.
    pub(super) fn saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Ask Gentle Shell to apply a saved profile. It starts only when no
    /// store write, Make default or other apply is open, and holds every
    /// store write until Gentle Shell answers, like Make default's files job.
    pub(super) fn apply(
        &mut self,
        port: &mut dyn ConfigPort,
        request: ProfileApply,
    ) -> Result<ConfigTicket, ConfigFailure> {
        if self.held {
            return Err(ConfigFailure::Held);
        }
        if self.applying.is_some() {
            return Err(ConfigFailure::Applying);
        }
        if self.saving.is_some() {
            return Err(ConfigFailure::Failure(
                "a profile save is still open".to_string(),
            ));
        }
        if self.writing() {
            return Err(ConfigFailure::Failure(
                "a profile change is still being saved".to_string(),
            ));
        }
        let ticket = port.apply(request.clone())?;
        self.applying = Some((ticket, request));
        Ok(ticket)
    }

    /// Ask Gentle Shell to save one profile (`save_profile`). Like an apply it
    /// holds every store write until Gentle Shell answers.
    pub(super) fn save(
        &mut self,
        port: &mut dyn ConfigPort,
        request: ProfileSave,
    ) -> Result<ConfigTicket, ConfigFailure> {
        if self.held {
            return Err(ConfigFailure::Held);
        }
        if self.applying.is_some() || self.saving.is_some() {
            return Err(ConfigFailure::Applying);
        }
        if self.writing() {
            return Err(ConfigFailure::Failure(
                "a profile change is still being saved".to_string(),
            ));
        }
        let ticket = port.save(request.clone())?;
        self.saving = Some((ticket, request));
        Ok(ticket)
    }

    /// Read `stores`. A store already being read is not asked twice at
    /// once: it is marked dirty, and exactly one more read follows the open
    /// one.
    pub(super) fn read(
        &mut self,
        port: &mut dyn ConfigPort,
        stores: &[ConfigStore],
    ) -> Result<(), ConfigFailure> {
        for &store in stores {
            if self.reads.values().any(|reading| *reading == store) {
                self.dirty.insert(store);
                continue;
            }
            let ticket = port.get(store)?;
            self.reads.insert(ticket, store);
        }
        Ok(())
    }

    /// Send `write` guarded by the `writeRevision` its target had when last
    /// read. A store without that target (a read-only store, or pins outside
    /// a worktree) is refused here, and one write per store is open at a
    /// time.
    pub(super) fn write(
        &mut self,
        port: &mut dyn ConfigPort,
        write: ConfigWrite,
        then: K,
    ) -> Result<ConfigTicket, ConfigFailure> {
        if self.held {
            return Err(ConfigFailure::Held);
        }
        if self.applying.is_some() || self.saving.is_some() {
            return Err(ConfigFailure::Applying);
        }
        let store = write.store();
        if self.writes.values().any(|(writing, _)| *writing == store) {
            return Err(ConfigFailure::Failure(format!(
                "another change to {store} is still being saved"
            )));
        }
        let target = write.write_target();
        let Some(expected) = self
            .states
            .get(&store)
            .and_then(|state| state.write_revision(target))
        else {
            return Err(ConfigFailure::Failure(format!(
                "{store} offers no {target} file to write here"
            )));
        };
        let ticket = port.set(write, expected.to_string())?;
        self.writes.insert(ticket, (store, then));
        Ok(ticket)
    }

    /// A ticket was answered.
    pub(super) fn land(
        &mut self,
        port: &mut dyn ConfigPort,
        ticket: ConfigTicket,
        outcome: ConfigOutcome,
    ) -> Landed<K> {
        if let Some((_, request)) = self.applying.take_if(|(open, _)| *open == ticket) {
            return match outcome {
                ConfigOutcome::Applied(result)
                    if result.profile == request.profile && result.mode == request.mode =>
                {
                    Landed::Applied(request, result)
                }
                ConfigOutcome::Failed(failure) => Landed::ApplyFailed(request, failure),
                _ => Landed::ApplyFailed(
                    request,
                    ConfigFailure::Failure("the answer to the apply did not match it".to_string()),
                ),
            };
        }
        if let Some((_, request)) = self.saving.take_if(|(open, _)| *open == ticket) {
            return match outcome {
                ConfigOutcome::Saved(result) if result.profile == request.profile => {
                    Landed::Saved(request, result)
                }
                ConfigOutcome::Failed(failure) => Landed::SaveFailed(request, failure),
                _ => Landed::SaveFailed(
                    request,
                    ConfigFailure::Failure("the answer to the save did not match it".to_string()),
                ),
            };
        }
        if let Some(store) = self.reads.remove(&ticket) {
            let landed = self.land_read(store, outcome);
            // Asked again while this read was open: one follow-up read, and
            // the screen keeps waiting for it.
            if self.dirty.remove(&store)
                && let Err(failure) = self.read(port, &[store])
            {
                self.conflicted.remove(&store);
                self.failures.insert(store, failure.clone());
                return Landed::ReadFailed(store, failure);
            }
            return landed;
        }
        let Some((store, then)) = self.writes.remove(&ticket) else {
            return Landed::Ignored;
        };
        match outcome {
            ConfigOutcome::Written(result) if result.state.store == store => {
                self.states.insert(store, result.state.clone());
                self.failures.remove(&store);
                Landed::Written(then, result)
            }
            ConfigOutcome::Written(_)
            | ConfigOutcome::Read(_)
            | ConfigOutcome::Applied(_)
            | ConfigOutcome::Saved(_)
            | ConfigOutcome::Cleared(_) => Landed::Rejected(
                then,
                ConfigFailure::Failure(format!("the answer to a {store} write did not match it")),
            ),
            ConfigOutcome::Failed(ConfigFailure::Rejected {
                code: ConfigErrorCode::RevisionConflict,
                ..
            }) => {
                // Never a retry: the fresh state is read, and the screen
                // decides again from it.
                self.conflicted.insert(store);
                if let Err(failure) = self.read(port, &[store]) {
                    self.conflicted.remove(&store);
                    self.failures.insert(store, failure);
                }
                Landed::Conflict(then, store)
            }
            ConfigOutcome::Failed(ConfigFailure::Rejected {
                code: ConfigErrorCode::ProfileApplyBusy,
                ..
            }) => Landed::Busy(then, store),
            ConfigOutcome::Failed(failure) if failure.is_legacy() => Landed::Legacy(failure),
            ConfigOutcome::Failed(failure) => Landed::Rejected(then, failure),
        }
    }

    fn land_read(&mut self, store: ConfigStore, outcome: ConfigOutcome) -> Landed<K> {
        let failure = match outcome {
            ConfigOutcome::Read(state) if state.store == store => {
                self.states.insert(store, state);
                self.failures.remove(&store);
                if self.dirty.contains(&store) {
                    // A follow-up read is owed; that one completes it.
                    return Landed::Read(store);
                }
                return if self.conflicted.remove(&store) {
                    Landed::Refreshed(store)
                } else {
                    Landed::Read(store)
                };
            }
            ConfigOutcome::Read(state) => ConfigFailure::Failure(format!(
                "asked for {store}, Gentle Shell answered {}",
                state.store
            )),
            ConfigOutcome::Written(_) => {
                ConfigFailure::Failure(format!("a {store} read was answered as a write"))
            }
            ConfigOutcome::Applied(_) | ConfigOutcome::Saved(_) | ConfigOutcome::Cleared(_) => {
                ConfigFailure::Failure(format!("a {store} read was answered as an apply"))
            }
            ConfigOutcome::Failed(failure) if failure.is_legacy() => {
                return Landed::Legacy(failure);
            }
            ConfigOutcome::Failed(failure) => failure,
        };
        self.conflicted.remove(&store);
        self.failures.insert(store, failure.clone());
        Landed::ReadFailed(store, failure)
    }

    /// Stores changed on the server: re-read each one whose revision differs
    /// from the one held (a write's own echo does not), or every one named
    /// after a gap. Stores the screen does not show are left alone.
    pub(super) fn changed(
        &mut self,
        port: &mut dyn ConfigPort,
        changes: &[ConfigChange],
    ) -> Result<(), ConfigFailure> {
        let mut stale: Vec<ConfigStore> = Vec::new();
        for change in changes
            .iter()
            .filter(|change| SCREEN_STORES.contains(&change.store))
        {
            let held = self
                .states
                .get(&change.store)
                .map(|state| state.revision.as_str());
            let moved = change.revision.is_none() || change.revision.as_deref() != held;
            if moved && !stale.contains(&change.store) {
                stale.push(change.store);
            }
        }
        self.read(port, &stale)
    }

    /// Forget every open ticket (the session went away or the screen
    /// switched to files): their answers are ignored from here on.
    pub(super) fn forget(&mut self) {
        self.reads.clear();
        self.writes.clear();
        self.conflicted.clear();
        self.dirty.clear();
        self.applying = None;
        self.saving = None;
    }
}
