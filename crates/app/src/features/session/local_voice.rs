//! Dictation on a tab whose session runs on another machine: the mic is
//! this computer's, so the recording and the model live here and only the
//! transcript goes into that session's composer. A voice-only
//! `gentle-shell --mode rpc` on this computer (no session) serves the
//! `voice_*` Desktop methods for the tab; the other machine's channel keeps
//! everything else and is never asked to record. Local tabs, and this
//! machine's own server tabs, dictate through their own channel as before.
//!
//! The helper starts on the first mic press, and that press runs once its
//! status arrived (the install confirmation, or the mic opening). When this
//! computer's Gentle Shell can't dictate, the press says so and nothing is
//! recorded anywhere; the next press tries again.

use std::sync::Arc;

use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use pi_rpc::desktop_rpc::{DesktopMethod, decode_widget};
use pi_rpc::{Incoming, PiProcess};
use serde_json::json;

use super::SessionView;
use super::events::{DesktopRoute, route_desktop_widget};
use super::rpc::{desktop_timeout, discovers_desktop};
use super::state::desktop::{self, Desktop, Send as DesktopSend, Step};
use crate::shared::language;

/// How long the helper may take to start and list its commands. Gentle
/// Shell loads every extension first: a Windows computer measured 11 to
/// 22 s, so the probe's own 10 s would end a start that was going to work.
const START_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

/// This computer's dictation for one remote tab.
pub(super) struct LocalVoice {
    /// Its own channel: only the probe and the voice slice are used.
    desktop: Desktop,
    /// The helper, once spawned; dropping it stops it.
    process: Option<Arc<PiProcess>>,
    /// The first press asked for the helper; until it can't dictate.
    started: bool,
    /// A press is waiting for the helper's first status.
    toggle_owed: bool,
    /// The spawn, its command listing and its incoming records.
    _io: Task<()>,
    /// What would have gone to the helper under [`super::InertTestBackend`].
    #[cfg(test)]
    pub(super) sent: Vec<DesktopSend>,
}

impl LocalVoice {
    fn new() -> Self {
        Self {
            desktop: Desktop::default(),
            process: None,
            started: false,
            toggle_owed: false,
            _io: Task::ready(()),
            #[cfg(test)]
            sent: Vec::new(),
        }
    }

    /// Back to before the first press. The channel's reset keeps its
    /// generations advancing, so a late timer or answer from the old helper
    /// matches nothing.
    fn reset(&mut self) {
        self.desktop.reset();
        self.process = None;
        self.started = false;
        self.toggle_owed = false;
        self._io = Task::ready(());
    }

    /// Whether this computer's Gentle Shell answered that it can't dictate:
    /// no Desktop extension or an unreadable probe, no voice domain, or a
    /// status read that failed.
    fn cannot_dictate(&self) -> bool {
        let voice = self.desktop.voice();
        match self.desktop.step() {
            Step::Unavailable => true,
            Step::Ready => !voice.supported() || voice.failed(),
            _ => false,
        }
    }
}

impl SessionView {
    /// A tab following `machine`'s session dictates on this computer unless
    /// that machine is this one.
    pub(super) fn local_voice_for(machine: &str) -> Option<LocalVoice> {
        (machine != gentle_core::remote_machines::THIS_MACHINE).then(LocalVoice::new)
    }

    /// The channel whose voice slice the composer's mic uses.
    pub(super) fn voice_desktop(&self) -> &Desktop {
        match &self.local_voice {
            Some(local) => &local.desktop,
            None => &self.desktop,
        }
    }

    /// [`Self::voice_desktop`], to act on.
    pub(super) fn voice_desktop_mut(&mut self) -> &mut Desktop {
        match &mut self.local_voice {
            Some(local) => &mut local.desktop,
            None => &mut self.desktop,
        }
    }

    /// Whether a press must first bring up this computer's dictation: a
    /// remote tab whose helper has no usable voice yet. Its idle mic shows
    /// meanwhile.
    pub(super) fn voice_waits_here(&self) -> bool {
        self.local_voice
            .as_ref()
            .is_some_and(|local| !local.desktop.voice().available())
    }

    /// Whether a press is waiting for this computer's dictation to answer.
    pub(super) fn voice_press_waits(&self) -> bool {
        self.local_voice
            .as_ref()
            .is_some_and(|local| local.toggle_owed)
    }

