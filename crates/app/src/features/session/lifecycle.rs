//! The backend's lifecycle: starting it, restarting it on the same
//! conversation (now or once the turn ends), resuming a saved session and
//! the conversation state a fresh start or switch resets.

use std::hash::{BuildHasher as _, RandomState};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::App;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use pi_rpc::PiProcess;

use pi_rpc::desktop_rpc::DesktopMethod;
use pi_rpc::extensions::RELOAD_MODELS;

use super::command_center::Refused;
use super::rpc::UNSEEN_TURN_CHECK;
use super::state::desktop::Step;
use super::state::desktop::permission::Report;
use super::state::{BackendStatus, Link, ModelsReload, Preload, Preloaded, Provisional};
use super::view;
use super::{ReadFailure, ReadOutcome, ReadRequest, ReadSupport};
use super::{SessionEvent, SessionView, attachments};
use crate::shared::language;
use gentle_core::remote_machines::{ServerTrouble, local_agent_error};
use gentle_core::transcript::{NoticeLevel, Transcript};

/// How often a tab waiting for setup looks whether it is done.
const SETUP_POLL: Duration = Duration::from_millis(500);

/// How often the Engram watcher re-probes while Engram is down: one loopback
/// GET per local tab that started while it was unreachable, none at all
/// for tabs that started with it up.
const ENGRAM_POLL: Duration = Duration::from_secs(20);

/// How often the Engram watcher re-checks while its backend is starting.
const ENGRAM_READY_POLL: Duration = Duration::from_secs(1);

/// Whether a probe answer means this tab's backend should reload now:
/// Engram answers, and it was down at this start or the backend's stored
/// status says its memory tools are disabled (an attached backend this tab
/// never started, spawned while Engram was down).
fn engram_reload_due(down_at_start: bool, memory_disabled: bool, reachable: bool) -> bool {
    reachable && (down_at_start || memory_disabled)
}

/// Whether the extension statuses say Engram's tools are disabled: the
/// stored `engram` status text gentle-engram sets when its server was
/// unreachable at load (`\u{1f9e0} memory disabled`, core's `status_target`
/// doc). No other key or text counts.
fn memory_disabled(statuses: &std::collections::BTreeMap<String, String>) -> bool {
    statuses
        .get("engram")
        .is_some_and(|status| status.contains("memory disabled"))
}

/// Whether the stored `engram` status positively reports active tools:
/// present and not disabled. Its absence says nothing yet (the status may
/// arrive after the first probe), so watching continues until it does —
/// a later disabled status then rearms recovery instead of being missed.
fn memory_status_active(statuses: &std::collections::BTreeMap<String, String>) -> bool {
    statuses.get("engram").is_some() && !memory_disabled(statuses)
}

/// The disabled-memory status a manual `/reload` reports instead of
/// restarting: this tab follows a served session (`has_served`) it did
/// not start (`!engram_owned`), and that session's stored `engram`
/// status says its memory tools are disabled. A manual reload surfaces
/// the disabled state as-is instead of restarting; automatic recovery
/// is the watcher's (`engram_apply_probe` reloads a disabled follower
/// once Engram answers — this app follows a served session in at most
/// one tab, so no owning tab remains here to do it). A follower whose
/// memory reports ready keeps the manual reload it asked for.
/// Whether this tab owns the backend a launch actually opened: a
/// restart it asked for (`!attach_served`) owns either way, and so does
/// the fallback that opens a new backend when the followed session is
/// gone at launch (`start_here` answers a fresh id, not the prior
/// served one) — that backend is this tab's own to watch and reload.
/// Only attaching to the very session that was followed
/// (`attach_served` and the same id back) stays a follower's backend.
fn engram_owned_after_launch(
    attach_served: bool,
    prior_served: Option<&str>,
    launched_id: &str,
) -> bool {
    !attach_served || prior_served != Some(launched_id)
}

fn follower_disabled_status(
    engram_owned: bool,
    has_served: bool,
    statuses: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    if engram_owned || !has_served || !memory_disabled(statuses) {
        return None;
    }
    statuses.get("engram").cloned()
}

/// The endpoint a watcher probe uses when this tab's server reported
/// one for its session: the endpoint the agent actually resolves from
/// the environment it inherited there, trimmed as the probe trims it.
/// `None` (no report — an older server, or the session not listed yet)
/// keeps the desktop-env-derived endpoint.
fn effective_probe_endpoint(reported: Option<&str>) -> Option<String> {
    reported
        .filter(|url| !url.trim().is_empty())
        .map(|url| url.trim().trim_end_matches('/').to_string())
}

/// What one Engram watcher step does next.
enum EngramProbe {
    /// Probe this folder's Engram now, at the carried endpoint when the
    /// server reported one (`None`: this desktop's environment-derived
    /// endpoint).
    Probe(crate::features::backend::Folder, Option<String>),
    /// The backend is still starting: check again shortly.
    Wait,
    /// Nothing left to watch: not a local tab, the backend stopped, or it
    /// probed reachable with active tools.
    Stop,
}

/// What a `reload_credentials` answer means for the tab.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    /// The registry was rebuilt in place: re-read the models.
    Reloaded,
    /// The backend was replaced before it answered; it read the
    /// credentials when it started.
    Restarted,
    /// Not reloaded: restart the tab, as without the method.
    Restart,
}

fn credentials_settled(outcome: &ReadOutcome) -> Settled {
    match outcome {
        ReadOutcome::CredentialsReloaded(result) if result.reloaded && !result.aborted => {
            Settled::Reloaded
        }
        ReadOutcome::Failed(ReadFailure::Dropped) => Settled::Restarted,
        _ => Settled::Restart,
    }
}

impl SessionView {
    /// Start the backend unless it was started before. Idempotent.
    pub fn ensure_started(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.started {
            return;
        }
        self.start(window, cx);
        self.animate_banner(cx);
    }

    /// Bloom the rose and write the wordmark in over
    /// [`crate::shared::banner::WRITE`]; the banner paces it.
    fn animate_banner(&mut self, cx: &mut Context<Self>) {
        self.banner_reveal = 0.0;
        self._banner_anim = cx.spawn(async move |this, cx| {
            const FRAME: Duration = Duration::from_millis(16);
            let frames = (crate::shared::banner::WRITE.as_millis() / FRAME.as_millis()) as u32;
            for frame in 1..=frames {
                cx.background_executor().timer(FRAME).await;
                crate::shared::diagnostics::tick();
                let t = frame as f32 / frames as f32;
                if this
                    .update(cx, |this, cx| {
                        this.banner_reveal = t;
                        // Only the hero shows the banner: repaint just this pane, and only then.
                        if this.hero_shown() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
    }

    /// Without Gentle Shell's `reload_credentials`, new credentials only
    /// reach a backend through a fresh runtime: restart the tab, resuming its
    /// conversation (mid-turn, once the turn ends). A tab not started yet
    /// picks them up when it starts. Packages and the Claude bridge's plan
    /// always need this restart.
    pub fn reload_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A session asleep has no agent to reload: the one its next wake
        // starts reads the settings as they are then.
        if !self.backend.started || self.asleep {
            return;
        }
        // Another agent reads none of Gentle Shell's, but lists its models.
        if self.agent.is_some() {
            self.refresh_models(cx);
            return;
        }
        if self.transcript.items.is_empty() && !self.in_turn() {
            self.start(window, cx);
        } else {
            let waiting = language::text(cx, "session.lifecycle.reload_models");
            self.restart_when_idle(&waiting, window, cx);
        }
    }

    /// A sign-in was saved (or removed): when this tab's Gentle Shell
    /// advertises `reload_credentials`, it refreshes its model registry in
    /// place (offline, mid-turn too) and the tab keeps running; otherwise,
    /// or if that reload fails, the tab restarts as before.
    pub fn reload_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.started
            && self.read_support(DesktopMethod::ReloadCredentials) == ReadSupport::Rpc
            && let Ok(ticket) = self.read(ReadRequest::ReloadCredentials, cx)
        {
            self.credentials_reload = Some(ticket);
            return;
        }
        self.reload_models(window, cx);
    }

    /// The `reload_credentials` answer, once it arrived: a reloaded
    /// registry re-reads the models it now offers; a failure restarts the
    /// tab. A replaced backend read the credentials when it started.
    pub(super) fn settle_credentials(&mut self, cx: &mut Context<Self>) {
        let Some(ticket) = self.credentials_reload else {
            return;
        };
        let Some(outcome) = self.take_read(ticket) else {
            return;
        };
        self.credentials_reload = None;
        match credentials_settled(&outcome) {
            Settled::Reloaded => self.refresh_models(cx),
            Settled::Restarted => {}
            Settled::Restart => {
                self.in_window(cx, |this, window, cx| this.reload_models(window, cx))
            }
        }
    }

    /// The model picker opened: the agent reads its `models.json` again, as
    /// Pi's own `/model` does, and the list follows. Until then, and with an
    /// agent that can't, the picker shows the last list.
    pub(super) fn want_models_reload(&mut self, cx: &mut Context<Self>) {
        match &mut self.models.reload {
            ModelsReload::Asked { again, .. } => *again = true,
            reload => *reload = ModelsReload::Wanted,
        }
        self.sync_models_reload(cx);
    }

    /// Ask for the reload the open picker wants, once the agent seems idle.
    /// Pi rebuilds its providers from the file: a turn whose provider was
    /// renamed there would fail at its next request, and another client's can
    /// start unseen. So only the command of the app's extension is asked,
    /// which looks and reads in the agent itself; never `reload_credentials`,
    /// which reads in a turn too.
    pub(super) fn sync_models_reload(&mut self, cx: &mut Context<Self>) {
        if self.models.reload != ModelsReload::Wanted || !self.asks_on_its_own() {
            return;
        }
        if !self.live.model_picker {
            self.models.reload = ModelsReload::Idle;
            return;
        }
        // Until this agent listed its commands they are the last one's, and
        // one without the command would take it for a message.
        if self.busy() || self.usage.compacting || self.desktop.step() == Step::Idle {
            return;
        }
        let command = RELOAD_MODELS.trim_start_matches('/');
        if !self.commands.iter().any(|(name, _)| name == command) {
            self.models.reload = ModelsReload::Idle;
            return;
        }
        let id = RandomState::new().hash_one(());
        self.models.reload = ModelsReload::Asked { id, again: false };
        // Its widget says how it went.
        self.run_extension_command(
            format!("{RELOAD_MODELS} {id}"),
            cx,
            move |result, this, cx| {
                if result.is_err() {
                    this.models_reload_answered(id, "failed", cx);
                }
            },
        );
    }

    /// What the agent said of the reload `id`: read the list again. One that
    /// failed leaves the list as it was, and the tab running. A `busy` agent
    /// is asked again: at the end of the turn, or shortly if the tab sees none.
    pub(super) fn models_reload_answered(&mut self, id: u64, result: &str, cx: &mut Context<Self>) {
        let asked = move |this: &Self| match this.models.reload {
            ModelsReload::Asked { id: asked, again } if asked == id => Some(again),
            _ => None,
        };
        let Some(again) = asked(self) else {
            return;
        };
        if result == "busy" {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNSEEN_TURN_CHECK).await;
                let _ = this.update(cx, |this, cx| {
                    if asked(this).is_some() {
                        this.models.reload = ModelsReload::Wanted;
                        this.sync_models_reload(cx);
                    }
                });
            })
            .detach();
            return;
        }
        self.models.reload = match again {
            true => ModelsReload::Wanted,
            false => ModelsReload::Idle,
        };
        if result == "reloaded" {
            self.refresh_models(cx);
        }
    }

