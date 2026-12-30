//! The Engram credential vault in one tab: whether it is unlocked, and which
//! of its entries this session may use.
//!
//! When the backend's `capabilities` advertise the four vault methods, this
//! slice reads the vault once the probe lands and keeps the server's answer
//! as the truth: a switch shows only what the server reported, and
//! `vault_state_changed` (sent after every change, whoever made it, the
//! terminal included) moves it. Every entry starts off; only the person
//! turns one on, from the chip.
//!
//! Unlocking sends `unlock_vault` with no params: the session then sends
//! `vault_passphrase_requested` with a nonce and asks for the passphrase with
//! an `input` titled [`pi_rpc::VAULT_PASSPHRASE_TITLE`] and that nonce. The
//! tab shows that dialog only while its own `unlock_vault` is on the wire and
//! only for the nonce announced since, once ([`Vault::prompt_arrived`]); any
//! other dialog claiming the marker is cancelled unseen. The passphrase never
//! passes through this slice.
//!
//! It is pure state on the shared [`DesktopSession`], one request at a time,
//! like the other slices. A Shell without the methods never shows the chip.

use std::collections::VecDeque;

use gpui_kit::App;
use pi_rpc::desktop_rpc::{
    Capabilities, DesktopErrorCode, DesktopEvent, DesktopMethod, DesktopRecord, DesktopResponse,
    DesktopRpcError, DesktopSession, VaultState,
};

use super::Send;
use crate::shared::language;

/// The wire name of the only event this slice applies.
pub(in crate::features::session) const VAULT_STATE_CHANGED: &str = "vault_state_changed";

/// The event that announces the nonce of the passphrase prompt to come.
pub(in crate::features::session) const VAULT_PASSPHRASE_REQUESTED: &str =
    "vault_passphrase_requested";

/// The four methods the chip needs; without any of them it stays hidden.
const METHODS: [DesktopMethod; 4] = [
    DesktopMethod::GetVaultState,
    DesktopMethod::UnlockVault,
    DesktopMethod::SetVaultGrant,
    DesktopMethod::LockVault,
];

/// What one decision produced: the requests to send, and a failure the tab
/// shows through its report path.
#[derive(Debug, Default)]
pub(in crate::features::session) struct Applied {
    pub(in crate::features::session) sends: Vec<Send>,
    pub(in crate::features::session) report: Option<Report>,
}

/// Why a vault action did not happen, for the conversation: one per error
/// code the session answers, plus the tab's own failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::features::session) enum Report {
    /// `vault_missing`: there is no vault to unlock.
    Missing,
    /// `vault_already_unlocked`.
    AlreadyUnlocked,
    /// `vault_cancelled`: the passphrase prompt was dismissed.
    Cancelled,
    /// `vault_wrong_passphrase`.
    WrongPassphrase,
    /// `vault_unavailable`: the server's own message.
    Unavailable(String),
    /// `vault_locked`: a switch needs the vault unlocked.
    Locked,
    /// `vault_entry_unknown`: the entry is gone.
    EntryUnknown,
    /// `vault_busy_refused`: unlocking or switching on waits for the agent.
    BusyRefused,
    /// The passphrase prompt reached a tab whose session runs on another
    /// machine: it was cancelled unseen.
    UnlockOnItsMachine,
    /// The request timed out before the server answered.
    Timeout,
    /// A transport, server or decoding failure (`invalid_request` among
    /// them: the tab never sends one).
    Failure(DesktopRpcError),
    /// A gap in the event sequence: the record was already accepted, so the
    /// wiring resyncs instead of accepting it again.
    OutOfOrderSequence,
}

/// The text this slice's reports are made of: the interface language is read
/// where there is an `&App`, so the report stays pure state.
pub(in crate::features::session) struct Words {
    missing: String,
    already_unlocked: String,
    cancelled: String,
    wrong_passphrase: String,
    unavailable_prefix: String,
    locked: String,
    entry_unknown: String,
    busy_refused: String,
    unlock_on_its_machine: String,
    timeout: String,
    failed_prefix: String,
    resync: String,
}