    /// The press on a remote tab before this computer's dictation is up:
    /// start the helper once, and run the press when its status arrives.
    pub(super) fn local_voice_press(&mut self, cx: &mut Context<Self>) {
        // Not a project: nothing it writes beside itself lands in one, or
        // in the home folder.
        let folder = std::env::temp_dir();
        let Some(local) = &mut self.local_voice else {
            return;
        };
        local.toggle_owed = true;
        if local.started {
            return;
        }
        local.started = true;
        #[cfg(test)]
        if cx.try_global::<super::InertTestBackend>().is_some() {
            return;
        }
        local._io = cx.spawn(async move |this, cx| {
            let spawned = cx
                .background_executor()
                .spawn(async move {
                    // No session: this process only serves the mic.
                    let mut spec = pi_rpc::resolve_backend(&folder)?;
                    spec.args.push("--no-session".into());
                    // Only the mic: setting Gentle Shell up is the app's and
                    // its tabs' job, and would outlast the start's deadline.
                    spec.env
                        .push(("GENTLE_SHELL_NO_AUTO_SETUP".into(), "1".into()));
                    PiProcess::spawn(&spec)
                })
                .await;
            let (process, rx) = match spawned {
                Ok(spawned) => spawned,
                Err(_) => {
                    let _ = this.update(cx, |this, cx| this.local_voice_lost(cx));
                    return;
                }
            };
            // As the tab's own backend: the Desktop prompt is sent only to a
            // Gentle Shell that lists its command.
            let commands = process.request(json!({"type": "get_commands"}));
            let kept = this.update(cx, |this, _| {
                if let Some(local) = &mut this.local_voice {
                    local.process = Some(process);
                }
            });
            if kept.is_err() {
                return;
            }
            let listed = {
                let (this, mut cx) = (this.clone(), cx.clone());
                // Bounded: a helper that never answers can't dictate. This
                // task belongs to this attempt (a reset drops it), so its
                // timer never ends a newer one.
                let deadline = cx.background_executor().timer(START_DEADLINE);
                async move {
                    let answered = smol::future::or(async { Some(commands.await) }, async {
                        deadline.await;
                        None
                    })
                    .await;
                    let _ = this.update(&mut cx, |this, cx| match answered {
                        Some(result) => {
                            let result = result.map(|response| response.data);
                            this.local_voice_ready(discovers_desktop(&result), cx)
                        }
                        None => this.local_voice_lost(cx),
                    });
                }
            };
            let incoming = async move {
                while let Ok(item) = rx.recv().await {
                    if this
                        .update(cx, |this, cx| this.local_voice_incoming(item, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            };
            smol::future::zip(listed, incoming).await;
        });
    }

    /// Esc while a press waits: the press is dropped, so nothing opens when
    /// the helper answers. The helper keeps starting, for the next press.
    /// Whether a press was waiting.
    pub(super) fn local_voice_drop_press(&mut self, cx: &mut Context<Self>) -> bool {
        let dropped = self
            .local_voice
            .as_mut()
            .is_some_and(|local| std::mem::take(&mut local.toggle_owed));
        if dropped {
            cx.notify();
        }
        dropped
    }

    /// This computer's Gentle Shell listed (or did not list) the Desktop
    /// command: probe it, or say it can't dictate.
    pub(super) fn local_voice_ready(&mut self, registered: bool, cx: &mut Context<Self>) {
        let Some(local) = &mut self.local_voice else {
            return;
        };
        // Its report is the press's: said once, in `local_voice_lost`.
        let applied = local.desktop.ready(registered);
        self.send_voice(applied.sends, cx);
        self.local_voice_settle(cx);
    }

    /// One record from this computer's Gentle Shell: Desktop records go to
    /// its channel, the voice ones into the composer as on a local tab.
    pub(super) fn local_voice_incoming(&mut self, item: Incoming, cx: &mut Context<Self>) {
        match item {
            Incoming::Ui(request) if desktop::is_desktop_widget(&request) => {
                let Some(local) = &mut self.local_voice else {
                    return;
                };
                let decoded = decode_widget(&request);
                let pending = local.desktop.session().pending().map(|(_, method)| method);
                match route_desktop_widget(&decoded, pending) {
                    DesktopRoute::Voice => {
                        let applied = local.desktop.voice_apply_decoded(decoded);
                        if matches!(
                            applied.report,
                            Some(desktop::voice::Report::OutOfOrderSequence)
                        ) {
                            let sends = local.desktop.resync();
                            self.send_voice(sends, cx);
                        } else {
                            self.apply_voice(applied, cx);
                        }
                    }
                    // The probe and sequencing; nothing else is asked of it.
                    _ => {
                        let applied = local.desktop.ui_decoded(decoded);
                        self.send_voice(applied.sends, cx);
                    }
                }
                self.sync_voice(cx);
                self.local_voice_settle(cx);
            }
            Incoming::Exited(_) => {
                self.local_voice_lost(cx);
                self.voice_detach();
            }
            _ => {}
        }
        cx.notify();
    }

    /// Hand voice requests to whoever serves the mic: the tab's own channel,
    /// or this computer's Gentle Shell on a remote tab, guarded by the same
    /// timers.
    pub(super) fn send_voice(&mut self, sends: Vec<DesktopSend>, cx: &mut Context<Self>) {
        if self.local_voice.is_none() {
            self.send_desktop(sends, cx);
            return;
        }
        for send in sends {
            self.send_one_local_voice(send, cx);
        }
    }

    fn send_one_local_voice(&mut self, send: DesktopSend, cx: &mut Context<Self>) {
        let Some(local) = &mut self.local_voice else {
            return;
        };
        let generation = send.generation;
        let method = send.request.method();
        let Some(process) = local.process.clone() else {
            #[cfg(test)]
            if cx.try_global::<super::InertTestBackend>().is_some() {
                local.sent.push(send);
                return;
            }
            // Nothing here to answer: drop it like a timeout.
            self.local_voice_expire(generation, method, cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(desktop_timeout(method))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.local_voice_expire(generation, method, cx)
            });
        })
        .detach();
        let response = process.request(send.request.prompt_command());
        cx.spawn(async move |this, cx| {
            let handled = response
                .await
                .is_ok_and(|response| response.data["disposition"] == "handled");
            let _ = this.update(cx, |this, cx| {
                this.local_voice_outer(generation, method, handled, cx);
            });
        })
        .detach();
    }

    /// A helper request's timer fired: its slice drops it if still pending.
    pub(super) fn local_voice_expire(
        &mut self,
        generation: u64,
        method: DesktopMethod,
        cx: &mut Context<Self>,
    ) {
        let Some(local) = &mut self.local_voice else {
            return;
        };
        if is_voice(method) {
            let applied = local.desktop.voice_expire(generation);
            self.apply_voice(applied, cx);
        } else {
            let probing = local.desktop.step() != Step::Idle;
            let sends = local.desktop.expire(generation);
            self.send_voice(sends, cx);
            self.local_voice_probe_dropped(probing, cx);
        }
        self.sync_voice(cx);
        self.local_voice_settle(cx);
    }

    /// The helper answered a request's outer prompt.
    pub(super) fn local_voice_outer(
        &mut self,
        generation: u64,
        method: DesktopMethod,
        handled: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(local) = &mut self.local_voice else {
            return;
        };
        if is_voice(method) {
            let applied = local.desktop.voice_outer(generation, handled);
            self.apply_voice(applied, cx);
        } else {
            let probing = local.desktop.step() != Step::Idle;
            let applied = local.desktop.outer(generation, handled);
            self.send_voice(applied.sends, cx);
            self.local_voice_probe_dropped(probing, cx);
        }
        self.sync_voice(cx);
        self.local_voice_settle(cx);
    }

    /// A dropped probe leaves the channel idle: this computer can't dictate.
    /// `probing` is whether the channel was probing before the timer or
    /// answer, so one from a lost helper never ends a newer attempt.
    fn local_voice_probe_dropped(&mut self, probing: bool, cx: &mut Context<Self>) {
        if probing
            && self
                .local_voice
                .as_ref()
                .is_some_and(|local| local.started && local.desktop.step() == Step::Idle)
        {
            self.local_voice_lost(cx);
        }
    }

    /// Run the waiting press once this computer's voice is up, or give up
    /// when its Gentle Shell can't dictate.
    fn local_voice_settle(&mut self, cx: &mut Context<Self>) {
        let Some(local) = &mut self.local_voice else {
            return;
        };
        if !local.started {
            return;
        }
        if local.desktop.voice().available() {
            if std::mem::take(&mut local.toggle_owed) {
                self.toggle_voice(cx);
            }
        } else if local.cannot_dictate() {
            self.local_voice_lost(cx);
        }
    }

    /// This computer's dictation is gone or can't start: back to before the
    /// first press, and a waiting press says why. The other machine is never
    /// asked instead.
    fn local_voice_lost(&mut self, cx: &mut Context<Self>) {
        let Some(local) = &mut self.local_voice else {
            return;
        };
        let owed = local.toggle_owed;
        local.reset();
        if owed {
            let message = language::text(cx, "session.voice.error.local_unavailable");
            self.toast(Notification::warning(message), cx);
        }
        cx.notify();
    }

    /// Ask this computer's helper to stop (the app quits).
    pub(super) fn shutdown_local_voice(&self) -> bool {
        let Some(process) = self
            .local_voice
            .as_ref()
            .and_then(|local| local.process.as_ref())
        else {
            return false;
        };
        process.shutdown(std::time::Duration::from_secs(3));
        true
    }
}

/// The voice slice's own methods; the rest are the helper channel's probe.
fn is_voice(method: DesktopMethod) -> bool {
    matches!(
        method,
        DesktopMethod::VoiceStatus
            | DesktopMethod::VoiceInstall
            | DesktopMethod::VoiceStart
            | DesktopMethod::VoiceStop
            | DesktopMethod::VoiceCancel
    )
}