    /// Start again a tab whose backend never came up (gentle-shell missing
    /// or broken, then fixed by onboarding; its folder back). Running and
    /// unstarted tabs are left alone; a backend that exited before any
    /// conversation counts.
    pub fn retry_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let never_ran = match &self.backend.status {
            BackendStatus::Failed(_) | BackendStatus::FolderMissing => true,
            BackendStatus::Exited(_) => {
                self.transcript.items.is_empty()
                    || matches!(self.backend.preload, Preload::Shown(_))
            }
            BackendStatus::Starting | BackendStatus::Ready(_) => false,
        };
        if self.backend.started && never_ran {
            self.start(window, cx);
        }
    }

    /// The "stopped" card's Restart: a backend that exited or could not
    /// start comes back on the tab's conversation. The composer is disabled
    /// while there's no backend, so this is the way back short of closing
    /// the tab.
    pub(super) fn restart_stopped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.backend.status,
            BackendStatus::Exited(_) | BackendStatus::Failed(_)
        ) {
            // A session this machine's server still runs is followed again,
            // on a fresh snapshot: restarting its agent would end its jobs
            // and helpers.
            self.attach_served = crate::features::remote::serves(self.served.as_deref(), cx);
            self.restart_backend(window, cx);
        }
    }

    /// Restart the backend in another folder; the conversation starts fresh,
    /// and a message that waited for the old one comes back. A tab that follows
    /// another machine's session goes on with it.
    pub fn change_cwd(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote.is_none() {
            self.give_back_moved(cx);
        }
        self.paths = std::sync::Arc::new(super::view::PathLookup::new(cwd.clone()));
        self.cwd = cwd;
        // A conversation still waiting to be resumed belongs to the old folder.
        self.backend.pending_session = None;
        self.backend.launching_session = None;
        self.restored_title = None;
        if self.backend.started {
            self.start(window, cx);
        } else {
            self.sync_chrome(cx);
        }
    }

    /// Gentle Shell was updated on disk: run this tab on the new version,
    /// keeping its conversation (the session file is resumed on the new
    /// backend). A tab in the middle of a turn switches when the turn ends.
    pub fn restart_for_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A tab not started yet starts on the new version anyway, and one
        // asleep has no agent to move: its next wake starts the new one. The
        // update isn't another agent's.
        if !self.backend.started || self.asleep || self.agent.is_some() {
            return;
        }
        let waiting = language::text(cx, "session.lifecycle.updated");
        self.restart_when_idle(&waiting, window, cx);
    }

    /// The backend this tab runs on, its folder and the Gentle Shell version
    /// it started with, while it runs and isn't about to restart anyway.
    pub fn running_shell(&self) -> Option<(gentle_core::backend::Backend, PathBuf, String)> {
        if !self.backend.is_ready() || self.backend.restart_pending {
            return None;
        }
        Some((
            self.runs_on.clone()?,
            self.cwd.clone(),
            self.backend.version.clone()?,
        ))
    }

    /// Gentle Shell was updated outside the app: restart onto the installed
    /// version, as [`Self::restart_for_update`], if this tab still runs
    /// `version` (it may have restarted since it was offered).
    pub fn restart_if_runs(&mut self, version: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .running_shell()
            .is_some_and(|(_, _, running)| running == version)
        {
            self.restart_for_update(window, cx);
        }
    }

    /// Say what the check of a WSL distro's Engram port found before this
    /// tab's agent started ([`crate::features::backend::engram`]).
    pub(super) fn engram_notice(
        &mut self,
        notice: crate::features::backend::engram::Notice,
        cx: &mut Context<Self>,
    ) {
        use crate::features::backend::engram::{self, Notice};
        use gentle_core::backend::Backend;
        use gentle_core::engram_port::Source;
        let text = |cx: &Context<Self>, key: &'static str| language::text(cx, key);
        let environment = |cx: &Context<Self>, distro: &str| {
            Backend::Wsl {
                distro: distro.to_string(),
            }
            .label_text(&|key| language::text(cx, key))
        };
        let tab = cx.entity().downgrade();
        let note = match notice {
            Notice::Moved {
                distro,
                taken,
                port,
            } => {
                let title = text(cx, "session.lifecycle.engram_title")
                    .replace("{environment}", &environment(cx, &distro));
                let message = text(cx, "session.lifecycle.engram_moved")
                    .replace("{taken}", &taken.to_string())
                    .replace("{port}", &port.to_string());
                let open = text(cx, "session.lifecycle.engram_open_settings");
                Notification::info(message)
                    .title(title)
                    .action(move |_, _, cx| {
                        let tab = tab.clone();
                        Button::new("engram-port-settings")
                            .label(open.clone())
                            .on_click(cx.listener(move |note, _, window, cx| {
                                let _ = tab
                                    .update(cx, |_, cx| cx.emit(super::SessionEvent::OpenRunsOn));
                                note.dismiss(window, cx);
                            }))
                    })
            }
            Notice::Taken {
                distro,
                taken,
                source,
                free,
            } => {
                let key = match source {
                    Source::Managed => "session.lifecycle.engram_taken_managed",
                    Source::Url => "session.lifecycle.engram_taken_url",
                    Source::Port => "session.lifecycle.engram_taken_port",
                    Source::Chosen => "session.lifecycle.engram_taken_chosen",
                    Source::Bundled => "session.lifecycle.engram_taken_bundled",
                };
                let title = text(cx, "session.lifecycle.engram_title_blocked")
                    .replace("{environment}", &environment(cx, &distro));
                let message = text(cx, key).replace("{taken}", &taken.to_string());
                let note = Notification::warning(message).title(title).autohide(false);
                match free {
                    None => note,
                    Some(free) => {
                        let label = text(cx, "session.lifecycle.engram_use_free")
                            .replace("{port}", &free.to_string());
                        let backend = Backend::Wsl { distro };
                        note.action(move |_, _, cx| {
                            let (tab, backend) = (tab.clone(), backend.clone());
                            Button::new("engram-port-use-free")
                                .primary()
                                .label(label.clone())
                                .on_click(cx.listener(move |note, _, window, cx| {
                                    engram::keep_chosen(&backend, free);
                                    let _ = tab.update(cx, |this, cx| this.reload(cx));
                                    note.dismiss(window, cx);
                                }))
                        })
                    }
                }
            }
        };
        self.in_window(cx, move |_, window, cx| window.push_notification(note, cx));
    }

    /// `/reload`: a fresh backend on the same conversation (picks up new
    /// extensions and settings); mid-turn it waits for the turn to end.
    /// A follower tab whose memory reports disabled does not restart the
    /// shared backend another tab started: it reports that status
    /// instead (see [`follower_disabled_status`]) — its watcher still
    /// recovers it automatically once Engram answers
    /// (`engram_apply_probe`).
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(status) = follower_disabled_status(
            self.backend.engram_owned,
            self.served.is_some(),
            &self.extension.statuses,
        ) {
            self.note(status, cx);
            return;
        }
        self.reload_restart(cx);
    }

    /// [`Self::reload`]'s restart, without its follower report. The
    /// Engram watcher's recovery does not come through here: it restarts
    /// in the probe's own update (see `engram_apply_probe`), so no later
    /// task can reopen the gap its guards just closed.
    fn reload_restart(&mut self, cx: &mut Context<Self>) {
        if self.in_turn() || !self.extension.dialogs.is_empty() {
            self.backend.restart_pending = true;
            let note = language::text(cx, "session.lifecycle.reload");
            self.note(note, cx);
            return;
        }
        self.in_window(cx, |this, window, cx| this.restart_backend(window, cx));
    }

    /// Whether this tab's Engram is this computer's, on loopback: not a
    /// tab following another machine's session, and not a WSL or command
    /// backend (whose Engram is not the one the probe would ask).
    fn engram_local(&self) -> bool {
        self.remote.is_none()
            && !matches!(
                self.runs_on,
                Some(
                    gentle_core::backend::Backend::Wsl { .. }
                        | gentle_core::backend::Backend::Command { .. }
                )
            )
    }

    /// The Engram endpoint this tab's server reported for its session
    /// (`served`), from this machine's last session list: the endpoint
    /// the agent resolves where it runs, whatever this desktop's own
    /// environment says. `None` when no report is available yet.
    fn reported_engram_endpoint(&self, cx: &App) -> Option<String> {
        let served = self.served.as_deref()?;
        let remote = crate::features::remote::get(cx)?;
        let machine = remote
            .machines()
            .iter()
            .find(|machine| machine.saved.is_this_machine())?;
        let reported = machine
            .sessions
            .iter()
            .find(|session| session.id == served)?
            .engram_url
            .as_deref()?;
        effective_probe_endpoint(Some(reported))
    }

    /// One watcher step's probe decision: probe only a ready local backend
    /// that has not answered reachable with active tools yet.
    fn engram_probe_input(&self, cx: &App) -> EngramProbe {
        if !self.engram_local() {
            return EngramProbe::Stop;
        }
        // A sleeping tab asks nothing on its own: wait (not stop) so
        // recovery resumes if the person wakes it, and never wake it here.
        if self.asleep {
            return EngramProbe::Wait;
        }
        // Starting first: this watcher starts before the session opens,
        // so a tab that does not own the backend (yet) or whose
        // not-yet-reported endpoint would fail the loopback gate must
        // wait for the start to settle instead of stopping for good
        // before the server's report can land and be rechecked.
        if matches!(self.backend.status, BackendStatus::Starting) {
            return EngramProbe::Wait;
        }
        // The tab that started this backend may auto-reload it; a
        // follower (this app follows a served session in at most one
        // tab, so no owning tab remains here) probes it too, but a
        // follower is only ever reloaded when its stored status reports
        // memory disabled (`engram_apply_probe`) — a ready follower's
        // probe settles without restarting the shared Pi. An
        // off-loopback endpoint gets no background request either: none
        // was ever authorized there. The endpoint probed is the
        // one the server reported for this session when it reported
        // one, else this desktop's environment-derived one; either is
        // gated on loopback before any background request. A reported
        // endpoint is probed through the session's own server (its own
        // token and environment) when it can be asked, keeping this
        // desktop's token only for the no-report fallback.
        let reported = self.reported_engram_endpoint(cx);
        let may_probe = match &reported {
            Some(url) => crate::features::memory::client::endpoint_url_is_loopback(url),
            None => crate::features::memory::client::endpoint_is_loopback(),
        };
        if !may_probe || (!self.backend.engram_owned && self.served.is_none()) {
            return EngramProbe::Stop;
        }
        match &self.backend.status {
            BackendStatus::Ready(_) => {
                if self.backend.engram_probed
                    && !self.backend.engram_down_at_start
                    && memory_status_active(&self.extension.statuses)
                {
                    EngramProbe::Stop
                } else {
                    let server = match &reported {
                        Some(_) => self.served.as_deref().and_then(|served| {
                            crate::features::remote::served_engram_folder(served, cx)
                        }),
                        None => None,
                    };
                    EngramProbe::Probe(
                        crate::features::memory::client::probe_folder_for(
                            reported.as_deref(),
                            server,
                            crate::features::backend::Folder::here(self.cwd.clone()),
                        ),
                        reported,
                    )
                }
            }
            _ => EngramProbe::Stop,
        }
    }

    /// Apply one probe answer. The first answer since the start seeds
    /// whether Engram was down then; a due answer (`engram_reload_due`)
    /// clears that and reloads through the usual `/reload` path (deferred
    /// mid-turn, a fresh backend that re-probes at its own load). Returns
    /// whether the watcher should keep watching.
    fn engram_apply_probe(
        &mut self,
        reachable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Rechecked after the probe's await: a backend that stopped (or
        // was replaced) meanwhile rejects the stale answer outright.
        if !self.backend.is_ready() || (!self.backend.engram_owned && self.served.is_none()) {
            return false;
        }
        // Asleep, or the first snapshot has not landed: `transcript.running`
        // is still unknown, so decide on a later probe instead of seeding
        // or reloading on a guess.
        if self.asleep || self.awaiting_workspace_snapshot {
            return true;
        }
        if !self.backend.engram_probed {
            self.backend.engram_probed = true;
            self.backend.engram_down_at_start = !reachable;
        }
        // A follower reloads only on its stored disabled status, never
        // on down-at-start alone: a ready follower settles below.
        let disabled = memory_disabled(&self.extension.statuses);
        let due = engram_reload_due(self.backend.engram_down_at_start, disabled, reachable)
            && (self.backend.engram_owned || disabled);
        if due {
            // Background work this tab can see also blocks the restart a
            // manual `/reload` would defer only for a running turn. The
            // structured job list is authoritative when seeded (the same
            // selection `job_tally` makes), not the legacy list alone.
            // A running compaction blocks too: it sets `usage.compacting`
            // without `transcript.running`, and restarting would shut the
            // backend down under it and abandon the compaction. While
            // blocked — a running job, a running turn, a running
            // compaction or an open dialog — the recovery stays pending
            // instead of borrowing the manual `restart_pending` (which
            // executes at turn settle unchecked): the watcher keeps
            // watching, and the deferred restart rechecks these
            // conditions when it executes.
            if self.any_job_running()
                || self.transcript.running
                || self.usage.compacting
                || !self.extension.dialogs.is_empty()
            {
                self.backend.engram_restart_pending = true;
                return true;
            }
            self.backend.engram_down_at_start = false;
            self.backend.engram_restart_pending = false;
            // Restart in this same update, through the window at hand,
            // for an owned tab and a disabled follower alike (the manual
            // reload's report-only follower path is not the watcher's:
            // with no owning tab left, the watcher is the recovery).
            // Queuing the restart in a later task would reopen the gap
            // the guards just closed: a turn, job, compaction or dialog
            // starting in between would be replaced unchecked.
            self.restart_backend(window, cx);
            return false;
        }
        // An unreachable answer cancels a deferred recovery: the settle
        // check that executes it never re-probes, and a later reachable
        // answer re-arms it while the watcher keeps watching.
        if !reachable {
            self.backend.engram_restart_pending = false;
        }
        let settled = self.backend.engram_probed
            && !self.backend.engram_down_at_start
            && memory_status_active(&self.extension.statuses);
        if settled {
            self.backend.engram_restart_pending = false;
        }
        !settled
    }

    /// Watch this computer's Engram after a start: probe until a backend
    /// that started while it was down (or whose stored status says its
    /// memory tools are disabled) can reload onto it now being reachable,
    /// then stop. A backend that started with Engram up seeds that on its
    /// first probe and stops without reloading.
    fn engram_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.engram_local() {
            return;
        }
        self._engram_watch = cx.spawn_in(window, async move |this, cx| {
            loop {
                let (folder, endpoint) =
                    match this.update_in(cx, |this, _, cx| this.engram_probe_input(cx)) {
                        Ok(EngramProbe::Probe(folder, endpoint)) => (folder, endpoint),
                        Ok(EngramProbe::Wait) => {
                            cx.background_executor().timer(ENGRAM_READY_POLL).await;
                            continue;
                        }
                        _ => return,
                    };
                let reachable = cx
                    .background_executor()
                    .spawn(async move {
                        crate::features::memory::client::reachable_at(&folder, endpoint.as_deref())
                    })
                    .await;
                match this.update_in(cx, |this, window, cx| {
                    this.engram_apply_probe(reachable, window, cx)
                }) {
                    Ok(true) => {
                        cx.background_executor().timer(ENGRAM_POLL).await;
                    }
                    _ => return,
                }
            }
        });
    }

    /// Switch this session to `mode`. When the backend offers
    /// `set_permission_mode`, the picker's selection is the consent and the
    /// request switches the live session over RPC (`persist: true`); the
    /// confirmed state moves only when the server answers, and a successful
    /// switch never writes the default file or restarts. A Shell without the
    /// method keeps the legacy path below.
    pub(super) fn choose_mode(
        &mut self,
        mode: gentle_core::gentle_state::PermissionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wire_mode = super::to_desktop_mode(mode);
        let applied =
            self.permission
                .set_permission_mode(self.desktop.session(), wire_mode, Some(true));
        match mode_action(applied.report.as_ref()) {
            ModeAction::Legacy if !self.is_remote() && self.agent.is_none() => {
                self.legacy_choose_mode(mode, window, cx)
            }
            _ => self.apply_permission(applied, cx),
        }
    }

    /// The legacy mode switch: save `mode` as the default and restart the
    /// backend on the same conversation (mid-turn, once the turn ends). New
    /// sessions start in it too. Used only when Gentle Desktop cannot switch
    /// the live session over RPC.
    fn legacy_choose_mode(
        &mut self,
        mode: gentle_core::gentle_state::PermissionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = pi_rpc::resolve_homes().config;
        if let Err(error) = crate::shared::gentle_state::save_default_mode(&config, mode) {
            let note = language::text(cx, "session.lifecycle.mode_not_saved");
            self.transcript
                .notice(NoticeLevel::Error, format!("{note} {error}"));
            cx.notify();
            return;
        }
        self.default_mode = Some(mode);
        if self.mode == Some(mode) {
            cx.notify();
            return;
        }
        if !self.backend.started {
            // A tab not started yet starts in the saved mode anyway.
        } else if self.transcript.items.is_empty() && !self.in_turn() {
            self.start(window, cx);
        } else {
            let waiting = mode_switch(cx, mode);
            self.restart_when_idle(&waiting, window, cx);
        }
        let mode_now = language::text(cx, "session.lifecycle.mode_now");
        let mode_name = language::text(cx, mode.label_key());
        window.push_notification(Notification::info(format!("{mode_now} {mode_name}")), cx);
        cx.notify();
    }

    /// A server that advertised `set_permission_mode` answered
    /// `unsupported_method`. Keep the legacy save+restart behavior once, but
    /// defer the restart through `restart_pending` so the batch that delivered
    /// the response finishes against the backend being replaced.
    pub(super) fn legacy_choose_mode_deferred(
        &mut self,
        mode: gentle_core::gentle_state::PermissionMode,
        cx: &mut Context<Self>,
    ) {
        let config = pi_rpc::resolve_homes().config;
        if let Err(error) = crate::shared::gentle_state::save_default_mode(&config, mode) {
            let note = language::text(cx, "session.lifecycle.mode_not_saved");
            self.transcript
                .notice(NoticeLevel::Error, format!("{note} {error}"));
            cx.notify();
            return;
        }
        self.default_mode = Some(mode);
        if self.mode == Some(mode) || !self.backend.started {
            cx.notify();
            return;
        }
        self.backend.restart_pending = true;
        let waiting = mode_switch(cx, mode);
        self.transcript.notice(NoticeLevel::Info, waiting);
        cx.notify();
    }

    /// Restart the backend on the same conversation now, or, mid-turn or with
    /// a dialog open, once that settles (`waiting` tells the user).
    fn restart_when_idle(&mut self, waiting: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_turn() || !self.extension.dialogs.is_empty() {
            self.backend.restart_pending = true;
            self.transcript.notice(NoticeLevel::Info, waiting.into());
            cx.notify();
        } else {
            self.restart_backend(window, cx);
        }
    }

    /// Whether a deferred automatic Engram restart may execute now, at
    /// turn settle: still due (down at start or tools still disabled),
    /// idle (no running turn, compaction or dialog), and no background
    /// job running in either job source. The
    /// turn-settled handler checks this instead of executing the
    /// automatic restart unchecked; while it does not hold, the watcher
    /// keeps the recovery pending and rechecks on its next probe.
    pub(super) fn engram_pending_may_restart(&self) -> bool {
        // A follower's deferred recovery rechecks its disabled status
        // too: down-at-start alone never restarts a shared Pi.
        self.backend.engram_restart_pending
            && !self.in_turn()
            && !self.usage.compacting
            && self.extension.dialogs.is_empty()
            && (self.backend.engram_down_at_start || memory_disabled(&self.extension.statuses))
            && (self.backend.engram_owned || memory_disabled(&self.extension.statuses))
            && !self.any_job_running()
    }

    /// Restart the backend if it waits for a turn or a dialog that is over;
    /// whether it did.
    pub(super) fn restart_if_due(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let due = self.restart_due();
        if due {
            self.restart_backend(window, cx);
        }
        due
    }

    pub(super) fn restart_due(&self) -> bool {
        self.backend.restart_pending && !self.in_turn() && self.extension.dialogs.is_empty()
    }

    pub(super) fn restart_backend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.backend.restart_pending = false;
        self.backend.engram_restart_pending = false;
        if let Some(path) = self.session_file() {
            self.backend.pending_session = Some(path);
        }
        self.start(window, cx);
    }

    /// Ask the backend to stop, without waiting for it; whether one was
    /// running. The app quits with this, before any tab is released.
    pub fn shutdown_backend(&self) -> bool {
        let BackendStatus::Ready(link) = &self.backend.status else {
            return false;
        };
        link.shutdown(Duration::from_secs(3));
        true
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Setup installs Gentle Shell: another agent doesn't wait for it.
        if self.remote.is_none()
            && self.agent.is_none()
            && crate::features::onboarding::setup_running(cx)
        {
            self.start_after_setup(window, cx);
            return;
        }
        // The start that follows attaches to its server's session, or asks
        // its server to restart it, and either wakes a session asleep: the
        // tab is awake from here on, and its server lists it so right after.
        self.asleep = false;
        self.waking = None;
        self.backend.after_setup = false;
        self._after_setup = Task::ready(());
        self.shutdown_backend();
        // A process of the tab's own ends here; a server's session is
        // attached again, and its snapshot tells what it got.
        if self.process().is_some() {
            self.give_back_held(cx);
        }
        self.shown_attachment = None;
        self.backend.started = true;
        self.backend.status = BackendStatus::Starting;
        self.backend.launching_session = None;
        // This start's Engram reachability is unprobed again: the watcher
        // seeds it from its first probe and reloads once Engram answers.
        self.backend.engram_probed = false;
        self.backend.engram_down_at_start = false;
        self.backend.engram_restart_pending = false;
        // This start owns the backend unless it follows one already
        // running (`attach_served`, taken again below at launch).
        self.backend.engram_owned = !self.attach_served;
        self.backend.opening = false;
        self.identity.backend_gone();
        self.history.clear();
        self.awaiting_workspace_snapshot = false;
        self.reconnecting = false;
        self.backend.stderr.clear();
        #[cfg(test)]
        if let Some(inert) = cx.try_global::<super::InertTestBackend>() {
            inert.0.set(inert.0.get() + 1);
            return;
        }
        self.engram_watch(window, cx);
        // Asked again of the new backend: until it answers, the tab runs no
        // known version.
        self.backend.version = None;
        self.backend.startup = crate::features::diagnostics::StartupClock::start();
        self.models.loaded = false;
        self.models.reload = ModelsReload::Idle;
        // This tab now has a backend of its own to ask: the previous one's
        // Desktop answers and event numbering are gone.
        self.desktop.reset();
        self.voice_detach();
        self.permission.reset(self.desktop.session());
        self.transcript = Transcript::default();
        self.markdown.clear();
        self.expanded.clear();
        self.live = view::Live::default();
        self.extension.dialogs.clear();
        self.extension.asked_before.clear();
        self.extension.statuses.clear();
        self.extension.widgets.clear();
        self.activity.agents = None;
        self.activity.run_agents = Default::default();
        self.activity.jobs.clear();
        self.activity.job_commands.clear();
        self.activity.phase = None;
        self.todo.apply(Vec::new());
        self.session_name = None;
        self.title = None;
        self.capture = None;
        self.usage.compacting = false;
        self.usage.reset_context();
        self.fork_pending = false;
        self.set_model_default(None, cx);
        if self.remote.is_some() {
            self.follow_remote(window, cx);
            return;
        }
        // A folder that's gone starts nothing: spawning there would blame
        // the launcher. The tab says so and keeps the conversation it would
        // resume for when the folder is back, never resuming it elsewhere.
        if !self.cwd.is_dir() {
            self.backend.status = BackendStatus::FolderMissing;
            self.give_back_held(cx);
            self.models.provisional = Provisional::Off;
            self._provisional = Task::ready(());
            // The replaced backend's events (its exit) no longer reach the tab.
            self._io = Task::ready(());
            self.sync_chrome(cx);
            cx.notify();
            return;
        }
        self.refresh_git(cx);
        self.read_provisional_model(cx);
        let cwd = self.cwd.clone();
        // A conversation to open goes in at launch (`--session`), not by
        // `switch_session` after: Gentle Shell treats the launch session as
        // fresh, so it starts in the saved permission mode, while a switched
        // one starts in Normal.
        let resume = self.backend.pending_session.take();
        let launched = resume.clone();
        self.backend.launching_session = launched.clone();
        // A session of this machine's server shows its file while it wakes,
        // though it is not resumed from it (it already runs there).
        let served_file = self.served_file.take();
        match resume.as_ref().or(served_file.as_ref()) {
            Some(path) => self.preload_session(path.clone(), cx),
            None => {
                self.backend.preload = Preload::Off;
                self._preload = Task::ready(());
            }
        }
        // Agent UI: the extension loads in the app's mode (a change made
        // while it starts is sent once it is ready).
        let genui_mode = crate::features::genui::mode::mode(cx);
        // Where agents' pages go, as chosen now: a change applies to the tabs
        // started (or restarted) after it.
        let env: Vec<(String, String)> = [crate::features::genui::mode::launch_env(genui_mode)]
            .into_iter()
            .chain(gentle_core::web_browsers::design_launch_env(
                crate::features::browser::external::agent_pages(cx),
                crate::platform::display::window()
                    == gentle_core::display_server::DisplayServer::Wayland,
            ))
            .collect();
        let canvas = self.canvas.clone();
        // The backend chosen when the tab first started: a restart resumes
        // its conversation there, wherever new tabs go now.
        let runs_on = self.runs_on.clone();
        let agent = self.agent;
        let served = self.served.clone();
        let attach = std::mem::take(&mut self.attach_served);
        let title = cwd
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.display().to_string());
        let folder = cwd.to_string_lossy().into_owned();
        self._io = cx.spawn_in(window, async move |this, cx| {
            let (runs_on, cwd) = match runs_on {
                Some(runs_on) => (runs_on, cwd),
                None => {
                    cx.background_executor()
                        .spawn(async move { (crate::features::backend::for_tab(&cwd), cwd) })
                        .await
                }
            };
            // This computer's agents run in its server, so they outlive the
            // app, and never in the app: a tab whose server is down says
            // why, and its Try again asks the server again. A WSL distro or
            // a container runs its agent from the app, as before.
            let here = matches!(runs_on, gentle_core::backend::Backend::Local);
            if here && let Err(why) = this_machine_up(&this, cx).await {
                let _ = this.update(cx, |this, cx| {
                    this.backend.status = BackendStatus::Failed(why);
                    this.give_back_held(cx);
                    this.backend.launching_session = None;
                    this.sync_chrome(cx);
                    cx.notify();
                });
                return;
            }
            let built = cx
                .background_executor()
                .spawn(async move {
                    // The canvas this agent works on: its extension's tools.
                    let files: Vec<(String, &std::path::Path)> = canvas
                        .as_deref()
                        .map(|file| (crate::features::canvas::AGENT_ENV.to_string(), file))
                        .into_iter()
                        .collect();
                    // A WSL distro's Engram on a port no other installation
                    // holds (asked before the distro's first agent).
                    let mut env = env;
                    env.extend(crate::features::backend::engram::launch_env(&runs_on));
                    // No Engram variables are added for a local tab: its
                    // agent keeps the endpoint its launcher/server
                    // resolved (an explicit port would disable memory on
                    // a bundled launcher), and the watcher probes the
                    // endpoint the server reports for the session.
                    // Another agent is its server's to find and start.
                    let spec = match agent {
                        Some(_) => None,
                        None => Some(crate::features::backend::launch_spec(
                            &runs_on, &cwd, &env, &files,
                        )?),
                    };
                    let resolved = std::time::Instant::now();
                    // A conversation listed from this computer's view of the
                    // backend's home reads there as the backend's path.
                    let resume = resume.map(|path| {
                        let path = path.to_string_lossy();
                        runs_on.path(&path).unwrap_or_else(|| path.into_owned())
                    });
                    // What this machine's server adds to its own launch for
                    // the tab.
                    let launch = here.then(|| served_launch(&env, &files));
                    anyhow::Ok((spec, runs_on, resume, resolved, launch))
                })
                .await;
            let (spec, runs_on, resume, resolved, launch) = match built {
                Ok(built) => built,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.backend.status = BackendStatus::Failed(format!("{error:#}"));
                        this.give_back_held(cx);
                        this.backend.launching_session = None;
                        this.sync_chrome(cx);
                        cx.notify();
                    });
                    return;
                }
            };
            let notices = crate::features::backend::engram::take_notices();
            if !notices.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    for notice in notices {
                        this.engram_notice(notice, cx);
                    }
                });
            }
            let started = match launch {
                Some(launch) => {
                    let asked = this.update(cx, |this, cx| {
                        let resume = resume.as_deref();
                        this.open_here(served.as_deref(), attach, &folder, &launch, resume, cx)
                    });
                    let started = match asked {
                        Err(_) => return,
                        Ok(Err(why)) => Err(local_agent_error(ServerTrouble::Down(&why))),
                        Ok(Ok(answer)) => match answer.recv().await {
                            Ok(started) => started
                                .map_err(|why| local_agent_error(ServerTrouble::Refused(&why))),
                            Err(_) => Err(local_agent_error(ServerTrouble::Down(
                                "its connection closed",
                            ))),
                        },
                    };
                    let id = match started {
                        Ok(id) => id,
                        Err(why) => {
                            let _ = this.update(cx, |this, cx| {
                                this.backend.status = BackendStatus::Failed(why);
                                this.give_back_held(cx);
                                this.backend.launching_session = None;
                                this.sync_chrome(cx);
                                cx.notify();
                            });
                            return;
                        }
                    };
                    // Ownership from the launch that ran: attaching to
                    // the followed session stays a follower's, but the
                    // fallback that opened a new backend here (the
                    // followed session gone at launch) is this tab's own.
                    let owned = engram_owned_after_launch(attach, served.as_deref(), &id);
                    let followed = this.update(cx, |this, cx| {
                        this.served = Some(id.clone());
                        this.backend.engram_owned = owned;
                        this.backend.opening = false;
                        crate::features::remote::follow(
                            &crate::features::remote::SessionRef {
                                machine: gentle_core::remote_machines::THIS_MACHINE.into(),
                                machine_name: "This machine".into(),
                                session: id,
                                title,
                            },
                            cx,
                        )
                    });
                    match followed {
                        Err(_) => return,
                        Ok(followed) => followed
                            .map(|(session, rx)| (Link::Remote(session), rx))
                            .map_err(anyhow::Error::msg),
                    }
                }
                None => {
                    // Only a WSL distro's or a container's agent comes here,
                    // which is always Gentle Shell.
                    let Some(mut spec) = spec.clone() else {
                        return;
                    };
                    if let Some(path) = &resume {
                        spec.args.push("--session".into());
                        spec.args.push(path.clone());
                    }
                    let spec = direct_agent_spec(&spec);
                    cx.background_executor()
                        .spawn(async move { PiProcess::spawn(&spec) })
                        .await
                        .map(|(process, rx)| (Link::Local(process), rx))
                }
            };
            let (link, rx) = match started {
                Ok(started) => started,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.backend.status = BackendStatus::Failed(format!("{error:#}"));
                        this.give_back_held(cx);
                        this.backend.launching_session = None;
                        this.sync_chrome(cx);
                        cx.notify();
                    });
                    return;
                }
            };
            let spawned_at = std::time::Instant::now();
            // The version is only shown: asked while the backend boots, not
            // before (`--version` is a cold Node start).
            let probe = {
                let runs_on = runs_on.clone();
                cx.background_executor()
                    .spawn(async move { crate::features::backend::shell_version(&runs_on, &spec?) })
            };
            let ok = this.update(cx, |this, cx| {
                this.backend.status = BackendStatus::Ready(link);
                this.backend.startup.spawned(resolved, spawned_at);
                this.runs_on = Some(runs_on);
                this.genui_mode = genui_mode;
                if let Some(path) = launched {
                    this.session_file = Some(path);
                }
                this.backend.launching_session = None;
                this.workspace_linked(cx);
                cx.notify();
            });
            if ok.is_err() {
                return;
            }
            // Owned by this task: a tab closed or restarted first never
            // gets the old backend's version.
            let version = {
                let (this, mut cx) = (this.clone(), cx.clone());
                async move {
                    let version = probe.await;
                    let _ = this.update(&mut cx, |this, cx| {
                        this.backend.version = version;
                        cx.notify();
                    });
                }
            };
            smol::future::zip(version, apply_incoming(&this, &rx, cx)).await;
        });
        self.sync_chrome(cx);
        cx.notify();
    }

    /// Ask this computer's server for its agent
    /// ([`crate::features::remote::start_here`]).
    pub(crate) fn open_here(
        &mut self,
        served: Option<&str>,
        attach: bool,
        folder: &str,
        launch: &pi_rpc::remote::relay::Launch,
        resume: Option<&str>,
        cx: &mut App,
    ) -> Result<async_channel::Receiver<Result<String, String>>, String> {
        let asked = crate::features::remote::start_here(served, attach, folder, launch, resume, cx);
        self.backend.opening = asked.is_ok();
        asked
    }

    /// Whether its agent may already run in this computer's server, in a
    /// session not known here yet: nobody could end it there.
    pub(crate) fn opening_here(&self) -> bool {
        self.backend.opening && matches!(self.backend.status, BackendStatus::Starting)
    }

    pub(super) fn workspace_linked(&mut self, cx: &mut Context<Self>) {
        // The server already asked for state and messages. A loss before
        // its snapshot would fail any requests we sent now, including a
        // queued prompt or switch, even if the attachment later recovers.
        if matches!(self.backend.status, BackendStatus::Ready(Link::Remote(_))) {
            self.awaiting_workspace_snapshot = true;
            self.remote_shown = None;
            return;
        }
        self.sync_genui_mode(cx);
        self.refresh_state(cx);
        let waiting = self.backend.pending_prompt.as_ref();
        if waiting.is_some_and(|message| !message.attached.images.is_empty()) {
            // The state asked for says whether its model takes them, and then
            // the message goes.
            self.open_pending_session(cx);
        } else {
            self.run_pending_actions(cx);
        }
    }

    fn open_pending_session(&mut self, cx: &mut Context<Self>) {
        // Kept until the switch lands, so the window saves this
        // path rather than the blank session it replaces.
        if let Some(path) = self.backend.pending_session.clone() {
            self.open_session(path, cx);
        }
    }

    pub(super) fn run_pending_actions(&mut self, cx: &mut Context<Self>) {
        self.open_pending_session(cx);
        self.run_pending_prompt(cx);
    }

    /// Send the message that waits, now that its agent can get it. Its files
    /// are looked for first, off the UI thread, and it goes on waiting. So does
    /// one with images while a session is resumed: its model decides, and its
    /// state, asked for then, comes here again.
    pub(super) fn run_pending_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(message) = &self.backend.pending_prompt else {
            return;
        };
        if !message.attached.images.is_empty() && self.backend.pending_session.is_some() {
            return;
        }
        let (id, files) = (message.id, message.attached.files.clone());
        if files.is_empty() {
            self.deliver(id, None, cx);
            return;
        }
        let check = cx
            .background_executor()
            .spawn(async move { attachments::missing_files(&files, |path| path.is_file()) });
        cx.spawn(async move |this, cx| {
            let gone = check.await;
            let _ = this.update(cx, |this, cx| {
                // Lost meanwhile, it goes once it is back.
                let lost = this.awaiting_workspace_snapshot || this.reconnecting;
                if this.stopped() {
                    let why = language::text(cx, "command_center.refused.stopped");
                    this.deliver(id, Some(why), cx);
                } else if this.link().is_some() && !lost {
                    this.deliver(id, gone, cx);
                }
            });
        })
        .detach();
    }

    /// Send the message `id`, if it is still the one that waits. It goes back
    /// when `not` says why it can't, when the tab went on to another
    /// conversation than the one it is for, and when it is unfit for the agent
    /// now that it is known. While an edit of a queued message waits it stays:
    /// it goes behind those queued again, once the edit ends. While the turn is
    /// being stopped too: the stop would take it along.
    pub(super) fn deliver(&mut self, id: u64, not: Option<String>, cx: &mut Context<Self>) {
        if not.is_none() && (self.edit_waiting() || self.live.stopping.is_some()) {
            return;
        }
        let moved = self.conversation() != self.backend.prompt_for;
        let waiting = &mut self.backend.pending_prompt;
        let Some(message) = waiting.take_if(|message| message.id == id) else {
            return;
        };
        let moved = moved.then(|| language::text(cx, "command_center.moved"));
        match not.or(moved).or_else(|| self.unfit(&message, cx)) {
            Some(why) => cx.emit(SessionEvent::Settled {
                message,
                refused: Some(Refused::Unfit(why)),
            }),
            None => self.run_from_outside(message, cx),
        }
        cx.notify();
    }

    /// Give back the message that waits: its conversation isn't the tab's now.
    pub(super) fn give_back_moved(&mut self, cx: &mut Context<Self>) {
        if let Some(message) = &self.backend.pending_prompt {
            let (id, why) = (message.id, language::text(cx, "command_center.moved"));
            self.deliver(id, Some(why), cx);
        }
    }

    /// Follow the other machine's session instead of starting a backend:
    /// its snapshot comes once its machine is connected.
    fn follow_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.remote.clone() else {
            return;
        };
        self.reconnecting = false;
        self.remote_shown = None;
        self._io = Task::ready(());
        match crate::features::remote::follow(&at, cx) {
            Ok((session, rx)) => {
                self.backend.status = BackendStatus::Ready(Link::Remote(session));
                self._io = cx.spawn_in(window, async move |this, cx| {
                    apply_incoming(&this, &rx, cx).await;
                });
            }
            Err(error) => {
                self.backend.status = BackendStatus::Failed(error);
                self.give_back_held(cx);
            }
        }
        self.sync_chrome(cx);
        cx.notify();
    }

    /// Show the agent home's default model (`settings.json`) in the model
    /// picker while the backend starts, marked provisional, instead of "No
    /// model": read off the UI thread, it shows unless `get_state` answered
    /// first, and that answer replaces it. A tab that already shows a model
    /// (a restart) keeps it until `get_state` answers, as before. Only a home
    /// this computer reads for the tab's backend counts (`backend::
    /// agent_settings`); display only, never sent to the agent.
    fn read_provisional_model(&mut self, cx: &mut Context<Self>) {
        // That default is Gentle Shell's, not another agent's.
        if self.models.current.is_some() || self.agent.is_some() {
            self.models.provisional = Provisional::Off;
            self._provisional = Task::ready(());
            return;
        }
        self.models.provisional = Provisional::Reading;
        let runs_on = self.runs_on.clone();
        let cwd = self.cwd.clone();
        self._provisional = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let runs_on =
                        runs_on.unwrap_or_else(|| crate::features::backend::for_tab(&cwd));
                    let text = crate::features::backend::agent_settings(&runs_on)?;
                    let settings = serde_json::from_str(&text).ok()?;
                    gentle_core::agent_settings::default_model(&settings)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models.provisional.read(found);
                cx.notify();
            });
        });
    }

    /// Show the conversation `path` resumes to while the backend starts:
    /// the session file is read off the UI thread and goes through the same
    /// `load_messages` as the backend's `get_messages` answer, which then
    /// replaces it. A start begun meanwhile drops the read (the task goes);
    /// a missing, unreadable or oversized file leaves the tab as it was. A
    /// backend reached through a command reads its session files on its
    /// side (`backend::read` goes through `cat` there), so its tabs wait
    /// for it as before rather than read a path this computer may not hold.
    pub(super) fn preload_session(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.backend.preload = Preload::Reading;
        let runs_on = self.runs_on.clone();
        let cwd = self.cwd.clone();
        self._preload = cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move {
                let runs_on = runs_on.unwrap_or_else(|| crate::features::backend::for_tab(&cwd));
                use gentle_core::backend::Backend;
                match runs_on {
                    Backend::Local => crate::features::sessions::server_preload(&path),
                    Backend::Wsl { .. } => crate::features::sessions::resumed_messages(&path),
                    Backend::Command { .. } => None,
                }
            });
            let Some(messages) = read.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.show_preloaded(messages, cx));
        });
    }

    /// The file's conversation, read: shown unless the backend answered
    /// `get_messages` first, or the tab already shows something (a notice)
    /// that loading it would wipe.
    pub(super) fn show_preloaded(
        &mut self,
        messages: Vec<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        if self.backend.preload != Preload::Reading
            || !self.transcript.items.is_empty()
            || messages.is_empty()
        {
            return;
        }
        let history = self.prompt_history.clone();
        let todo = self.todo.tasks.clone();
        self.apply_messages(&messages);
        self.backend.preload = Preload::Shown(Preloaded {
            messages,
            history,
            todo,
            seeded: self.prompt_history.clone(),
        });
        self.backend.startup.file_shown();
        // A tab in the background isn't drawn, which would do it.
        self.sync_view(cx);
        cx.notify();
    }

    /// Setup is installing: start once it is done. Gentle Shell's launcher
    /// sets up a home that isn't set up yet by itself when an agent starts,
    /// running the installs `gentle-shell setup` is running into the same
    /// npm folder, and two at once fail (`ENOTEMPTY`). A running backend
    /// keeps running until then.
    fn start_after_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.backend.started = true;
        self.backend.after_setup = true;
        if !self.backend.is_ready() {
            self.backend.status = BackendStatus::Starting;
        }
        self._after_setup = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(SETUP_POLL).await;
                match this.update(cx, |_, cx| crate::features::onboarding::setup_running(cx)) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => return,
                }
            }
            let _ = this.update_in(cx, |this, window, cx| this.start(window, cx));
        });
        self.sync_chrome(cx);
        cx.notify();
    }

    /// Switch to `path` as soon as the backend is ready.
    pub fn resume_when_ready(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.awaiting_workspace_snapshot && self.link().is_some() {
            self.open_session(path, cx);
        } else {
            self.backend.pending_session = Some(path);
        }
    }

    /// Forget the conversation shown, for another one on the same backend.
    pub(super) fn reset_conversation(&mut self) {
        self.conversation_read = false;
        self.interrupted = false;
        self.history.clear();
        self.transcript = Transcript::default();
        self.backend.preload = Preload::Off;
        self.markdown.clear();
        self.expanded.clear();
        self.todo.apply(Vec::new());
        self.activity.jobs.clear();
        self.activity.phase = None;
        self.session_name = None;
        self.restored_title = None;
        self.activity.agents = None;
        self.activity.run_agents = Default::default();
        self.live = view::Live::default();
        self.capture = None;
        self.usage.reset_session_stats();
        self.usage.context_latch.rearm();
    }
}