impl Words {
    pub(in crate::features::session) fn read(cx: &App) -> Self {
        Self {
            missing: language::text(cx, "session.state.vault.missing"),
            already_unlocked: language::text(cx, "session.state.vault.already_unlocked"),
            cancelled: language::text(cx, "session.state.vault.cancelled"),
            wrong_passphrase: language::text(cx, "session.state.vault.wrong_passphrase"),
            unavailable_prefix: language::text(cx, "session.state.vault.unavailable_prefix"),
            locked: language::text(cx, "session.state.vault.locked"),
            entry_unknown: language::text(cx, "session.state.vault.entry_unknown"),
            busy_refused: language::text(cx, "session.state.vault.busy_refused"),
            unlock_on_its_machine: language::text(cx, "session.state.vault.unlock_on_its_machine"),
            timeout: language::text(cx, "session.state.vault.timeout"),
            failed_prefix: language::text(cx, "session.state.vault.failed_prefix"),
            resync: language::text(cx, "session.state.vault.resync"),
        }
    }

    /// The English words, for tests without an `App`.
    #[cfg(test)]
    pub(in crate::features::session) fn english() -> Self {
        let catalog = gentle_core::locale::Catalog::builtin();
        let text = |key: &str| {
            catalog
                .text("en", &format!("session.state.vault.{key}"))
                .to_string()
        };
        Self {
            missing: text("missing"),
            already_unlocked: text("already_unlocked"),
            cancelled: text("cancelled"),
            wrong_passphrase: text("wrong_passphrase"),
            unavailable_prefix: text("unavailable_prefix"),
            locked: text("locked"),
            entry_unknown: text("entry_unknown"),
            busy_refused: text("busy_refused"),
            unlock_on_its_machine: text("unlock_on_its_machine"),
            timeout: text("timeout"),
            failed_prefix: text("failed_prefix"),
            resync: text("resync"),
        }
    }
}

impl Report {
    /// What the conversation says about it.
    pub(in crate::features::session) fn message(&self, words: &Words) -> String {
        match self {
            Self::Missing => words.missing.clone(),
            Self::AlreadyUnlocked => words.already_unlocked.clone(),
            Self::Cancelled => words.cancelled.clone(),
            Self::WrongPassphrase => words.wrong_passphrase.clone(),
            Self::Unavailable(message) => format!("{} {message}", words.unavailable_prefix),
            Self::Locked => words.locked.clone(),
            Self::EntryUnknown => words.entry_unknown.clone(),
            Self::BusyRefused => words.busy_refused.clone(),
            Self::UnlockOnItsMachine => words.unlock_on_its_machine.clone(),
            Self::Timeout => words.timeout.clone(),
            Self::Failure(error) => format!("{} ({error}).", words.failed_prefix),
            Self::OutOfOrderSequence => words.resync.clone(),
        }
    }
}

/// One change the person asked for, waiting for the shared slot.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Unlock,
    Grant { entry: String, on: bool },
    Lock,
}

#[derive(Debug, Default)]
pub(in crate::features::session) struct Vault {
    capabilities: Option<Capabilities>,
    /// The vault as the server last reported it.
    state: Option<VaultState>,
    /// The server refused a read as `unsupported_method`: the chip stays
    /// hidden.
    unavailable: bool,
    /// A `get_vault_state` is owed: the probe landed, a gap, the chip
    /// opened, or a change whose outcome is unknown.
    read_due: bool,
    /// The changes waiting for the slot, oldest first.
    queued: VecDeque<Action>,
    /// The vault method on the wire, if this slice's request is.
    in_flight: Option<DesktopMethod>,
    /// The nonce `vault_passphrase_requested` announced during this tab's
    /// `unlock_vault`: the one prompt it may show, once.
    nonce: Option<String>,
    /// Bumped per request (and when the passphrase prompt arrives), so an
    /// old timer cannot drop a newer request.
    generation: u64,
}

impl Vault {
    /// Adopt the peer's capabilities once the probe completes; the first
    /// read is owed from here.
    pub(in crate::features::session) fn set_capabilities(&mut self, capabilities: Capabilities) {
        self.capabilities = Some(capabilities);
        self.read_due = self.supported();
    }