impl SessionView {
    /// Run `spec` as this tab's backend, its records applied as `start`
    /// applies a resolved one's: for tests with a stand-in backend.
    #[cfg(all(test, unix))]
    pub(crate) fn start_stand_in(
        &mut self,
        spec: &pi_rpc::LaunchSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (process, rx) = PiProcess::spawn(spec).expect("the stand-in backend starts");
        // Never the real one when it is first drawn.
        self.backend.started = true;
        // A process of the tab's own, as a custom command's.
        self.runs_on
            .get_or_insert(gentle_core::backend::Backend::Command { prefix: Vec::new() });
        self.backend.status = BackendStatus::Ready(Link::Local(process));
        self.run_pending_actions(cx);
        self._io = cx.spawn_in(window, async move |this, cx| {
            apply_incoming(&this, &rx, cx).await;
        });
    }

    /// Follow `served`, listed by this machine's server, as this tab's
    /// session: its stand-in process goes.
    #[cfg(all(test, unix))]
    pub(crate) fn follow_stand_in(
        &mut self,
        served: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = crate::features::remote::SessionRef {
            machine: gentle_core::remote_machines::THIS_MACHINE.into(),
            machine_name: "This machine".into(),
            session: served.into(),
            title: served.into(),
        };
        let (session, rx) = crate::features::remote::follow(&at, cx).unwrap();
        self.served = Some(served.into());
        self.backend.status = BackendStatus::Ready(Link::Remote(session));
        self._io = cx.spawn_in(window, async move |this, cx| {
            apply_incoming(&this, &rx, cx).await;
        });
    }

    /// Ask the stand-in backend what a real one is asked once it is up.
    #[cfg(all(test, unix))]
    pub(crate) fn ask_stand_in(&mut self, cx: &mut Context<Self>) {
        self.refresh_state(cx);
    }

    /// Write `mark` to the stand-in backend, the way answers go: whatever was
    /// sent before reaches it first. False when nothing reads it any more.
    #[cfg(all(test, unix))]
    pub(crate) fn mark(&self, mark: &str) -> bool {
        let answer = pi_rpc::UiAnswer::Value(String::new());
        self.link()
            .is_some_and(|link| link.respond_ui(mark, answer).is_ok())
    }

    /// Its model is `name`, which takes no images.
    #[cfg(all(test, unix))]
    pub(crate) fn takes_no_images(&mut self, name: &str) {
        let model =
            serde_json::json!({"provider": "p", "id": name, "name": name, "input": ["text"]});
        self.models.current = super::state::ModelInfo::parse(&model);
    }
}

/// Wait while this machine's server is still being reached (the app just
/// started; the bridge starts the server when none runs), within
/// [`THIS_MACHINE_WAIT`]: up, or what the tab says instead.
async fn this_machine_up(
    this: &WeakEntity<SessionView>,
    cx: &mut AsyncWindowContext,
) -> Result<(), String> {
    use crate::features::remote::MachineState;
    let deadline = std::time::Instant::now() + THIS_MACHINE_WAIT;
    loop {
        let state = this
            .update(cx, |_, cx| crate::features::remote::this_machine(cx))
            .ok()
            .flatten();
        let why = match state {
            Some(MachineState::Connected) => return Ok(()),
            Some(MachineState::Connecting) if std::time::Instant::now() < deadline => {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                continue;
            }
            Some(MachineState::Connecting) => ServerTrouble::NoAnswer {
                secs: THIS_MACHINE_WAIT.as_secs(),
            },
            Some(MachineState::Unreachable(why) | MachineState::Refused(why)) => {
                return Err(local_agent_error(ServerTrouble::Down(&why)));
            }
            None => ServerTrouble::Down("this machine's server isn't connected"),
        };
        return Err(local_agent_error(why));
    }
}

/// How long a tab waits for this machine's server before it says the
/// server didn't answer.
const THIS_MACHINE_WAIT: Duration = Duration::from_secs(15);

/// WSL and containers receive their variables through the inner `env` command.
/// Keep the original spec unchanged for version probes.
fn direct_agent_spec(spec: &pi_rpc::LaunchSpec) -> pi_rpc::LaunchSpec {
    let mut child = spec.clone();
    if let Some(host) = child
        .args
        .iter()
        .position(|arg| arg == "GENTLE_SHELL_INTERACTIVE_HOST=1")
    {
        child
            .args
            .insert(host + 1, "GENTLE_SHELL_GPUI_GIT_OWNER=1".into());
    }
    child
}

/// What this machine's server adds to its own launch for a local tab: the
/// tab's variables (`env`, and its canvas in `files`), the app's instance
/// record (as `features::backend::launch_spec` gives a local agent), and the
/// app's toolchain, instructions and extensions.
fn served_launch(
    env: &[(String, String)],
    files: &[(String, &std::path::Path)],
) -> pi_rpc::remote::relay::Launch {
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    let mut variables = env.to_vec();
    variables.extend(files.iter().map(|(key, file)| (key.clone(), text(file))));
    if let Some(record) = crate::platform::instance::record_path() {
        variables.push((crate::platform::instance::AGENT_ENV.into(), text(&record)));
    }
    let options = pi_rpc::LaunchOptions::current();
    pi_rpc::remote::relay::Launch {
        env: variables,
        system_prompt: options.system_prompt.as_deref().map(text),
        extensions: options.extensions.iter().map(|file| text(file)).collect(),
        path: options.extra_path.iter().map(|dir| text(dir)).collect(),
    }
}

/// Apply what the backend sends to the tab `this`, in order, until it stops
/// or the tab is gone. Each batch is applied at once; its repaint comes at
/// the stream's pace ([`crate::shared::ui::repaint_stream`]).
async fn apply_incoming(
    this: &WeakEntity<SessionView>,
    rx: &async_channel::Receiver<pi_rpc::Incoming>,
    cx: &mut AsyncWindowContext,
) {
    while let Ok(first) = rx.recv().await {
        // One update for what is already queued, as much as
        // `UPDATE_BUDGET` allows.
        let deadline = Instant::now() + UPDATE_BUDGET;
        if this
            .update_in(cx, |this, window, cx| {
                this.stream_batch(queued_until(first, rx, deadline), window, cx)
            })
            .is_err()
        {
            break;
        }
        if !rx.is_empty() {
            // A burst: let the loop handle input and draw before the rest
            // (`recv` would return at once without it).
            smol::future::yield_now().await;
        }
    }
}

/// How long one update goes on applying queued `Incoming` items. A burst
/// beyond it goes on in later updates, in order, after the event loop has
/// drawn; nothing is dropped.
const UPDATE_BUDGET: Duration = Duration::from_millis(4);