    /// Whether the peer offers all four vault methods.
    pub(in crate::features::session) fn supported(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|capabilities| METHODS.iter().all(|method| capabilities.supports(*method)))
    }

    /// The vault to show, once read; `None` hides the chip (no methods, or
    /// no vault on this machine).
    pub(in crate::features::session) fn state(&self) -> Option<&VaultState> {
        self.state
            .as_ref()
            .filter(|state| state.exists && self.supported() && !self.unavailable)
    }

    /// Whether a change is queued or on the wire.
    pub(in crate::features::session) fn changing(&self) -> bool {
        !self.queued.is_empty() || self.in_flight.is_some_and(|method| method != METHODS[0])
    }

    /// Whether this tab's own `unlock_vault` is on the wire: the only time a
    /// passphrase prompt may be shown.
    pub(in crate::features::session) fn unlocking(&self) -> bool {
        self.in_flight == Some(DesktopMethod::UnlockVault)
    }

    /// A dialog claiming to be the passphrase prompt arrived, carrying
    /// `nonce` when well formed. `true` only while this tab's `unlock_vault`
    /// is on the wire and `nonce` is the one announced since: the prompt is
    /// shown, the nonce is spent, and the unlock no longer times out while
    /// the person types (its answer settles it). `false`: the prompt is
    /// cancelled unseen.
    pub(in crate::features::session) fn prompt_arrived(&mut self, nonce: Option<&str>) -> bool {
        if !self.unlocking() || nonce.is_none() || self.nonce.as_deref() != nonce {
            return false;
        }
        self.nonce = None;
        self.generation += 1;
        true
    }

    /// The passphrase prompt went away (answered, cancelled, expired or
    /// dropped) while this tab's `unlock_vault` is still on the wire: it
    /// times out again from now, so a session that never replies does not
    /// leave it pending. The generation of that new timer, if one is owed.
    pub(in crate::features::session) fn prompt_closed(&mut self) -> Option<u64> {
        if !self.unlocking() {
            return None;
        }
        self.generation += 1;
        Some(self.generation)
    }

    /// Read the vault again (the chip opened).
    pub(in crate::features::session) fn refresh(&mut self) {
        if self.supported() && !self.unavailable {
            self.read_due = true;
        }
    }

    /// Events were lost: a `vault_state_changed` may be among them.
    pub(in crate::features::session) fn rearm(&mut self) {
        self.refresh();
    }

    /// Ask to unlock; `false` when the chip is not offered.
    pub(in crate::features::session) fn unlock(&mut self) -> bool {
        self.queue(Action::Unlock)
    }

    /// Ask to switch `entry` on or off for this session; `false` when the
    /// chip is not offered or the name is empty.
    pub(in crate::features::session) fn set_grant(&mut self, entry: &str, on: bool) -> bool {
        !entry.is_empty()
            && self.queue(Action::Grant {
                entry: entry.to_string(),
                on,
            })
    }

    /// Ask to lock; `false` when the chip is not offered.
    pub(in crate::features::session) fn lock(&mut self) -> bool {
        self.queue(Action::Lock)
    }

    fn queue(&mut self, action: Action) -> bool {
        if self.state().is_none() {
            return false;
        }
        self.queued.push_back(action);
        true
    }

    /// Send what is owed once the slot is free: the person's changes first,
    /// then a read.
    pub(in crate::features::session) fn pump(&mut self, session: &mut DesktopSession) -> Applied {
        if session.pending().is_some() || !self.supported() {
            return Applied::default();
        }
        let (method, request) = match self.queued.pop_front() {
            Some(Action::Unlock) => (
                DesktopMethod::UnlockVault,
                session.issue(DesktopMethod::UnlockVault),
            ),
            Some(Action::Grant { entry, on }) => (
                DesktopMethod::SetVaultGrant,
                session.issue_set_vault_grant(&entry, on),
            ),
            Some(Action::Lock) => (
                DesktopMethod::LockVault,
                session.issue(DesktopMethod::LockVault),
            ),
            None if self.read_due && !self.unavailable => {
                self.read_due = false;
                (
                    DesktopMethod::GetVaultState,
                    session.issue(DesktopMethod::GetVaultState),
                )
            }
            None => return Applied::default(),
        };
        match request {
            Ok(request) => {
                self.generation += 1;
                self.in_flight = Some(method);
                Applied {
                    sends: vec![Send {
                        request,
                        generation: self.generation,
                    }],
                    report: None,
                }
            }
            Err(error) => report(Report::Failure(error)),
        }
    }

    /// Pi answered the outer `prompt` of this slice's request.
    pub(in crate::features::session) fn outer(
        &mut self,
        session: &mut DesktopSession,
        generation: u64,
        handled: bool,
    ) -> Applied {
        if handled || generation != self.generation || !owns_pending(session) {
            return Applied::default();
        }
        self.rollback(session);
        report(Report::Failure(DesktopRpcError::UnexpectedDisposition {
            disposition: None,
        }))
    }

    /// The pending timeout for `generation` fired.
    pub(in crate::features::session) fn expire(
        &mut self,
        session: &mut DesktopSession,
        generation: u64,
    ) -> Applied {
        if generation != self.generation || !owns_pending(session) {
            return Applied::default();
        }
        self.rollback(session);
        report(Report::Timeout)
    }

    /// [`Self::apply_decoded`] for the raw request.
    #[cfg(test)]
    pub(in crate::features::session) fn apply(
        &mut self,
        session: &mut DesktopSession,
        request: &pi_rpc::UiRequest,
    ) -> Applied {
        self.apply_decoded(session, pi_rpc::desktop_rpc::decode_widget(request))
    }

    /// One incoming UI request; applies only the records this slice owns
    /// (its four answers, `vault_state_changed` and
    /// `vault_passphrase_requested`). `decoded` is the
    /// request's [`pi_rpc::desktop_rpc::decode_widget`] result, so the record
    /// is not decoded again.
    pub(in crate::features::session) fn apply_decoded(
        &mut self,
        session: &mut DesktopSession,
        decoded: Result<Option<DesktopRecord>, DesktopRpcError>,
    ) -> Applied {
        // The session clears the pending request while correlating, so the
        // method it answered is read first.
        let awaiting = session.pending().map(|(_, method)| method);
        match session.accept_decoded(decoded) {
            Ok(Some(DesktopRecord::Response(response))) => match awaiting {
                Some(method) if METHODS.contains(&method) => {
                    self.in_flight = None;
                    self.nonce = None;
                    self.apply_answer(method, response)
                }
                _ => Applied::default(),
            },
            Ok(Some(DesktopRecord::Event(event))) => self.apply_event(event),
            Err(DesktopRpcError::OutOfOrderSequence { .. }) => {
                self.rearm();
                report(Report::OutOfOrderSequence)
            }
            // Not this protocol's widget, or a late, repeated or malformed
            // record: never a change of the vault.
            _ => Applied::default(),
        }
    }

    /// The backend was replaced or exited: nothing it said applies, and the
    /// next probe reads again.
    pub(in crate::features::session) fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
    }

    /// Drop the request in flight. Whether a change landed is unknown, so
    /// the vault is read again.
    fn rollback(&mut self, session: &mut DesktopSession) {
        session.abandon();
        self.generation += 1;
        self.nonce = None;
        if self
            .in_flight
            .take()
            .is_some_and(|method| method != METHODS[0])
        {
            self.read_due = true;
        }
    }

    fn apply_answer(&mut self, method: DesktopMethod, response: DesktopResponse) -> Applied {
        let info = match response.vault_state() {
            Ok(state) => {
                self.state = Some(state);
                return Applied::default();
            }
            Err(DesktopRpcError::RemoteError(info)) => info,
            Err(error) => return report(Report::Failure(error)),
        };
        let code = info.kind();
        // No vault after all: the chip hides, which is not a failure of this
        // tab.
        if method == DesktopMethod::GetVaultState
            && matches!(
                code,
                Some(DesktopErrorCode::UnsupportedMethod | DesktopErrorCode::VaultMissing)
            )
        {
            if code == Some(DesktopErrorCode::UnsupportedMethod) {
                self.unavailable = true;
            }
            self.state = None;
            return Applied::default();
        }
        let shown = match code {
            Some(DesktopErrorCode::VaultMissing) => Report::Missing,
            Some(DesktopErrorCode::VaultAlreadyUnlocked) => Report::AlreadyUnlocked,
            Some(DesktopErrorCode::VaultCancelled) => Report::Cancelled,
            Some(DesktopErrorCode::VaultWrongPassphrase) => Report::WrongPassphrase,
            Some(DesktopErrorCode::VaultUnavailable) => Report::Unavailable(info.message),
            Some(DesktopErrorCode::VaultLocked) => Report::Locked,
            Some(DesktopErrorCode::VaultEntryUnknown) => Report::EntryUnknown,
            Some(DesktopErrorCode::VaultBusyRefused) => Report::BusyRefused,
            _ => Report::Failure(DesktopRpcError::RemoteError(info)),
        };
        // The vault may have moved under the tab: read what it is now.
        if matches!(
            shown,
            Report::Missing | Report::AlreadyUnlocked | Report::Locked | Report::EntryUnknown
        ) {
            self.read_due = true;
        }
        report(shown)
    }

    /// A `vault_state_changed` event, applied only when the peer advertised
    /// that exact name.
    fn apply_event(&mut self, event: DesktopEvent) -> Applied {
        if event.event == VAULT_PASSPHRASE_REQUESTED {
            // Kept only while this tab's unlock is on the wire; a newer
            // announcement replaces an unspent one.
            if self.unlocking() {
                match event.vault_passphrase_requested() {
                    Ok(nonce) => self.nonce = Some(nonce),
                    Err(error) => return report(Report::Failure(error)),
                }
            }
            return Applied::default();
        }
        let advertised = self
            .capabilities
            .as_ref()
            .is_some_and(|capabilities| capabilities.emits(VAULT_STATE_CHANGED));
        if event.event != VAULT_STATE_CHANGED || !advertised {
            return Applied::default();
        }
        match event.vault_state_changed() {
            Ok(state) => {
                self.state = Some(state);
                Applied::default()
            }
            Err(error) => report(Report::Failure(error)),
        }
    }
}

pub(in crate::features::session) fn report(report: Report) -> Applied {
    Applied {
        sends: Vec::new(),
        report: Some(report),
    }
}

/// Whether the pending request is this slice's: the other slices share the
/// session, so a stale vault timer must not drop theirs.
fn owns_pending(session: &DesktopSession) -> bool {
    session
        .pending()
        .is_some_and(|(_, method)| METHODS.contains(&method))
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{
        Capabilities, DesktopMethod, DesktopSession, PROMPT_COMMAND, SCHEMA, VaultEntryKind,
        WIDGET_KEY,
    };
    use pi_rpc::{UiMethod, UiRequest};
    use serde_json::{Value, json};

    use super::{Report, Vault, Words};

    fn widget(record: Value) -> UiRequest {
        UiRequest {
            id: "ui-1".into(),
            timeout: None,
            method: UiMethod::SetWidget {
                key: WIDGET_KEY.into(),
                lines: Some(vec![record.to_string()]),
                placement: None,
            },
        }
    }

    fn capabilities(methods: &[&str], events: &[&str]) -> Capabilities {
        Capabilities {
            methods: methods.iter().map(|name| (*name).to_string()).collect(),
            events: events.iter().map(|name| (*name).to_string()).collect(),
            schema: Some(SCHEMA.into()),
            command: Some(PROMPT_COMMAND.into()),
            widget: Some(WIDGET_KEY.into()),
        }
    }

    const ALL: [&str; 6] = [
        "capabilities",
        "get_snapshot",
        "get_vault_state",
        "unlock_vault",
        "set_vault_grant",
        "lock_vault",
    ];

    fn ready() -> (Vault, DesktopSession) {
        let mut vault = Vault::default();
        vault.set_capabilities(capabilities(&ALL, &["vault_state_changed"]));
        (vault, DesktopSession::new())
    }

    fn locked() -> Value {
        json!({"exists": true, "unlocked": false, "entries": []})
    }

    fn unlocked(on: bool) -> Value {
        json!({"exists": true, "unlocked": true, "entries": [
            {"name": "prod", "kind": "ssh-target", "destination": "deploy@prod", "on": on, "changed": false},
            {"name": "api", "kind": "http-credential", "destination": "https://api.example", "on": false, "changed": true},
        ]})
    }

    fn ok(request_id: &str, data: Value) -> UiRequest {
        widget(json!({
            "schema": SCHEMA, "kind": "response", "requestId": request_id, "ok": true, "data": data,
        }))
    }

    fn error(request_id: &str, code: &str) -> UiRequest {
        widget(json!({
            "schema": SCHEMA, "kind": "response", "requestId": request_id, "ok": false,
            "error": {"code": code, "message": format!("{code} said the server")},
        }))
    }

    fn event(seq: u64, data: Value) -> UiRequest {
        named(seq, "vault_state_changed", data)
    }

    fn named(seq: u64, name: &str, data: Value) -> UiRequest {
        widget(json!({
            "schema": SCHEMA, "kind": "event", "seq": seq, "event": name, "data": data,
        }))
    }

    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    fn requested(seq: u64, nonce: &str) -> UiRequest {
        named(seq, "vault_passphrase_requested", json!({"nonce": nonce}))
    }

    /// The one request the slice sends now: its id, method and params.
    fn sent(vault: &mut Vault, session: &mut DesktopSession) -> (String, DesktopMethod, Value) {
        let applied = vault.pump(session);
        assert_eq!(applied.sends.len(), 1, "one request");
        let request = &applied.sends[0].request;
        let payload: Value = serde_json::from_str(request.payload()).unwrap();
        (
            request.request_id().to_string(),
            request.method(),
            payload["params"].clone(),
        )
    }

    /// Read once the probe lands, answered with `data`.
    fn seeded(data: Value) -> (Vault, DesktopSession) {
        let (mut vault, mut session) = ready();
        let (id, method, params) = sent(&mut vault, &mut session);
        assert_eq!((method, params), (DesktopMethod::GetVaultState, json!({})));
        let _ = vault.apply(&mut session, &ok(&id, data));
        (vault, session)
    }

    #[test]
    fn a_shell_without_the_methods_never_shows_or_sends_anything() {
        let mut vault = Vault::default();
        // Three of four is not enough.
        vault.set_capabilities(capabilities(&ALL[..5], &[]));
        let mut session = DesktopSession::new();
        assert!(vault.pump(&mut session).sends.is_empty());
        assert!(vault.state().is_none());
        assert!(!vault.unlock() && !vault.lock() && !vault.set_grant("prod", true));
        vault.refresh();
        assert!(vault.pump(&mut session).sends.is_empty());
        assert!(session.pending().is_none());
    }

    #[test]
    fn a_missing_vault_hides_the_chip_silently() {
        let (vault, _) = seeded(json!({"exists": false, "unlocked": false, "entries": []}));
        assert!(vault.state().is_none());
        let (mut vault, mut session) = ready();
        let (id, ..) = sent(&mut vault, &mut session);
        let applied = vault.apply(&mut session, &error(&id, "vault_missing"));
        assert!(applied.report.is_none() && vault.state().is_none());
        let (mut vault, mut session) = ready();
        let (id, ..) = sent(&mut vault, &mut session);
        let applied = vault.apply(&mut session, &error(&id, "unsupported_method"));
        assert!(applied.report.is_none() && vault.state().is_none());
        vault.refresh();
        assert!(
            vault.pump(&mut session).sends.is_empty(),
            "never read again"
        );
    }

    #[test]
    fn the_read_shows_the_locked_vault_and_waits_for_a_busy_slot() {
        let (mut vault, mut session) = ready();
        let _busy = session.issue(DesktopMethod::GetSnapshot).unwrap();
        assert!(vault.pump(&mut session).sends.is_empty(), "waits");
        session.abandon();
        let (id, ..) = sent(&mut vault, &mut session);
        let _ = vault.apply(&mut session, &ok(&id, locked()));
        let state = vault.state().unwrap();
        assert!(state.exists && !state.unlocked && state.entries.is_empty());
        assert!(vault.pump(&mut session).sends.is_empty(), "read once");
    }

    #[test]
    fn unlock_sends_no_params_and_only_its_announced_nonce_authorizes_the_prompt() {
        let (mut vault, mut session) = seeded(locked());
        // An announcement before any unlock is ignored.
        let _ = vault.apply(&mut session, &requested(1, NONCE));
        assert!(!vault.prompt_arrived(Some(NONCE)), "nobody asked yet");
        assert!(vault.unlock());
        let (id, method, params) = sent(&mut vault, &mut session);
        assert_eq!((method, params), (DesktopMethod::UnlockVault, json!({})));
        assert!(vault.unlocking() && vault.changing());
        assert!(!vault.prompt_arrived(Some(NONCE)), "no nonce announced yet");
        let _ = vault.apply(&mut session, &requested(2, NONCE));
        assert!(!vault.prompt_arrived(None), "a marker without a nonce");
        assert!(
            !vault.prompt_arrived(Some("ffffffffffffffffffffffffffffffff")),
            "a wrong nonce"
        );
        // The prompt is shown, and the unlock's timer no longer applies
        // while the person types.
        let timer = vault.generation;
        assert!(vault.prompt_arrived(Some(NONCE)));
        assert!(!vault.prompt_arrived(Some(NONCE)), "a nonce is spent once");
        assert!(vault.expire(&mut session, timer).report.is_none());
        assert!(session.pending().is_some());
        let _ = vault.apply(&mut session, &ok(&id, unlocked(false)));
        let state = vault.state().unwrap();
        assert!(state.unlocked && state.entries.len() == 2);
        assert_eq!(state.entries[0].kind, VaultEntryKind::SshTarget);
        assert!(!vault.unlocking());
        assert!(!vault.prompt_arrived(Some(NONCE)), "answered: not ours");
    }

    #[test]
    fn the_unlock_reply_forgets_an_unspent_nonce() {
        let (mut vault, mut session) = seeded(locked());
        vault.unlock();
        let (id, ..) = sent(&mut vault, &mut session);
        let _ = vault.apply(&mut session, &requested(1, NONCE));
        let _ = vault.apply(&mut session, &error(&id, "vault_cancelled"));
        vault.unlock();
        let _ = sent(&mut vault, &mut session);
        assert!(
            !vault.prompt_arrived(Some(NONCE)),
            "an old nonce is not reused"
        );
        // A malformed announcement is reported and authorizes nothing.
        let applied = vault.apply(&mut session, &requested(2, "short"));
        assert!(matches!(applied.report, Some(Report::Failure(_))));
        assert!(!vault.prompt_arrived(Some("short")));
    }

    #[test]
    fn an_unlock_that_never_prompts_times_out_and_reads_again() {
        let (mut vault, mut session) = seeded(locked());
        vault.unlock();
        let _ = sent(&mut vault, &mut session);
        let applied = vault.expire(&mut session, vault.generation);
        assert_eq!(applied.report, Some(Report::Timeout));
        assert!(session.pending().is_none() && !vault.unlocking());
        assert!(
            !vault.prompt_arrived(Some(NONCE)),
            "a late prompt is not shown"
        );
        let (_, method, _) = sent(&mut vault, &mut session);
        assert_eq!(method, DesktopMethod::GetVaultState);
    }

    #[test]
    fn switches_send_exactly_entry_and_on_and_show_only_the_servers_answer() {
        let (mut vault, mut session) = seeded(unlocked(false));
        assert!(!vault.set_grant("", true));
        assert!(vault.set_grant("prod", true));
        // Nothing changes before the server says so.
        assert!(!vault.state().unwrap().entries[0].on);
        let (id, method, params) = sent(&mut vault, &mut session);
        assert_eq!(method, DesktopMethod::SetVaultGrant);
        assert_eq!(params, json!({"entry": "prod", "on": true}));
        let _ = vault.apply(&mut session, &ok(&id, unlocked(true)));
        assert!(vault.state().unwrap().entries[0].on);
        assert_eq!(vault.state().unwrap().granted(), 1);
        // Lock goes out next, with no params, and its answer empties the list.
        assert!(vault.lock());
        let (id, method, params) = sent(&mut vault, &mut session);
        assert_eq!((method, params), (DesktopMethod::LockVault, json!({})));
        let _ = vault.apply(&mut session, &ok(&id, locked()));
        assert!(vault.state().unwrap().entries.is_empty());
    }

    #[test]
    fn changes_queue_in_order_behind_the_slot() {
        let (mut vault, mut session) = seeded(unlocked(false));
        vault.set_grant("prod", true);
        vault.set_grant("api", true);
        let (id, _, first) = sent(&mut vault, &mut session);
        assert!(vault.pump(&mut session).sends.is_empty(), "one at a time");
        let _ = vault.apply(&mut session, &ok(&id, unlocked(true)));
        let (_, _, second) = sent(&mut vault, &mut session);
        assert_eq!(
            (first["entry"].clone(), second["entry"].clone()),
            (json!("prod"), json!("api"))
        );
    }

    #[test]
    fn each_error_code_has_its_own_report() {
        let words = Words::english();
        for (code, want, reads) in [
            ("vault_missing", Report::Missing, true),
            ("vault_already_unlocked", Report::AlreadyUnlocked, true),
            ("vault_cancelled", Report::Cancelled, false),
            ("vault_wrong_passphrase", Report::WrongPassphrase, false),
            (
                "vault_unavailable",
                Report::Unavailable("vault_unavailable said the server".into()),
                false,
            ),
            ("vault_locked", Report::Locked, true),
            ("vault_entry_unknown", Report::EntryUnknown, true),
            ("vault_busy_refused", Report::BusyRefused, false),
        ] {
            let (mut vault, mut session) = seeded(unlocked(false));
            vault.set_grant("prod", true);
            let (id, ..) = sent(&mut vault, &mut session);
            let applied = vault.apply(&mut session, &error(&id, code));
            assert_eq!(applied.report.as_ref(), Some(&want), "{code}");
            assert!(!want.message(&words).is_empty(), "{code}");
            assert!(
                !vault.state().unwrap().entries[0].on,
                "{code}: nothing switched"
            );
            assert_eq!(!vault.pump(&mut session).sends.is_empty(), reads, "{code}");
        }
        // Any other refusal is a plain failure carrying the server's words.
        let (mut vault, mut session) = seeded(unlocked(false));
        vault.lock();
        let (id, ..) = sent(&mut vault, &mut session);
        let applied = vault.apply(&mut session, &error(&id, "invalid_request"));
        assert!(matches!(applied.report, Some(Report::Failure(_))));
        assert!(
            applied
                .report
                .unwrap()
                .message(&words)
                .contains("invalid_request said the server")
        );
    }

    #[test]
    fn the_event_moves_the_vault_whoever_changed_it() {
        let (mut vault, mut session) = seeded(locked());
        let applied = vault.apply(&mut session, &event(1, unlocked(true)));
        assert!(applied.report.is_none());
        assert!(vault.state().unwrap().unlocked);
        // A malformed payload is reported, never half-applied.
        let applied = vault.apply(&mut session, &event(2, json!({"exists": true})));
        assert!(matches!(applied.report, Some(Report::Failure(_))));
        assert!(vault.state().unwrap().unlocked);
        // A gap is reported and owes a read.
        let applied = vault.apply(&mut session, &event(9, locked()));
        assert_eq!(applied.report, Some(Report::OutOfOrderSequence));
        // An unadvertised event is ignored.
        let (mut quiet, mut session) = ready();
        quiet.set_capabilities(capabilities(&ALL, &[]));
        let (id, ..) = sent(&mut quiet, &mut session);
        let _ = quiet.apply(&mut session, &ok(&id, locked()));
        let _ = quiet.apply(&mut session, &event(1, unlocked(true)));
        assert!(!quiet.state().unwrap().unlocked);
    }

    #[test]
    fn a_reset_forgets_the_vault_and_any_unlock() {
        let (mut vault, mut session) = seeded(locked());
        vault.unlock();
        let _ = sent(&mut vault, &mut session);
        vault.reset();
        assert!(vault.state().is_none() && !vault.unlocking());
        assert!(!vault.prompt_arrived(Some(NONCE)));
    }
}