/// `first` plus what is queued behind it, in arrival order, until
/// `deadline`: each item is taken as the one before it was applied, so the
/// budget counts applying them. Whatever is not taken stays queued.
fn queued_until<T>(
    first: T,
    rx: &async_channel::Receiver<T>,
    deadline: Instant,
) -> impl Iterator<Item = T> + '_ {
    std::iter::once(first).chain(std::iter::from_fn(move || {
        if Instant::now() >= deadline {
            return None;
        }
        rx.try_recv().ok()
    }))
}

/// What one picker selection should do, from the permission slice's answer to
/// `set_permission_mode`.
enum ModeAction {
    /// Send the RPC request and wait for the server's truth: never write the
    /// default file or restart for this.
    Request,
    /// The peer does not offer the live switch: keep the legacy save+restart
    /// path once.
    Legacy,
    /// A failure (or a second in-flight selection): report, never fall back.
    Report,
}

fn mode_action(report: Option<&Report>) -> ModeAction {
    match report {
        None => ModeAction::Request,
        Some(Report::Unsupported) | Some(Report::UnsupportedMethod) => ModeAction::Legacy,
        Some(_) => ModeAction::Report,
    }
}

/// The notice a tab that switches permission mode once the turn ends shows:
/// "Permissions switch to X when the current turn ends."
fn mode_switch(cx: &App, mode: gentle_core::gentle_state::PermissionMode) -> String {
    format!(
        "{} {} {}",
        language::text(cx, "session.lifecycle.mode_switch.prefix"),
        language::text(cx, mode.label_key()),
        language::text(cx, "session.lifecycle.mode_switch.suffix")
    )
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{AuthStatus, DesktopErrorInfo, DesktopRpcError, ReloadCredentials};

    use std::time::{Duration, Instant};

    use super::{ModeAction, mode_action, queued_until};
    use super::{ReadFailure, ReadOutcome, Report, Settled, credentials_settled};

    #[test]
    fn git_owner_is_only_on_the_direct_rpc_child() {
        for prefix in [
            ["wsl.exe", "-d", "Ubuntu", "--exec"],
            ["docker", "exec", "-i", "workspace"],
        ] {
            let launch = prefix.map(str::to_string);
            let spec = pi_rpc::remote_backend(&launch, None, None, &[], |file| {
                Some(file.display().to_string())
            })
            .unwrap();
            let child = super::direct_agent_spec(&spec);
            let owner = "GENTLE_SHELL_GPUI_GIT_OWNER=1";
            assert!(!spec.args.iter().any(|arg| arg == owner));
            let env = child.args.iter().position(|arg| arg == "env").unwrap();
            let shell = child
                .args
                .iter()
                .position(|arg| arg == "gentle-shell")
                .unwrap();
            assert_eq!(
                &child.args[shell..shell + 3],
                ["gentle-shell", "--mode", "rpc"]
            );
            let vars = &child.args[env + 1..shell];
            assert!(
                vars.iter()
                    .any(|arg| arg == "GENTLE_SHELL_INTERACTIVE_HOST=1")
            );
            assert_eq!(vars.iter().filter(|arg| *arg == owner).count(), 1);
        }
        // gentle-ai's managed install names no `gentle-shell`.
        let managed = crate::features::backend::managed_at("/i");
        let launch = ["wsl.exe".to_string()];
        let spec = pi_rpc::remote_backend(&launch, Some(&managed), None, &[], |_| None).unwrap();
        let child = super::direct_agent_spec(&spec);
        let at = |wanted: &str| child.args.iter().position(|arg| arg == wanted).unwrap();
        assert!(at("env") < at("GENTLE_SHELL_GPUI_GIT_OWNER=1"));
        assert!(at("GENTLE_SHELL_GPUI_GIT_OWNER=1") < at("/i/runtime/node/bin/node"));
    }

    fn reloaded(reloaded: bool, aborted: bool) -> ReadOutcome {
        ReadOutcome::CredentialsReloaded(ReloadCredentials {
            reloaded,
            aborted,
            failed_providers: Vec::new(),
            status: AuthStatus {
                providers: Vec::new(),
                truncated: false,
            },
        })
    }

    /// Engram unreachable when the backend started (or its stored status
    /// says memory is disabled on an attached backend) and reachable now:
    /// reload once. Reachable at start with no disabled status, or still
    /// unreachable: never.
    #[test]
    fn engram_reload_due_covers_down_at_start_and_attached_disabled() {
        use super::engram_reload_due;
        // Down at start, up now: due. Still down: not due.
        assert!(engram_reload_due(true, false, true));
        assert!(!engram_reload_due(true, false, false));
        // Attached backend whose status says disabled, server up: due.
        assert!(engram_reload_due(false, true, true));
        assert!(!engram_reload_due(false, true, false));
        // Up at start, tools active: unchanged, never due.
        assert!(!engram_reload_due(false, false, true));
        assert!(!engram_reload_due(false, false, false));
    }

    /// The probe endpoint is the server-reported one when a server
    /// reports it (trimmed as base_url trims), else the desktop-env
    /// derived endpoint (None here): an absent or blank report never
    /// invents an endpoint.
    #[test]
    fn probe_endpoint_prefers_the_server_reported_endpoint() {
        use super::effective_probe_endpoint;
        assert_eq!(
            effective_probe_endpoint(Some(" http://127.0.0.1:7438/ ")),
            Some("http://127.0.0.1:7438".to_string())
        );
        assert_eq!(effective_probe_endpoint(None), None);
        assert_eq!(effective_probe_endpoint(Some("  ")), None);
    }

    /// A served launch carries no ENGRAM_* variables: the agent keeps
    /// its launcher's/server's own endpoint resolution (a bundled
    /// launcher's memory stays on), and the watcher follows the
    /// reported endpoint instead of pinning the launch.
    #[test]
    fn served_launch_carries_no_engram_variables() {
        use super::served_launch;
        let launch = served_launch(&[("GENTLE_UI_MODE".into(), "on".into())], &[]);
        assert!(
            launch
                .env
                .iter()
                .all(|(name, _)| !name.starts_with("ENGRAM_")),
            "served launch must not set ENGRAM_*: {:?}",
            launch.env
        );
    }

    /// No server report available (an older server, or this tab's
    /// session not listed yet): the watcher falls back to the
    /// desktop-env-derived probe (endpoint None), cleanly.
    #[gpui::test]
    fn engram_probe_without_a_server_report_falls_back_to_the_desktop_env(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        view.update(cx, |view, _| view.served = Some("s1".into()));
        let input = view.read_with(cx, |view, cx| view.engram_probe_input(cx));
        assert!(
            matches!(input, super::EngramProbe::Probe(_, None)),
            "no report: env-derived probe expected"
        );
        assert_eq!(starts.get(), 1);
    }

    /// Only the extension's own stored `engram` status saying memory is
    /// disabled counts; a ready status or another key's text does not.
    #[test]
    fn memory_disabled_reads_the_stored_engram_status() {
        use super::memory_disabled;
        use std::collections::BTreeMap;
        let disabled: BTreeMap<String, String> = [(
            "engram".to_string(),
            "\u{1f9e0} memory disabled".to_string(),
        )]
        .into();
        assert!(memory_disabled(&disabled));
        let ready: BTreeMap<String, String> = [(
            "engram".to_string(),
            "\u{1f9e0} shop \u{00b7} ready".to_string(),
        )]
        .into();
        assert!(!memory_disabled(&ready));
        let other: BTreeMap<String, String> =
            [("other".to_string(), "memory disabled".to_string())].into();
        assert!(!memory_disabled(&other));
        assert!(!memory_disabled(&BTreeMap::new()));
    }

    /// A headless inert tab: `start` only counts, so a reload the watcher
    /// asks for shows as one more start. Returns the starts counter.
    fn inert_tab(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui_kit::Entity<super::SessionView>,
        &mut gpui::VisualTestContext,
        std::rc::Rc<std::cell::Cell<usize>>,
    ) {
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            cx.set_global(super::super::InertTestBackend(starts.clone()));
        });
        let (view, visual) = cx.add_window_view(|window, cx| {
            let mut view = super::SessionView::new(std::env::temp_dir(), None, window, cx, false);
            // Marked started, so drawing it does not start it either: the
            // test's own `start` is the counted first start.
            view.backend.started = true;
            view
        });
        (view, visual, starts)
    }

    /// The inert tab's backend, ready on a stand-in link.
    fn mark_ready(view: &gpui_kit::Entity<super::SessionView>, cx: &mut gpui::VisualTestContext) {
        view.update(cx, |view, _| {
            let (session, _) = pi_rpc::remote::RemoteSession::new("engram-test");
            view.backend.status = crate::features::session::state::BackendStatus::Ready(
                crate::features::session::state::Link::Remote(session),
            );
        });
    }

    /// One probe answer applied to the inert tab (`true`: keep watching).
    fn apply_probe(
        view: &gpui_kit::Entity<super::SessionView>,
        cx: &mut gpui::VisualTestContext,
        reachable: bool,
    ) -> bool {
        view.update_in(cx, |view, window, cx| {
            view.engram_apply_probe(reachable, window, cx)
        })
    }

    /// The stored `engram` extension status, as an event would set it.
    fn set_engram_status(
        view: &gpui_kit::Entity<super::SessionView>,
        cx: &mut gpui::VisualTestContext,
        text: &str,
    ) {
        view.update(cx, |view, _| {
            view.extension.statuses.insert("engram".into(), text.into());
        });
    }

    /// Down at spawn: probing still-down keeps watching without restarting;
    /// the first up answer reloads exactly once (one more start). The fresh
    /// backend then probes up at its start and, once its status reports
    /// ready, watching stops without another reload.
    #[gpui::test]
    fn engram_down_at_start_reloads_once_when_the_server_comes_up(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        // First probe seeds down-at-start; still down: keep watching.
        assert!(apply_probe(&view, cx, false));
        assert_eq!(starts.get(), 1);
        assert!(apply_probe(&view, cx, false));
        assert_eq!(starts.get(), 1, "stays down must not reload");
        // Up now: exactly one reload (one more start), watching stops.
        // `reload` reaches its restart through `in_window`'s spawn.
        assert!(!apply_probe(&view, cx, true));
        cx.run_until_parked();
        assert_eq!(starts.get(), 2);
        // The restarted backend probes up at its start: no further reload,
        // and watching stops once its status says ready.
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, true), "no status yet: keep watching");
        set_engram_status(&view, cx, "\u{1f9e0} shop \u{00b7} ready");
        assert!(!apply_probe(&view, cx, true));
        assert_eq!(starts.get(), 2);
    }

    /// Up at spawn: the first probe seeds reachable; watching stops once
    /// the status reports ready, and no reload ever happens.
    #[gpui::test]
    fn engram_up_at_start_never_reloads(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, true), "no status yet: keep watching");
        set_engram_status(&view, cx, "\u{1f9e0} shop \u{00b7} ready");
        assert!(!apply_probe(&view, cx, true));
        assert_eq!(starts.get(), 1);
    }

    /// A disabled-memory status arriving after a reachable first probe
    /// rearms recovery: the next reachable answer reloads (owned backend
    /// whose extension loaded while Engram was down, status delivered late).
    #[gpui::test]
    fn engram_late_disabled_status_rearms_watching(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, true), "seeded up, status pending");
        assert_eq!(starts.get(), 1);
        set_engram_status(&view, cx, "\u{1f9e0} memory disabled");
        assert!(!apply_probe(&view, cx, true));
        cx.run_until_parked();
        assert_eq!(starts.get(), 2, "late disabled + reachable must reload");
    }

    /// Attached follower (this tab never started the backend it follows)
    /// whose stored status reports memory disabled and no owning tab
    /// remains (this app follows a served session in at most one tab):
    /// the watcher probes it on attach like an owned tab's, and the first
    /// reachable answer reloads it once Engram answers — the reopened
    /// session of issue #1245 regains its tools without a terminal. A
    /// still-unreachable answer keeps watching and never restarts.
    #[gpui::test]
    fn engram_disabled_follower_reloads_when_reachable(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update(cx, |view, _| {
            view.attach_served = true;
            view.served = Some("s1".into());
        });
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        set_engram_status(&view, cx, "\u{1f9e0} memory disabled");
        let input = view.read_with(cx, |view, cx| view.engram_probe_input(cx));
        assert!(
            matches!(input, super::EngramProbe::Probe(_, _)),
            "a disabled follower must be probed on attach"
        );
        assert!(apply_probe(&view, cx, false), "still down: keep watching");
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "still down must not reload");
        assert!(!apply_probe(&view, cx, true));
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            2,
            "reachable + disabled follower must reload once"
        );
    }

    /// Attached follower whose memory reports ready: probing may seed
    /// reachability, but no answer ever reloads the shared Pi unbidden.
    #[gpui::test]
    fn engram_ready_follower_never_reloads_unbidden(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update(cx, |view, _| {
            view.attach_served = true;
            view.served = Some("s1".into());
        });
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        set_engram_status(&view, cx, "\u{1f9e0} shop \u{00b7} ready");
        assert!(!apply_probe(&view, cx, true), "ready: watching settles");
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "a ready follower must not restart");
    }

    /// Composer `/reload` on the tab that started its backend reaches
    /// `reload()` and restarts it, even while memory reports disabled:
    /// the fresh backend is this tab's own to start.
    #[gpui::test]
    fn composer_reload_restarts_an_owned_tab(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        set_engram_status(&view, cx, "\u{1f9e0} memory disabled");
        view.update(cx, |view, cx| view.run_prompt("/reload".into(), cx));
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            2,
            "composer /reload must restart an owned tab"
        );
    }

    /// Composer `/reload` on a follower tab (this tab attaches to a
    /// served session another tab started) whose memory reports
    /// disabled: no restart of the shared Pi, and the disabled status
    /// is reported in the conversation instead.
    #[gpui::test]
    fn composer_reload_reports_memory_disabled_in_a_follower_tab(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update(cx, |view, _| {
            view.attach_served = true;
            view.served = Some("s1".into());
        });
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        set_engram_status(&view, cx, "\u{1f9e0} memory disabled");
        view.update(cx, |view, cx| view.run_prompt("/reload".into(), cx));
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "a follower must not restart shared Pi");
        view.read_with(cx, |view, _| {
            assert!(!view.backend.restart_pending);
            assert!(matches!(
                view.transcript.items.last(),
                Some(gentle_core::transcript::Item::Notice { text, .. })
                    if text == "\u{1f9e0} memory disabled"
            ));
        });
    }

    /// Composer `/reload` on a follower tab whose memory reports ready
    /// keeps its previous effect: an explicit manual reload restarts,
    /// as a terminal `/reload` on that session would. Only the
    /// disabled-memory follower above reports instead of restarting.
    #[gpui::test]
    fn composer_reload_still_restarts_a_follower_tab_with_memory_ready(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx, starts) = inert_tab(cx);
        view.update(cx, |view, _| {
            view.attach_served = true;
            view.served = Some("s1".into());
        });
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        assert_eq!(starts.get(), 1);
        mark_ready(&view, cx);
        set_engram_status(&view, cx, "\u{1f9e0} shop \u{00b7} ready");
        view.update(cx, |view, cx| view.run_prompt("/reload".into(), cx));
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            2,
            "a ready follower's manual /reload still restarts"
        );
    }

    /// Ownership follows the launch that actually ran: attaching to the
    /// followed session keeps it a follower's, but the fallback that
    /// opens a new backend (the followed session gone at launch) is
    /// this tab's own, so its watcher probes it. A restart this tab
    /// asked for (`attach` false) owns either way.
    #[test]
    fn engram_ownership_follows_the_launch_that_ran() {
        use super::engram_owned_after_launch;
        assert!(!engram_owned_after_launch(true, Some("s1"), "s1"));
        assert!(engram_owned_after_launch(true, Some("s1"), "here-3"));
        assert!(engram_owned_after_launch(false, Some("s1"), "s1"));
        assert!(engram_owned_after_launch(false, None, "here-1"));
        assert!(engram_owned_after_launch(true, None, "here-1"));
    }

    /// A probe answer landing after the backend stopped is rejected: no
    /// seeding, no reload of the stopped backend.
    #[gpui::test]
    fn engram_probe_answer_after_backend_exit_is_rejected(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        view.update(cx, |view, _| {
            view.backend.status = crate::features::session::state::BackendStatus::Exited(None);
        });
        assert!(!apply_probe(&view, cx, true));
        cx.run_until_parked();
        assert_eq!(starts.get(), 1);
        view.read_with(cx, |view, _| assert!(!view.backend.engram_probed));
    }

    /// A backend still starting waits (instead of a permanent stop) even
    /// when this tab does not own it yet: the watcher starts before the
    /// session opens, and its server report — which decides ownership
    /// and the probe endpoint — can land only while it starts. A
    /// follower then still stops once ready; starting never probes.
    #[gpui::test]
    fn engram_starting_backend_waits_before_ownership_stops_the_watcher(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx, _starts) = inert_tab(cx);
        view.update(cx, |view, _| view.attach_served = true);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        let input = view.read_with(cx, |view, cx| view.engram_probe_input(cx));
        assert!(
            matches!(input, super::EngramProbe::Wait),
            "a starting backend must wait, not stop the watcher"
        );
    }

    /// A deferred automatic recovery (reachable probe blocked by a
    /// running turn) does not survive a later unreachable probe: the
    /// settle check must not restart while Engram is still down. A later
    /// reachable probe re-arms it.
    #[gpui::test]
    fn engram_failed_probe_clears_a_deferred_restart(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false), "seeds down-at-start");
        view.update(cx, |view, _| view.transcript.running = true);
        assert!(apply_probe(&view, cx, true), "blocked: keep watching");
        view.read_with(cx, |view, _| assert!(view.backend.engram_restart_pending));
        assert!(apply_probe(&view, cx, false), "still down: keep watching");
        view.read_with(cx, |view, _| assert!(!view.backend.engram_restart_pending));
        view.update(cx, |view, _| view.transcript.running = false);
        view.read_with(cx, |view, _| assert!(!view.engram_pending_may_restart()));
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "still down must not restart at settle");
    }

    /// A pending automatic recovery does not survive the backend's exit:
    /// the batch that delivers the exit must not restart a backend the
    /// person (or the crash) stopped; it waits for a user Restart.
    #[gpui::test]
    fn engram_exit_clears_pending_recovery_without_restarting(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        view.update(cx, |view, _| {
            view.backend.engram_down_at_start = true;
            view.backend.engram_restart_pending = true;
        });
        view.update_in(cx, |view, window, cx| {
            view.handle_batch([pi_rpc::Incoming::Exited(None)], window, cx);
        });
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "an exited backend must not auto-restart");
        view.read_with(cx, |view, _| assert!(!view.backend.engram_restart_pending));
    }

    /// Asleep, or first snapshot still pending: the answer is deferred
    /// (kept watching, nothing seeded or reloaded) until the tab is awake
    /// and its running state is known.
    #[gpui::test]
    fn engram_asleep_and_snapshot_pending_defer_the_answer(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        view.update(cx, |view, _| view.asleep = true);
        assert!(apply_probe(&view, cx, false));
        view.read_with(cx, |view, _| assert!(!view.backend.engram_probed));
        view.update(cx, |view, _| {
            view.asleep = false;
            view.awaiting_workspace_snapshot = true;
        });
        assert!(apply_probe(&view, cx, false));
        view.read_with(cx, |view, _| assert!(!view.backend.engram_probed));
        assert_eq!(starts.get(), 1);
        view.update(cx, |view, _| view.awaiting_workspace_snapshot = false);
        assert!(apply_probe(&view, cx, false), "now seeds down-at-start");
        view.read_with(cx, |view, _| {
            assert!(view.backend.engram_probed);
            assert!(view.backend.engram_down_at_start);
        });
    }

    /// A running background job on the backend defers the automatic reload
    /// until it settles; the next reachable answer then reloads once.
    #[gpui::test]
    fn engram_running_job_defers_auto_reload(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false));
        view.update(cx, |view, _| {
            view.activity.jobs.push(gentle_core::gentle_state::Job {
                id: "job-1".into(),
                kind: "bash".into(),
                label: "build".into(),
                status: "running".into(),
                exit_code: None,
                output_path: None,
            });
        });
        assert!(apply_probe(&view, cx, true), "job running: keep watching");
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "must not restart under a running job");
        view.update(cx, |view, _| view.activity.jobs.clear());
        assert!(!apply_probe(&view, cx, true));
        cx.run_until_parked();
        assert_eq!(starts.get(), 2);
    }

    /// A running compaction (manual `/compact` or automatic: it sets
    /// `usage.compacting`, not `transcript.running`) also defers the
    /// automatic reload: restarting would shut the backend down under
    /// the compaction and abandon it. The recovery stays pending and
    /// the watcher keeps watching until the compaction ends.
    #[gpui::test]
    fn engram_compaction_defers_auto_reload(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false));
        view.update(cx, |view, _| view.usage.compacting = true);
        assert!(apply_probe(&view, cx, true), "compacting: keep watching");
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            1,
            "must not restart under a running compaction"
        );
        view.read_with(cx, |view, _| {
            assert!(view.backend.engram_restart_pending);
        });
        view.update(cx, |view, _| view.usage.compacting = false);
        assert!(!apply_probe(&view, cx, true));
        cx.run_until_parked();
        assert_eq!(starts.get(), 2);
    }

    /// A pending automatic recovery deferred by a running turn does not
    /// execute at settle while a compaction runs instead: the settle
    /// check omits `transcript.running` then, but the restart would
    /// still abandon the compaction.
    #[gpui::test]
    fn engram_pending_recovery_waits_for_compaction_to_end(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false));
        view.update(cx, |view, _| view.transcript.running = true);
        assert!(apply_probe(&view, cx, true), "deferred by the turn");
        view.update(cx, |view, _| {
            view.transcript.running = false;
            view.usage.compacting = true;
        });
        view.read_with(cx, |view, _| assert!(!view.engram_pending_may_restart()));
        view.update_in(cx, |view, window, cx| {
            view.handle_batch([pi_rpc::Incoming::Stderr("settled".into())], window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            1,
            "compaction running must block the pending restart"
        );
        view.update(cx, |view, _| view.usage.compacting = false);
        view.update_in(cx, |view, window, cx| {
            view.handle_batch(
                [pi_rpc::Incoming::Stderr("compact done".into())],
                window,
                cx,
            )
        });
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            2,
            "pending recovery restarts once compaction ends"
        );
    }

    /// Automatic recovery restarts in the same update whose guards passed,
    /// not in a later task: deferring through `in_window` would reopen a
    /// gap where a turn, job or dialog starting after the guards were
    /// checked is replaced by the queued restart.
    #[gpui::test]
    fn engram_recovery_restarts_without_a_deferred_gap(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false));
        assert!(!apply_probe(&view, cx, true));
        assert_eq!(
            starts.get(),
            2,
            "restart must happen inside the probe update, not a later task"
        );
    }

    /// Seed the structured desktop job list with one running job
    /// (`job-1`), as `list_jobs` would: the legacy `activity.jobs` stays
    /// empty, exactly the split the Jobs UI and `job_tally` already read.
    fn seed_structured_running_job(
        view: &gpui_kit::Entity<super::SessionView>,
        cx: &mut gpui::VisualTestContext,
    ) {
        use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
        use pi_rpc::{UiMethod, UiRequest};
        use serde_json::json;
        fn response(request_id: &str, data: serde_json::Value) -> UiRequest {
            UiRequest {
                id: "ui-1".into(),
                timeout: None,
                method: UiMethod::SetWidget {
                    key: WIDGET_KEY.into(),
                    lines: Some(vec![
                        json!({
                            "schema": SCHEMA, "kind": "response", "requestId": request_id,
                            "ok": true, "data": data,
                        })
                        .to_string(),
                    ]),
                    placement: None,
                },
            }
        }
        view.update(cx, |view, _| {
            let desktop = &mut view.desktop;
            let probe = desktop.ready(true).sends.remove(0);
            let snapshot = desktop
                .ui(&response(
                    probe.request.request_id(),
                    json!({
                        "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                        "methods": ["capabilities", "get_snapshot", "list_jobs", "list_subagents"],
                        "events": ["jobs_update", "agents_update"],
                    }),
                ))
                .sends
                .remove(0);
            desktop.ui(&response(
                snapshot.request.request_id(),
                json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
            ));
            let agents = desktop.supervision_seed().sends.remove(0);
            desktop.supervision_apply(&response(
                agents.request.request_id(),
                json!({"agents": []}),
            ));
            let list = desktop.supervision_seed().sends.remove(0);
            desktop.supervision_apply(&response(
                list.request.request_id(),
                json!({"jobs": [{"id": "job-1", "label": "build", "status": "running", "startedAt": 1}]}),
            ));
            assert!(desktop.jobs_ready());
            assert!(view.activity.jobs.is_empty());
        });
    }

    /// A running job known only to the structured list (the legacy list
    /// empty) also defers the automatic reload, with the same source
    /// selection `job_tally` uses; once no job runs there, the next
    /// reachable answer reloads once.
    #[gpui::test]
    fn engram_structured_running_job_defers_auto_reload(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false));
        seed_structured_running_job(&view, cx);
        assert!(
            apply_probe(&view, cx, true),
            "structured job running: keep watching"
        );
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            1,
            "must not restart under a running structured job"
        );
        // The tally the composer shows counts that same job as running:
        // the guard and the UI read one authoritative source.
        view.read_with(cx, |view, _| assert_eq!(view.job_tally().running, 1));
    }

    /// Automatic recovery deferred by a running turn stays pending (the
    /// watcher keeps watching, the generic manual `restart_pending` is
    /// not armed) and rechecks running jobs when the deferred restart
    /// executes at turn settle: a job started during the turn blocks it
    /// until it settles.
    #[gpui::test]
    fn engram_deferred_recovery_rechecks_jobs_at_turn_settle(cx: &mut gpui::TestAppContext) {
        let (view, cx, starts) = inert_tab(cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        mark_ready(&view, cx);
        assert!(apply_probe(&view, cx, false));
        // Turn running when Engram answers: recovery is due but deferred.
        view.update(cx, |view, _| view.transcript.running = true);
        assert!(
            apply_probe(&view, cx, true),
            "deferred by the turn: keep watching"
        );
        cx.run_until_parked();
        assert_eq!(starts.get(), 1, "no restart mid-turn");
        view.read_with(cx, |view, _| {
            assert!(
                !view.backend.restart_pending,
                "manual pending must not be armed"
            );
            assert!(
                view.backend.engram_restart_pending,
                "automatic recovery stays pending"
            );
        });
        // A background job starts during the turn; the turn then settles.
        view.update(cx, |view, _| {
            view.transcript.running = false;
            view.activity.jobs.push(gentle_core::gentle_state::Job {
                id: "job-1".into(),
                kind: "bash".into(),
                label: "build".into(),
                status: "running".into(),
                exit_code: None,
                output_path: None,
            });
        });
        view.update_in(cx, |view, window, cx| {
            view.handle_batch([pi_rpc::Incoming::Stderr("settled".into())], window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            starts.get(),
            1,
            "job started mid-turn must block the deferred restart"
        );
        // The job settles: the next batch executes the pending restart.
        view.update(cx, |view, _| view.activity.jobs.clear());
        view.update_in(cx, |view, window, cx| {
            view.handle_batch([pi_rpc::Incoming::Stderr("job done".into())], window, cx)
        });
        cx.run_until_parked();
        assert_eq!(starts.get(), 2, "pending recovery restarts once jobs clear");
    }

    /// Only a registry Gentle Shell rebuilt keeps the tab running; anything
    /// else restarts it as before, except a backend already replaced.
    #[test]
    fn only_a_reloaded_registry_spares_the_restart() {
        assert_eq!(
            credentials_settled(&reloaded(true, false)),
            Settled::Reloaded
        );
        assert_eq!(credentials_settled(&reloaded(true, true)), Settled::Restart);
        assert_eq!(
            credentials_settled(&reloaded(false, false)),
            Settled::Restart
        );
        assert_eq!(
            credentials_settled(&ReadOutcome::Failed(ReadFailure::Timeout)),
            Settled::Restart
        );
        assert_eq!(
            credentials_settled(&ReadOutcome::Failed(ReadFailure::Dropped)),
            Settled::Restarted
        );
    }

    #[test]
    fn an_update_takes_what_is_queued_in_order_while_its_budget_lasts() {
        let taken = |first, rx: &async_channel::Receiver<i32>, deadline| {
            queued_until(first, rx, deadline).collect::<Vec<_>>()
        };
        let later = Instant::now() + Duration::from_secs(60);
        let (tx, rx) = async_channel::unbounded();
        for n in 1..=4 {
            tx.try_send(n).unwrap();
        }
        assert_eq!(taken(rx.try_recv().unwrap(), &rx, later), vec![1, 2, 3, 4]);
        assert!(rx.is_empty());

        // A burst well past the old 128-item update: all of it, in order.
        for n in 0..1000 {
            tx.try_send(n).unwrap();
        }
        assert_eq!(
            taken(rx.try_recv().unwrap(), &rx, later),
            (0..1000).collect::<Vec<_>>()
        );

        // Budget spent: only the item that woke the update; the rest stays
        // queued, in order, for the next one. Nothing is dropped.
        for n in 5..=7 {
            tx.try_send(n).unwrap();
        }
        assert_eq!(taken(rx.try_recv().unwrap(), &rx, Instant::now()), vec![5]);
        assert_eq!(taken(rx.try_recv().unwrap(), &rx, later), vec![6, 7]);

        // An update that stops partway (a restart) leaves the rest queued.
        for n in 8..=11 {
            tx.try_send(n).unwrap();
        }
        let mut update = queued_until(rx.try_recv().unwrap(), &rx, later);
        assert_eq!((update.next(), update.next()), (Some(8), Some(9)));
        drop(update);
        assert_eq!(rx.len(), 2);
        assert_eq!(taken(rx.try_recv().unwrap(), &rx, later), vec![10, 11]);

        // A closed channel still yields what was queued before closing.
        tx.try_send(13).unwrap();
        tx.try_send(14).unwrap();
        drop(tx);
        assert_eq!(taken(rx.try_recv().unwrap(), &rx, later), vec![13, 14]);
    }

    #[test]
    fn a_picker_selection_requests_legacy_or_reports() {
        // No report: the RPC request goes out; never a file write or restart.
        assert!(matches!(mode_action(None), ModeAction::Request));
        // Missing capability or a server `unsupported_method` keeps the legacy
        // save+restart path once.
        assert!(matches!(
            mode_action(Some(&Report::Unsupported)),
            ModeAction::Legacy
        ));
        assert!(matches!(
            mode_action(Some(&Report::UnsupportedMethod)),
            ModeAction::Legacy
        ));
        // Every other failure is reported, never silently fallen back to.
        let failure = Report::Failure(DesktopRpcError::RequestInFlight {
            request_id: "desktop-1".into(),
        });
        assert!(matches!(mode_action(Some(&failure)), ModeAction::Report));
        let persist = Report::PersistError(DesktopErrorInfo {
            code: "readonly".into(),
            message: "nope".into(),
        });
        assert!(matches!(mode_action(Some(&persist)), ModeAction::Report));
        // Capabilities still loading, and a timeout, must report instead of
        // writing the default file or restarting through the legacy path.
        assert!(matches!(
            mode_action(Some(&Report::NotReady)),
            ModeAction::Report
        ));
        assert!(matches!(
            mode_action(Some(&Report::Timeout)),
            ModeAction::Report
        ));
    }

    /// A headless tab whose backend is `program`, reached as a command
    /// backend (its prefix), so the launch never looks for this computer's
    /// `gentle-shell`. Not started yet: marked started, so drawing it
    /// doesn't start it either.
    #[cfg(unix)]
    fn tab_on<'a>(
        program: &std::path::Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        gpui_kit::Entity<super::SessionView>,
        &'a mut gpui::VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let cwd = program.parent().unwrap().to_path_buf();
        let prefix = vec![program.to_string_lossy().into_owned()];
        cx.add_window_view(|window, cx| {
            let mut view = super::SessionView::new(cwd, None, window, cx, false);
            view.runs_on = Some(gentle_core::backend::Backend::Command { prefix });
            view.backend.started = true;
            view
        })
    }

    /// A fresh, empty temp dir for one test: the fake launcher appends to
    /// its log, so a leftover from an earlier run with this pid goes first.
    #[cfg(unix)]
    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-lifecycle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fake `gentle-shell` in `dir`, logging to `dir/log`. RPC mode starts
    /// at once and notes the tab's first command. `--version` answers
    /// `version` only once `dir/release` exists, and gives up after about
    /// 10 s, so a failed test leaves no probe behind. Anything else (the
    /// login PATH probe) fails.
    #[cfg(unix)]
    fn fake_launcher(dir: &std::path::Path, version: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;

        let program = dir.join("gentle-shell");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\ndir='{}'\ncase \" $* \" in\n\
                 *' --version ')\n\
                 i=0\n\
                 while [ ! -e \"$dir/release\" ]; do\n\
                 i=$((i + 1)); [ \"$i\" -gt 200 ] && exit 1\n\
                 sleep 0.05\n\
                 done\n\
                 echo version >> \"$dir/log\"; echo 'gentle-shell {version}' ;;\n\
                 *' --mode rpc ')\n\
                 echo rpc >> \"$dir/log\"; read -r line; echo talked >> \"$dir/log\"\n\
                 exec cat > /dev/null ;;\n\
                 *) exit 1 ;;\n\
                 esac\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    /// The lines of `dir/log` so far.
    #[cfg(unix)]
    fn log(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Whether `done` holds within 10 s: real processes and their reader
    /// threads run on their own time. Only a bound, never a pass condition.
    #[cfg(unix)]
    fn within(mut done: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            if std::time::Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        true
    }

    /// Stop the tab's backend and wait until it is gone.
    #[cfg(unix)]
    fn stop(view: &gpui_kit::Entity<super::SessionView>, cx: &mut gpui::VisualTestContext) {
        use super::BackendStatus;

        view.read_with(cx, |view, _| assert!(view.shutdown_backend()));
        let exited = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                matches!(view.backend.status, BackendStatus::Exited(_))
            })
        });
        assert!(exited, "the backend did not exit");
    }

    /// The backend starts, and the tab talks to it, while `--version` (a
    /// cold Node start) is still held; its answer still shows once released.
    #[cfg(unix)]
    #[gpui::test]
    fn the_tab_talks_to_its_backend_before_the_version_probe_ends(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("version");
        let program = fake_launcher(&dir, "9.9.9");

        // A real process: its reader threads wake the tab.
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        // The probe is released only once the tab has talked to its backend
        // (or, failing that, at the deadline, so nothing hangs).
        let release = std::thread::spawn({
            let dir = dir.clone();
            move || {
                let talked = within(|| log(&dir).iter().any(|line| line == "talked"));
                let held = !log(&dir).iter().any(|line| line == "version");
                std::fs::write(dir.join("release"), "").unwrap();
                (talked, held)
            }
        });
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        // Runs the probe too, which waits for the release.
        cx.run_until_parked();

        let (talked, held) = release.join().unwrap();
        assert!(
            talked,
            "the tab never talked to its backend while --version was held"
        );
        assert!(held);
        view.read_with(cx, |view, _| {
            assert!(matches!(view.backend.status, BackendStatus::Ready(_)));
            assert_eq!(view.backend.version.as_deref(), Some("9.9.9"));
            // The diagnostics see the spawn; the fake backend never wrote
            // or answered.
            let startup = view.resources().startup.expect("no startup steps");
            let (resolved, spawned) = (startup.resolved_ms.unwrap(), startup.spawned_ms.unwrap());
            assert!(resolved <= spawned);
            assert_eq!(
                (
                    startup.first_record_ms,
                    startup.state_ms,
                    startup.messages_ms
                ),
                (None, None, None)
            );
        });
        assert_eq!(log(&dir), ["rpc", "talked", "version"]);

        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A tab restarted onto another backend while the first one's version
    /// is on its way never shows that version: the answer belongs to the
    /// task the restart replaced.
    #[cfg(unix)]
    #[gpui::test]
    fn a_restart_drops_the_old_backends_version(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let first_dir = temp_dir("restart-a");
        let second_dir = temp_dir("restart-b");
        let first = fake_launcher(&first_dir, "1.1.1");
        let second = fake_launcher(&second_dir, "2.2.2");

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&first, cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        // The test scheduler runs a probe on this thread, in one step: step
        // until the first backend's `--version` has answered, before the tab
        // applies it.
        std::fs::write(first_dir.join("release"), "").unwrap();
        let answered = within(|| {
            cx.executor().tick();
            log(&first_dir).iter().any(|line| line == "version")
        });
        assert!(answered, "the first backend's --version never answered");
        let first_pid = view.read_with(cx, |view, _| {
            assert_eq!(view.backend.version, None);
            let BackendStatus::Ready(super::Link::Local(process)) = &view.backend.status else {
                panic!("the first backend is not running");
            };
            process.pid()
        });

        // `/reload`'s restart, onto the second launcher.
        view.update_in(cx, |view, window, cx| {
            view.runs_on = Some(gentle_core::backend::Backend::Command {
                prefix: vec![second.to_string_lossy().into_owned()],
            });
            view.restart_backend(window, cx);
        });
        std::fs::write(second_dir.join("release"), "").unwrap();
        let mut shown = Vec::new();
        let settled = within(|| {
            cx.executor().tick();
            let version = view.read_with(cx, |view, _| view.backend.version.clone());
            if !shown.contains(&version) {
                shown.push(version.clone());
            }
            version.as_deref() == Some("2.2.2")
        });
        assert!(settled, "the second backend's version never showed");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.backend.version.as_deref(), Some("2.2.2"));
        });
        assert_eq!(shown, [None, Some("2.2.2".to_string())]);

        // The first backend is gone too, not just replaced.
        let gone = within(|| {
            !std::process::Command::new("kill")
                .args(["-0", &first_pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        });
        assert!(gone, "the first backend is still running");
        stop(&view, cx);
        std::fs::remove_dir_all(&first_dir).unwrap();
        std::fs::remove_dir_all(&second_dir).unwrap();
    }

    /// An outside update's restart offer acts only on a tab still running
    /// the version it was offered for, and a restarted tab runs no known
    /// version until its new backend answers, so a second click restarts
    /// nothing.
    #[cfg(unix)]
    #[gpui::test]
    fn an_update_offer_restarts_only_tabs_still_on_its_version(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("outside-update");
        let program = fake_launcher(&dir, "1.1.1");
        std::fs::write(dir.join("release"), "").unwrap();
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        let pid = |view: &super::SessionView| match &view.backend.status {
            BackendStatus::Ready(super::Link::Local(process)) => Some(process.pid()),
            _ => None,
        };
        let known = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| view.running_shell().is_some())
        });
        assert!(known, "the tab never learned its version");
        let first = view.read_with(cx, |view, _| pid(view)).unwrap();

        view.update_in(cx, |view, window, cx| {
            view.restart_if_runs("0.0.9", window, cx)
        });
        view.read_with(cx, |view, _| assert_eq!(pid(view), Some(first)));

        view.update_in(cx, |view, window, cx| {
            view.restart_if_runs("1.1.1", window, cx);
            assert_eq!(view.running_shell(), None);
            view.restart_if_runs("1.1.1", window, cx);
        });
        let restarted = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                pid(view).is_some_and(|pid| pid != first) && view.running_shell().is_some()
            })
        });
        assert!(restarted, "the tab did not restart onto a new backend");
        let starts = || log(&dir).iter().filter(|line| *line == "rpc").count();
        assert!(within(|| starts() >= 2), "the new backend never started");
        cx.run_until_parked();
        assert_eq!(starts(), 2, "one offer restarted the tab more than once");
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// While a resume is launching, the tab exposes the conversation it is
    /// launching separately from `session_file` (which is still empty after
    /// `pending_session` is taken); the launch identity clears once the launch
    /// succeeds and `session_file` takes over.
    #[cfg(unix)]
    #[gpui::test]
    fn a_resuming_tab_keeps_its_launching_session_until_the_launch_ends(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = temp_dir("launch-session");
        let program = args_launcher(&dir);
        let conversation = dir.join("conversation.jsonl");

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| {
            view.backend.pending_session = Some(conversation.clone());
            view.start(window, cx);
            assert_eq!(view.session_file(), None);
            assert_eq!(view.launching_session(), Some(&conversation));
        });
        let started = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| view.backend.is_ready())
        });
        assert!(started, "the resuming tab never started");
        view.read_with(cx, |view, _| {
            assert_eq!(view.session_file(), Some(conversation.clone()));
            assert_eq!(view.launching_session(), None);
        });
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A resume launch abandoned without finishing (its task dropped, the
    /// backend not running) no longer reports the conversation as launching,
    /// so the open-tab checks don't count a tab that never launched it. A
    /// `shutdown_backend` during the launch does not abandon it: it only stops
    /// a running backend, and the launch still ends on its own.
    #[cfg(unix)]
    #[gpui::test]
    fn an_abandoned_resume_launch_stops_reporting_its_session(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("launch-abandoned");
        let program = args_launcher(&dir);
        let conversation = dir.join("conversation.jsonl");

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| {
            view.backend.pending_session = Some(conversation.clone());
            view.start(window, cx);
            assert_eq!(view.launching_session(), Some(&conversation));
            assert!(!view.shutdown_backend(), "nothing runs yet to shut down");
            assert_eq!(view.launching_session(), Some(&conversation));
            // The launch task goes and the tab is left with no backend.
            view._io = gpui_kit::Task::ready(());
            view.backend.status = BackendStatus::Exited(None);
            assert_eq!(view.launching_session(), None);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A failed startup clears the launch identity too, so a session that
    /// failed to launch does not stay blocked as open in its tab.
    #[cfg(unix)]
    #[gpui::test]
    fn a_failed_resume_launch_clears_its_launching_session(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("launch-fail");
        let program = dir.join("missing-gentle-shell");
        let conversation = dir.join("conversation.jsonl");

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| {
            view.backend.pending_session = Some(conversation.clone());
            view.start(window, cx);
            assert_eq!(view.launching_session(), Some(&conversation));
        });
        let failed = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                matches!(view.backend.status, BackendStatus::Failed(_))
            })
        });
        assert!(failed, "the tab with a missing launcher did not fail");
        view.read_with(cx, |view, _| {
            assert_eq!(view.launching_session(), None);
            assert_eq!(view.session_file(), None);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A backend that can't start still fails the tab with the same message.
    #[cfg(unix)]
    #[gpui::test]
    fn a_backend_that_cannot_start_fails_the_tab(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("missing");
        let program = dir.join("gentle-shell");
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        cx.run_until_parked();

        view.read_with(cx, |view, _| {
            let BackendStatus::Failed(error) = &view.backend.status else {
                panic!("the tab did not fail");
            };
            assert_eq!(
                *error,
                format!(
                    "failed to start {}: No such file or directory (os error 2)",
                    program.display()
                )
            );
            assert_eq!(view.backend.version, None);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// While setup installs, a tab starts no backend: Gentle Shell's
    /// launcher would set its home up by itself, the same installs into the
    /// same npm folder at once. Retried after an install meanwhile, the tab
    /// waits, and starts once, by itself, when setup is done.
    #[cfg(unix)]
    #[gpui::test]
    fn a_tab_waits_for_setup_to_start_its_backend(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("setup");
        let program = fake_launcher(&dir, "9.9.9");
        std::fs::write(dir.join("release"), "").unwrap();
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        // gentle-shell was missing when the tab first started.
        view.update(cx, |view, _| {
            view.backend.status = BackendStatus::Failed("not installed".into());
        });
        let setup = cx.update(|_, cx| crate::features::onboarding::hold_setup(cx));

        // Retried after the Gentle Shell step, then asked to start again.
        view.update_in(cx, |view, window, cx| {
            view.retry_start(window, cx);
            view.start(window, cx);
        });
        cx.executor().advance_clock(super::SETUP_POLL * 3);
        cx.run_until_parked();
        assert_eq!(log(&dir), Vec::<String>::new(), "started during setup");
        view.read_with(cx, |view, _| {
            assert!(matches!(view.backend.status, BackendStatus::Starting));
            assert!(view.backend.after_setup);
        });

        drop(setup);
        cx.executor().advance_clock(super::SETUP_POLL);
        let started = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| view.backend.is_ready())
        });
        assert!(started, "the tab never started once setup was done");
        // Ready means spawned; the launcher notes its start on its own time.
        let starts = || log(&dir).iter().filter(|line| *line == "rpc").count();
        assert!(within(|| starts() >= 1), "the backend never started");
        let pid = |view: &super::SessionView| match &view.backend.status {
            BackendStatus::Ready(super::Link::Local(process)) => Some(process.pid()),
            _ => None,
        };
        let first = view
            .read_with(cx, |view, _| pid(view))
            .expect("no backend process");
        cx.executor().advance_clock(super::SETUP_POLL * 3);
        cx.run_until_parked();
        // A second start would replace the process, logged or not yet.
        view.read_with(cx, |view, _| assert_eq!(pid(view), Some(first)));
        assert_eq!(starts(), 1, "one backend, started once");

        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A tab whose folder is gone starts nothing (no launcher blamed) and
    /// keeps the conversation it would resume; moved to a folder that
    /// exists, it starts there on a new conversation.
    #[cfg(unix)]
    #[gpui::test]
    fn a_tab_whose_folder_is_gone_starts_nothing_and_keeps_its_conversation(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::BackendStatus;

        let dir = temp_dir("gone");
        let program = fake_launcher(&dir, "1.0.0");
        std::fs::write(dir.join("release"), "").unwrap();
        let gone = dir.join("shop.worktrees").join("restore-me");
        let conversation = std::path::PathBuf::from("conversation.jsonl");

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| {
            view.cwd = gone.clone();
            view.backend.pending_session = Some(conversation.clone());
            view.start(window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(matches!(view.backend.status, BackendStatus::FolderMissing));
            assert_eq!(view.cwd(), &gone);
            assert_eq!(view.session_file(), Some(conversation.clone()));
        });
        assert!(
            log(&dir).is_empty(),
            "a backend started in a folder that's gone"
        );

        view.update_in(cx, |view, window, cx| {
            view.change_cwd(dir.clone(), window, cx)
        });
        let talked = within(|| {
            cx.run_until_parked();
            log(&dir).iter().any(|line| line == "talked")
        });
        assert!(talked, "the tab did not start in the folder it moved to");
        view.read_with(cx, |view, _| {
            assert!(matches!(view.backend.status, BackendStatus::Ready(_)));
            assert_eq!(view.session_file(), None);
        });
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A fake `gentle-shell` in `dir` that logs each RPC launch with its
    /// arguments, then stays up until its input closes.
    #[cfg(unix)]
    fn args_launcher(dir: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;

        let program = dir.join("gentle-shell");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\ncase \" $* \" in\n\
                 *' --mode rpc '*) echo \"rpc $*\" >> '{}/log'; exec cat > /dev/null ;;\n\
                 *) exit 1 ;;\n\
                 esac\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    /// A tab whose backend stopped after a conversation (a crash, the
    /// process killed) starts again from its "stopped" card, on the same
    /// conversation: the composer is disabled while it's stopped, so this
    /// is the only way back short of closing the tab.
    #[cfg(unix)]
    #[gpui::test]
    fn a_tab_whose_backend_stopped_restarts_on_its_conversation(cx: &mut gpui::TestAppContext) {
        use gentle_core::transcript::NoticeLevel;

        let dir = temp_dir("stopped");
        let program = args_launcher(&dir);
        let conversation = dir.join("conversation.jsonl");

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        let started = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| view.backend.is_ready())
        });
        assert!(started, "the tab never started");
        stop(&view, cx);

        view.update_in(cx, |view, window, cx| {
            view.session_file = Some(conversation.clone());
            view.transcript
                .notice(NoticeLevel::Info, "an earlier turn".into());
            view.restart_stopped(window, cx);
        });
        let resumed = within(|| {
            cx.run_until_parked();
            log(&dir)
                .iter()
                .any(|line| line.contains(&format!("--session {}", conversation.display())))
        });
        assert!(
            resumed,
            "the stopped tab did not restart on its conversation"
        );
        view.read_with(cx, |view, _| assert!(view.backend.is_ready()));
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The same card's Try again, on a backend that could not start: once
    /// what was missing is back, the tab starts.
    #[cfg(unix)]
    #[gpui::test]
    fn a_tab_whose_backend_could_not_start_tries_again(cx: &mut gpui::TestAppContext) {
        use super::BackendStatus;

        let dir = temp_dir("failed");
        let program = args_launcher(&dir);

        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        view.update_in(cx, |view, window, cx| {
            view.backend.status = BackendStatus::Failed("not installed".into());
            view.restart_stopped(window, cx);
        });
        let started = within(|| {
            cx.run_until_parked();
            log(&dir).iter().any(|line| line.starts_with("rpc "))
        });
        assert!(started, "Try again did not start the backend");
        view.read_with(cx, |view, _| assert!(view.backend.is_ready()));
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A local tab's agent runs only in this machine's server: with the
    /// server down, the tab fails saying why and starts no agent in the
    /// app. Its Try again asks the server again.
    #[cfg(unix)]
    #[gpui::test]
    fn a_local_tab_without_this_machine_s_server_fails_and_starts_no_agent(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::BackendStatus;
        use crate::features::remote::{MachineState, set_this_machine};
        use gentle_core::remote_machines::{ServerTrouble, local_agent_error, server_missing};

        let dir = temp_dir("unserved");
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&dir.join("gentle-shell"), cx);
        let missing = format!("{}.", server_missing(true));
        cx.update(|_, cx| {
            crate::features::remote::load(None, None, false, cx);
            set_this_machine(MachineState::Refused(missing.clone()), cx);
        });
        let failed_with = |expected: String, cx: &mut gpui::VisualTestContext| {
            let failed = within(|| {
                cx.run_until_parked();
                view.read_with(cx, |view, _| {
                    matches!(&view.backend.status, BackendStatus::Failed(error) if *error == expected)
                })
            });
            let status = view.read_with(cx, |view, _| match &view.backend.status {
                BackendStatus::Failed(error) => format!("failed: {error}"),
                BackendStatus::Ready(_) => "an agent started".into(),
                _ => "not failed".into(),
            });
            assert!(failed, "the tab did not fail with {expected:?}: {status}");
            view.read_with(cx, |view, _| assert!(view.process().is_none()));
        };

        view.update_in(cx, |view, window, cx| {
            view.runs_on = Some(gentle_core::backend::Backend::Local);
            view.start(window, cx);
        });
        failed_with(local_agent_error(ServerTrouble::Down(&missing)), cx);

        let down = "could not start /opt/gentle-shell-server: Permission denied (os error 13).";
        cx.update(|_, cx| set_this_machine(MachineState::Unreachable(down.into()), cx));
        view.update_in(cx, |view, window, cx| view.restart_stopped(window, cx));
        failed_with(local_agent_error(ServerTrouble::Down(down)), cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Restart on a stopped local tab follows its session again while this
    /// machine's server still runs it (a fresh snapshot); restarting its
    /// agent would end its jobs and helpers. A session whose agent failed
    /// restarts, and one the server no longer lists opens anew, as before.
    #[cfg(unix)]
    #[gpui::test]
    fn restart_follows_again_a_session_this_machine_s_server_still_runs(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::BackendStatus;
        use pi_rpc::remote::relay::{Activity, SessionInfo};
        use std::io::BufRead as _;

        // The tab resolves a launcher before it asks the server.
        if crate::features::workspace::isolated_with_shell(
            "features::session::lifecycle::tests::restart_follows_again_a_session_this_machine_s_server_still_runs",
            false,
        ) {
            return;
        }
        let dir = temp_dir("served");
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&dir.join("gentle-shell"), cx);
        cx.update(|_, cx| crate::features::remote::load(None, None, false, cx));
        let sessions = vec![
            SessionInfo::named("running", "running"),
            SessionInfo {
                activity: Some(Activity::Error),
                error: Some("the agent exited with code 1".into()),
                ..SessionInfo::named("failed", "failed")
            },
        ];
        // What the server gets when the stopped tab of `served` restarts.
        let mut restart = |served: &str| {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let connection = pi_rpc::remote::Connection::plain(
                pi_rpc::remote::Stream::Unix(ours),
                "this machine".into(),
            )
            .unwrap();
            let (sent, received) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(theirs).lines() {
                    let Ok(line) = line else { break };
                    let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                        continue;
                    };
                    // The tab's own requests to the agent don't count.
                    let kind = message["type"].as_str().unwrap_or_default();
                    if ["attach", "restart", "open"].contains(&kind) {
                        let session = message["session"].as_str().unwrap_or_default();
                        let _ = sent.send(format!("{kind} {session}").trim_end().to_string());
                    }
                }
            });
            cx.update(|_, cx| {
                crate::features::remote::serve_this_machine(connection, sessions.clone(), cx)
            });
            view.update_in(cx, |view, window, cx| {
                view.runs_on = Some(gentle_core::backend::Backend::Local);
                view.served = Some(served.into());
                view.backend.status = BackendStatus::Exited(None);
                view.restart_stopped(window, cx);
            });
            let mut asked = Vec::new();
            within(|| {
                cx.run_until_parked();
                asked.extend(received.try_iter());
                asked
                    .iter()
                    .any(|sent: &String| sent.starts_with("attach") || sent == "open")
            });
            asked
        };

        assert_eq!(restart("running"), ["attach running"]);
        assert_eq!(restart("failed"), ["restart failed", "attach failed"]);
        assert_eq!(restart("gone"), ["open"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A reopened tab (⇧⌘T) follows again the session its server keeps
    /// running hidden after the tab closed, which no list shows; once the
    /// server stopped it, the tab opens its conversation anew.
    #[cfg(unix)]
    #[gpui::test]
    fn a_reopened_tab_follows_again_the_closed_session_its_server_keeps(
        cx: &mut gpui::TestAppContext,
    ) {
        use pi_rpc::remote::relay::SessionInfo;
        use std::io::BufRead as _;

        // The tab resolves a launcher before it asks the server.
        if crate::features::workspace::isolated_with_shell(
            "features::session::lifecycle::tests::a_reopened_tab_follows_again_the_closed_session_its_server_keeps",
            false,
        ) {
            return;
        }
        let dir = temp_dir("reopened");
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&dir.join("gentle-shell"), cx);
        cx.update(|_, cx| crate::features::remote::load(None, None, false, cx));
        // What the server gets when the reopened tab of `served` starts.
        let mut reopen = |served: &str, sessions: Vec<SessionInfo>| {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let connection = pi_rpc::remote::Connection::plain(
                pi_rpc::remote::Stream::Unix(ours),
                "this machine".into(),
            )
            .unwrap();
            let (sent, received) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(theirs).lines() {
                    let Ok(line) = line else { break };
                    let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                        continue;
                    };
                    let kind = message["type"].as_str().unwrap_or_default();
                    if ["attach", "restart", "open"].contains(&kind) {
                        let session = message["session"].as_str().unwrap_or_default();
                        let _ = sent.send(format!("{kind} {session}").trim_end().to_string());
                    }
                }
            });
            cx.update(|_, cx| {
                crate::features::remote::serve_this_machine(connection, sessions, cx)
            });
            // Hidden from every list a person sees.
            let shown = cx.update(|_, cx| {
                crate::features::remote::get(cx).unwrap().machines()[0]
                    .sessions
                    .len()
            });
            assert_eq!(shown, 0);
            view.update_in(cx, |view, window, cx| {
                view.runs_on = Some(gentle_core::backend::Backend::Local);
                view.follow_served(Some(served.into()));
                view.start(window, cx);
            });
            let mut asked = Vec::new();
            within(|| {
                cx.run_until_parked();
                asked.extend(received.try_iter());
                asked
                    .iter()
                    .any(|sent: &String| sent.starts_with("attach") || sent == "open")
            });
            asked
        };

        let closed = SessionInfo {
            closed: true,
            ..SessionInfo::named("closed", "closed")
        };
        assert_eq!(reopen("closed", vec![closed]), ["attach closed"]);
        assert_eq!(reopen("closed", Vec::new()), ["open"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A tab opened on a session of this machine's server shows the
    /// conversation file the server listed for it at once, before its
    /// (sleeping) agent answers the attach.
    #[cfg(unix)]
    #[gpui::test]
    fn a_served_tab_shows_its_listed_file_while_its_agent_wakes(cx: &mut gpui::TestAppContext) {
        use std::io::BufRead as _;

        if crate::features::workspace::isolated_with_shell(
            "features::session::lifecycle::tests::a_served_tab_shows_its_listed_file_while_its_agent_wakes",
            false,
        ) {
            return;
        }
        let dir = temp_dir("served-file");
        let file = dir.join("asleep.jsonl");
        let lines = [
            serde_json::json!({"type": "session", "version": 3, "id": "asleep", "cwd": "/w",
                   "timestamp": "2026-01-01T00:00:00.000Z"}),
            serde_json::json!({"type": "message", "id": "a", "parentId": null,
                   "message": {"role": "user", "content": "from the file"}}),
        ];
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&file, text).unwrap();
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&dir.join("gentle-shell"), cx);
        cx.update(|_, cx| crate::features::remote::load(None, None, false, cx));
        // A server that takes the attach and never answers it.
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection = pi_rpc::remote::Connection::plain(
            pi_rpc::remote::Stream::Unix(ours),
            "this machine".into(),
        )
        .unwrap();
        std::thread::spawn(move || for _ in std::io::BufReader::new(theirs).lines() {});
        cx.update(|_, cx| crate::features::remote::serve_this_machine(connection, Vec::new(), cx));
        view.update_in(cx, |view, window, cx| {
            view.runs_on = Some(gentle_core::backend::Backend::Local);
            view.follow_served(Some("asleep".into()));
            view.served_file = Some(file.clone());
            view.start(window, cx);
        });
        let shown = within(|| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| !view.transcript.items.is_empty())
        });
        assert!(shown, "the listed file was not shown");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A WSL distro or a command backend still runs its agent from the
    /// app, whatever this machine's server does.
    #[cfg(unix)]
    #[gpui::test]
    fn a_command_backend_runs_its_agent_from_the_app_with_the_server_down(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::features::remote::{MachineState, set_this_machine};

        let dir = temp_dir("command-unserved");
        let program = args_launcher(&dir);
        cx.executor().allow_parking();
        let (view, cx) = tab_on(&program, cx);
        cx.update(|_, cx| {
            crate::features::remote::load(None, None, false, cx);
            set_this_machine(MachineState::Unreachable("down.".into()), cx);
        });
        view.update_in(cx, |view, window, cx| view.start(window, cx));
        let started = within(|| {
            cx.run_until_parked();
            log(&dir).iter().any(|line| line.starts_with("rpc "))
        });
        assert!(started, "the command backend did not start");
        view.read_with(cx, |view, _| assert!(view.process().is_some()));
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A stand-in backend that answers every command with success.
    #[cfg(unix)]
    fn echo_backend(dir: &std::path::Path) -> pi_rpc::LaunchSpec {
        let script = r#"while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":{}}\n' "$id"
done"#;
        pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: dir.to_path_buf(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        }
    }

    /// A local tab's request is answered through its backend, and an answer
    /// that comes after another backend replaced that one is dropped: it
    /// belongs to a conversation the tab no longer shows.
    #[cfg(unix)]
    #[gpui::test]
    fn an_answer_applies_only_while_its_backend_is_the_tabs(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;
        use std::rc::Rc;

        let dir = temp_dir("answers");
        let spec = echo_backend(&dir);
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = super::SessionView::new(dir.clone(), None, window, cx, false);
            view.start_stand_in(&spec, window, cx);
            view
        });
        let applied: Rc<RefCell<Vec<&str>>> = Rc::default();
        let ask = |name: &'static str, view: &mut super::SessionView, cx: &mut gpui::Context<_>| {
            let applied = applied.clone();
            view.request(
                serde_json::json!({"type": "echo"}),
                cx,
                move |_, result, _| {
                    assert!(result.is_ok(), "{result:?}");
                    applied.borrow_mut().push(name);
                },
            );
        };
        let settle = |cx: &mut gpui::VisualTestContext, done: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !done() {
                assert!(std::time::Instant::now() < deadline, "never answered");
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        view.update(cx, |view, cx| ask("first", view, cx));
        settle(cx, &|| applied.borrow().len() == 1);

        // The first backend stays alive, so its answer does come.
        let first = view.read_with(cx, |view, _| view.process()).unwrap();
        view.update_in(cx, |view, window, cx| {
            ask("replaced", view, cx);
            view.start_stand_in(&spec, window, cx);
        });
        // Its pipe keeps order: once this is answered, so was the request.
        smol::block_on(first.request(serde_json::json!({"type": "marker"}))).unwrap();
        cx.run_until_parked();
        view.update(cx, |view, cx| ask("second", view, cx));
        settle(cx, &|| applied.borrow().len() == 2);
        assert_eq!(*applied.borrow(), ["first", "second"]);

        first.shutdown(std::time::Duration::ZERO);
        stop(&view, cx);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
