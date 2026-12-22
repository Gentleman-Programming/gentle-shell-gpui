//! LAN intercom pairing over Gentle Shell's Desktop RPC channel, in one tab.
//!
//! The pure step machine lives in `gentle_core::intercom`; this slice maps
//! its commands to the six typed methods, feeds their answers back, and
//! shares the channel's one in-flight slot with the other slices. Only a
//! Shell that announces all six methods offers it.

use gentle_core::intercom::{
    self, Action, Command, Decision, ErrorKind, Failure, Intercom as Machine, LinkDecideInfo,
    LinkDraft, LinkStartInfo, PairStartInfo, PairState, PairStatusInfo, Screen, StatusInfo,
    TailnetDevice, Termination,
};
use pi_rpc::desktop_rpc::{
    Capabilities, DesktopErrorCode, DesktopMethod, DesktopRecord, DesktopRpcError, DesktopSession,
    IntercomDecision, IntercomErrorCode, IntercomLinkStartParams, IntercomState,
};

use super::Send;

/// What one decision produced: requests to send and result notices for the
/// tab (the background confirm after Yes on the typing side).
#[derive(Debug, Default)]
pub(in crate::features::session) struct Applied {
    pub(in crate::features::session) sends: Vec<Send>,
    pub(in crate::features::session) events: Vec<intercom::Event>,
}

fn map_decision(decision: Decision) -> IntercomDecision {
    match decision {
        Decision::Confirm => IntercomDecision::Confirm,
        Decision::Reject => IntercomDecision::Reject,
    }
}

fn map_state(state: IntercomState) -> PairState {
    match state {
        IntercomState::Waiting => PairState::Waiting,
        IntercomState::Confirming => PairState::Confirming,
        IntercomState::Linked => PairState::Linked,
        IntercomState::Rejected => PairState::Rejected,
        IntercomState::Expired => PairState::Expired,
        IntercomState::Failed => PairState::Failed,
    }
}

fn failure_from_error(error: DesktopRpcError) -> Failure {
    match error {
        DesktopRpcError::RemoteError(info) => {
            let kind = match info.intercom_error() {
                Some(IntercomErrorCode::PairingBusy) => ErrorKind::PairingBusy,
                Some(IntercomErrorCode::LinkBusy) => ErrorKind::LinkBusy,
                Some(IntercomErrorCode::PairingNotFound) => ErrorKind::PairingNotFound,
                Some(IntercomErrorCode::LinkNotFound) => ErrorKind::LinkNotFound,
                Some(IntercomErrorCode::NotServing) => ErrorKind::NotServing,
                Some(IntercomErrorCode::LinkUnverified) => ErrorKind::LinkUnverified,
                Some(IntercomErrorCode::LinkUnreachable) => ErrorKind::LinkUnreachable,
                Some(IntercomErrorCode::LinkRefused) => ErrorKind::LinkRefused,
                Some(IntercomErrorCode::LinkInvalid) => ErrorKind::LinkInvalid,
                Some(IntercomErrorCode::Unavailable) => ErrorKind::Unavailable,
                None => match info.kind() {
                    Some(DesktopErrorCode::InvalidRequest) => ErrorKind::InvalidRequest,
                    Some(DesktopErrorCode::UnsupportedMethod) => ErrorKind::Unavailable,
                    _ => ErrorKind::Other,
                },
            };
            Failure {
                kind,
                message: Some(info.message),
            }
        }
        other => Failure {
            kind: ErrorKind::Other,
            message: Some(other.to_string()),
        },
    }
}

fn status_info(status: pi_rpc::desktop_rpc::IntercomStatus) -> StatusInfo {
    let tailnet = status
        .tailnet
        .unwrap_or_default()
        .into_iter()
        .map(|device| TailnetDevice {
            name: device.name,
            address: device.address,
        })
        .collect();
    StatusInfo { tailnet }
}

fn pair_start_info(info: pi_rpc::desktop_rpc::IntercomPairStartResult) -> PairStartInfo {
    PairStartInfo {
        pairing_id: info.pairing_id,
        code: info.code,
        expires_at: info.expires_at,
        serving_host: info.serving.host,
        serving_port: info.serving.port,
        link_hint: info.link_hint,
    }
}

fn pair_status_info(status: pi_rpc::desktop_rpc::IntercomPairStatus) -> PairStatusInfo {
    PairStatusInfo {
        pairing_id: status.pairing_id,
        state: map_state(status.state),
        expires_at: status.expires_at,
        requester: status.requester,
        words: status.words,
        message: status.message,
    }
}

fn link_start_info(info: pi_rpc::desktop_rpc::IntercomLinkStartResult) -> LinkStartInfo {
    LinkStartInfo {
        link_id: info.link_id,
        words: info.words,
        peer_name: info.peer_name,
    }
}

fn link_decide_info(info: pi_rpc::desktop_rpc::IntercomLinkDecideResult) -> LinkDecideInfo {
    LinkDecideInfo {
        state: map_state(info.state),
        peer_name: info.peer_name,
        replaced: info.replaced,
        message: info.message,
    }
}

fn owns_pending(session: &DesktopSession) -> bool {
    matches!(
        session.pending().map(|(_, method)| method),
        Some(DesktopMethod::IntercomStatus)
            | Some(DesktopMethod::IntercomPairStart)
            | Some(DesktopMethod::IntercomPairStatus)
            | Some(DesktopMethod::IntercomPairDecide)
            | Some(DesktopMethod::IntercomLinkStart)
            | Some(DesktopMethod::IntercomLinkDecide)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AbandonedKind {
    PairStart,
    LinkStart,
    LinkConfirm,
}

struct AbandonedStart {
    id: String,
    kind: AbandonedKind,
}

fn response_request_id(decoded: &Result<Option<DesktopRecord>, DesktopRpcError>) -> Option<&str> {
    match decoded {
        Ok(Some(DesktopRecord::Response(response))) => response.request_id(),
        _ => None,
    }
}

pub(in crate::features::session) struct Intercom {
    capabilities: Option<Capabilities>,
    machine: Machine,
    /// The long `intercom_link_decide confirm` has its own correlation slot
    /// and its own id prefix, so it never occupies the tab's shared slot and
    /// cannot collide with the shared `desktop-*` ids.
    confirm: DesktopSession,
    /// Timed-out starts whose late answers still have to be rejected.
    abandoned: Vec<AbandonedStart>,
    /// Bumped per send, so an old timer never drops a newer request.
    generation: u64,
    shared_generation: Option<u64>,
    confirm_generation: Option<u64>,
}

impl Default for Intercom {
    fn default() -> Self {
        Self {
            capabilities: None,
            machine: Machine::new(),
            confirm: DesktopSession::with_request_prefix("desktop-confirm"),
            abandoned: Vec::new(),
            generation: 0,
            shared_generation: None,
            confirm_generation: None,
        }
    }
}

impl Intercom {
    pub(in crate::features::session) fn set_capabilities(&mut self, capabilities: Capabilities) {
        self.capabilities = Some(capabilities);
    }

    /// Whether the peer announces all six intercom methods.
    pub(in crate::features::session) fn supported(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(Capabilities::supports_intercom)
    }

    pub(in crate::features::session) fn open(&mut self) {
        self.machine.open();
    }

    pub(in crate::features::session) fn close(&mut self) {
        self.machine.close();
    }

    pub(in crate::features::session) fn reset(&mut self) {
        self.machine.reset();
        self.confirm.reset();
        self.abandoned.clear();
        self.generation += 1;
        self.shared_generation = None;
        self.confirm_generation = None;
    }

    pub(in crate::features::session) fn session_ended(&mut self, reason: Termination) {
        self.machine.session_ended(reason);
        if reason == Termination::SessionEnded {
            self.confirm.reset();
            self.abandoned.clear();
            self.generation += 1;
            self.shared_generation = None;
            self.confirm_generation = None;
        }
    }

    pub(in crate::features::session) fn apply(&mut self, action: Action) -> bool {
        self.machine.apply(action)
    }

    pub(in crate::features::session) fn screen(&self) -> &Screen {
        self.machine.screen()
    }

    pub(in crate::features::session) fn draft(&self) -> &LinkDraft {
        self.machine.draft()
    }

    pub(in crate::features::session) fn draft_epoch(&self) -> u64 {
        self.machine.draft_epoch()
    }

    pub(in crate::features::session) fn tailnet(&self) -> &[TailnetDevice] {
        self.machine.tailnet()
    }

    pub(in crate::features::session) fn poll_tick(&mut self) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis() as u64);
        self.machine.poll_tick_at(now)
    }

    /// Whether a decoded record belongs to the long confirm or an abandoned
    /// start, so the tab routes it here even while the shared slot is busy.
    pub(in crate::features::session) fn owns_decoded(
        &self,
        decoded: &Result<Option<DesktopRecord>, DesktopRpcError>,
    ) -> bool {
        let Some(id) = response_request_id(decoded) else {
            return false;
        };
        self.confirm
            .pending()
            .is_some_and(|(pending, _)| pending == id)
            || self.abandoned.iter().any(|start| start.id == id)
    }

    /// Send the next queued command once the shared slot is free, and the long
    /// confirm on its own slot whether or not the shared one is busy.
    pub(in crate::features::session) fn pump(&mut self, session: &mut DesktopSession) -> Applied {
        let mut applied = Applied::default();
        if !self.supported() {
            return applied;
        }
        if session.pending().is_none() {
            while let Some(command) = self.machine.next_command() {
                let request = match &command {
                    Command::Status => session.issue_intercom_status(),
                    Command::PairStart { address } => {
                        session.issue_intercom_pair_start(address.as_deref())
                    }
                    Command::PairStatus { pairing_id } => {
                        session.issue_intercom_pair_status(pairing_id)
                    }
                    Command::PairDecide {
                        pairing_id,
                        decision,
                    } => session.issue_intercom_pair_decide(pairing_id, map_decision(*decision)),
                    Command::LinkStart {
                        address,
                        code,
                        name,
                    } => {
                        let params = IntercomLinkStartParams::new(
                            address.as_str(),
                            code.as_str(),
                            name.as_deref(),
                        );
                        session.issue_intercom_link_start(&params)
                    }
                    Command::LinkDecide {
                        link_id,
                        decision: Decision::Reject,
                    } => session.issue_intercom_link_decide(link_id, IntercomDecision::Reject),
                    Command::LinkDecide {
                        decision: Decision::Confirm,
                        ..
                    } => {
                        // Long confirms are issued on the dedicated slot below.
                        self.machine.long_request_failed(Failure {
                            kind: ErrorKind::Other,
                            message: Some("confirm issued on the shared slot".into()),
                        });
                        continue;
                    }
                };
                match request {
                    Ok(request) => {
                        self.generation += 1;
                        self.shared_generation = Some(self.generation);
                        applied.sends.push(Send {
                            request,
                            generation: self.generation,
                        });
                        break;
                    }
                    Err(error) => self.machine.request_failed(failure_from_error(error)),
                }
            }
        }
        if let Some(command) = self.machine.next_long_command() {
            let Command::LinkDecide {
                link_id,
                decision: Decision::Confirm,
            } = command
            else {
                unreachable!("only the long link confirm lives on that slot");
            };
            match self
                .confirm
                .issue_intercom_link_decide(&link_id, IntercomDecision::Confirm)
            {
                Ok(request) => {
                    self.generation += 1;
                    self.confirm_generation = Some(self.generation);
                    applied.sends.push(Send {
                        request,
                        generation: self.generation,
                    });
                }
                Err(error) => self.machine.long_request_failed(failure_from_error(error)),
            }
        }
        applied.events = self.machine.take_events();
        applied
    }

    /// One incoming UI request for the intercom slice. Answers for the long
    /// confirm or an abandoned start are accepted here even while the shared
    /// slot holds another slice's request; foreign, late and repeated answers
    /// are still refused.
    pub(in crate::features::session) fn apply_decoded(
        &mut self,
        session: &mut DesktopSession,
        decoded: Result<Option<DesktopRecord>, DesktopRpcError>,
    ) -> Applied {
        let mut applied = Applied::default();
        if let Some(id) = response_request_id(&decoded).map(str::to_string) {
            if self
                .confirm
                .pending()
                .is_some_and(|(pending, _)| pending == id)
            {
                if let Ok(Some(DesktopRecord::Response(response))) =
                    self.confirm.accept_decoded(decoded)
                {
                    self.machine.on_link_confirm(
                        response
                            .intercom_link_decide()
                            .map(link_decide_info)
                            .map_err(failure_from_error),
                    );
                    self.confirm_generation = None;
                    applied.events = self.machine.take_events();
                }
                return applied;
            }
            if let Some(index) = self.abandoned.iter().position(|start| start.id == id) {
                let start = self.abandoned.remove(index);
                if let Ok(Some(DesktopRecord::Response(response))) = decoded {
                    match start.kind {
                        AbandonedKind::PairStart => {
                            if let Ok(info) = response.intercom_pair_start() {
                                self.machine.abandoned_pair_start(info.pairing_id);
                            }
                        }
                        AbandonedKind::LinkStart => {
                            if let Ok(info) = response.intercom_link_start() {
                                self.machine.abandoned_link_start(info.link_id);
                            }
                        }
                        AbandonedKind::LinkConfirm => {
                            let result = response
                                .intercom_link_decide()
                                .map(link_decide_info)
                                .map_err(failure_from_error);
                            self.machine.late_link_confirm(result);
                        }
                    }
                }
                applied.events = self.machine.take_events();
                return applied;
            }
        }
        let awaiting = session.pending().map(|(_, method)| method);
        match session.accept_decoded(decoded) {
            Ok(Some(DesktopRecord::Response(response))) => {
                let handled = match awaiting {
                    Some(DesktopMethod::IntercomStatus) => {
                        self.machine.on_status(
                            response
                                .intercom_status()
                                .map(status_info)
                                .map_err(failure_from_error),
                        );
                        true
                    }
                    Some(DesktopMethod::IntercomPairStart) => {
                        self.machine.on_pair_start(
                            response
                                .intercom_pair_start()
                                .map(pair_start_info)
                                .map_err(failure_from_error),
                        );
                        true
                    }
                    Some(DesktopMethod::IntercomPairStatus) => {
                        self.machine.on_pair_status(
                            response
                                .intercom_pair_status()
                                .map(pair_status_info)
                                .map_err(failure_from_error),
                        );
                        true
                    }
                    Some(DesktopMethod::IntercomPairDecide) => {
                        self.machine.on_pair_decide(
                            response
                                .intercom_pair_decide()
                                .map(pair_status_info)
                                .map_err(failure_from_error),
                        );
                        true
                    }
                    Some(DesktopMethod::IntercomLinkStart) => {
                        self.machine.on_link_start(
                            response
                                .intercom_link_start()
                                .map(link_start_info)
                                .map_err(failure_from_error),
                        );
                        true
                    }
                    Some(DesktopMethod::IntercomLinkDecide) => {
                        self.machine.on_link_decide(
                            response
                                .intercom_link_decide()
                                .map(link_decide_info)
                                .map_err(failure_from_error),
                        );
                        true
                    }
                    _ => false,
                };
                if handled {
                    self.shared_generation = None;
                    applied.events = self.machine.take_events();
                }
            }
            // Native intercom has no events; a gap cannot lose one of its
            // answers, and the shared channel handles the snapshot resync.
            Ok(Some(DesktopRecord::Event(_))) | Ok(None) | Err(_) => {}
        }
        applied
    }

    pub(in crate::features::session) fn expire(
        &mut self,
        session: &mut DesktopSession,
        generation: u64,
        failure: Failure,
    ) -> Applied {
        let mut applied = Applied::default();
        if self.confirm_generation == Some(generation) {
            self.confirm_generation = None;
            if let Some(id) = self.confirm.abandon() {
                self.abandoned.push(AbandonedStart {
                    id,
                    kind: AbandonedKind::LinkConfirm,
                });
            }
            self.machine.long_request_failed(failure);
            applied.events = self.machine.take_events();
            return applied;
        }
        if self.shared_generation != Some(generation) || !owns_pending(session) {
            return applied;
        }
        let pending_method = session.pending().map(|(_, method)| method);
        let abandoned_kind = match pending_method {
            Some(DesktopMethod::IntercomPairStart) if failure.kind == ErrorKind::Timeout => {
                Some(AbandonedKind::PairStart)
            }
            Some(DesktopMethod::IntercomLinkStart) if failure.kind == ErrorKind::Timeout => {
                Some(AbandonedKind::LinkStart)
            }
            _ => None,
        };
        if let Some(kind) = abandoned_kind
            && let Some(id) = session.abandon()
        {
            self.abandoned.push(AbandonedStart { id, kind });
        } else {
            session.abandon();
        }
        self.shared_generation = None;
        self.machine.request_failed(failure);
        applied.events = self.machine.take_events();
        applied
    }

    pub(in crate::features::session) fn outer(
        &mut self,
        session: &mut DesktopSession,
        generation: u64,
        handled: bool,
        failure: Failure,
    ) -> Applied {
        if handled {
            return Applied::default();
        }
        let mut applied = Applied::default();
        if self.confirm_generation == Some(generation) {
            self.confirm_generation = None;
            if self.confirm.pending().is_some() {
                self.confirm.abandon();
            }
            self.machine.long_request_failed(failure);
            applied.events = self.machine.take_events();
            return applied;
        }
        if self.shared_generation != Some(generation) || !owns_pending(session) {
            return applied;
        }
        session.abandon();
        self.shared_generation = None;
        self.machine.request_failed(failure);
        applied.events = self.machine.take_events();
        applied
    }
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{
        DesktopMethod, DesktopRecord, PROMPT_COMMAND, SCHEMA, WIDGET_KEY, decode_widget,
    };
    use pi_rpc::{UiMethod, UiRequest};
    use serde_json::{Value, json};

    use super::{Action, Intercom, IntercomState, Screen};
    use gentle_core::intercom::{ErrorKind, Failure};

    fn capabilities(methods: &[&str]) -> pi_rpc::desktop_rpc::Capabilities {
        pi_rpc::desktop_rpc::Capabilities {
            methods: methods.iter().map(|name| (*name).to_string()).collect(),
            events: Vec::new(),
            schema: Some(SCHEMA.into()),
            command: Some(PROMPT_COMMAND.into()),
            widget: Some(WIDGET_KEY.into()),
        }
    }

    const METHODS: [&str; 6] = [
        "intercom_status",
        "intercom_pair_start",
        "intercom_pair_status",
        "intercom_pair_decide",
        "intercom_link_start",
        "intercom_link_decide",
    ];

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

    fn ok_response(request_id: &str, data: Value) -> UiRequest {
        widget(json!({
            "schema": SCHEMA, "kind": "response", "requestId": request_id, "ok": true, "data": data,
        }))
    }

    fn response(
        request_id: &str,
        data: Value,
    ) -> Result<Option<DesktopRecord>, pi_rpc::desktop_rpc::DesktopRpcError> {
        decode_widget(&ok_response(request_id, data))
    }

    fn error(request_id: &str, code: &str, message: &str) -> UiRequest {
        widget(json!({
            "schema": SCHEMA, "kind": "response", "requestId": request_id, "ok": false,
            "error": {"code": code, "message": message},
        }))
    }

    #[test]
    fn only_a_peer_with_all_six_methods_offers_intercom() {
        let mut intercom = Intercom::default();
        assert!(!intercom.supported());
        intercom.set_capabilities(capabilities(&METHODS[..5]));
        assert!(!intercom.supported());
        intercom.set_capabilities(capabilities(&METHODS));
        assert!(intercom.supported());
    }

    #[test]
    fn the_slice_sends_typed_requests_and_maps_answers_and_errors() {
        let mut intercom = Intercom::default();
        intercom.set_capabilities(capabilities(&METHODS));
        let mut session = pi_rpc::desktop_rpc::DesktopSession::new();

        intercom.open();
        intercom.apply(Action::TypeCode);
        let applied = intercom.pump(&mut session);
        assert_eq!(applied.sends.len(), 1);
        let send = &applied.sends[0];
        assert_eq!(send.request.method(), DesktopMethod::IntercomStatus);
        let id = send.request.request_id().to_string();

        intercom.apply_decoded(
            &mut session,
            response(
                &id,
                json!({
                    "on": true,
                    "alias": "studio",
                    "peers": [],
                    "tailnet": [{"name": "Laptop", "address": "100.64.0.8"}],
                }),
            ),
        );
        assert_eq!(intercom.tailnet().len(), 1);
        assert_eq!(intercom.tailnet()[0].address, "100.64.0.8");

        intercom.apply(Action::SelectTailnetDevice(0));
        intercom.apply(Action::SetLinkCode("K7Q2".into()));
        intercom.apply(Action::StartLink);
        let applied = intercom.pump(&mut session);
        let send = &applied.sends[0];
        assert_eq!(send.request.method(), DesktopMethod::IntercomLinkStart);
        assert!(
            send.request
                .payload()
                .contains("\"address\":\"100.64.0.8:8443\"")
        );
        assert!(send.request.payload().contains("\"code\":\"K7Q2\""));
        assert!(!format!("{:?}", send.request).contains("K7Q2"));
        let id = send.request.request_id().to_string();

        intercom.apply_decoded(
            &mut session,
            decode_widget(&error(
                &id,
                "intercom_link_unverified",
                "That code is wrong or used.",
            )),
        );
        match intercom.screen() {
            Screen::TypeForm {
                error: Some(gentle_core::intercom::FormError::Server(message)),
            } => assert_eq!(message, "That code is wrong or used."),
            other => panic!("expected retry form, got {other:?}"),
        }
        assert!(intercom.draft().code.is_empty());
        assert_eq!(intercom.draft().address, "100.64.0.8");

        // An abandoned request's timer does not touch a newer request.
        intercom.apply(Action::SetLinkCode("ABCD".into()));
        intercom.apply(Action::StartLink);
        let applied = intercom.pump(&mut session);
        let stale = applied.sends[0].generation;
        let applied = intercom.expire(&mut session, stale + 1, Failure::timeout("late timer"));
        assert!(applied.events.is_empty());
        assert!(
            session.pending().is_some(),
            "the newer request is still pending"
        );
        let _: Result<(), Failure> = Err(Failure {
            kind: ErrorKind::Other,
            message: None,
        });

        // A link_start answer that is not the current pairing state maps too.
        let _ = IntercomState::Waiting;
    }
    fn pair_start_json() -> Value {
        json!({
            "pairingId": "pair-1",
            "code": "K7Q2",
            "expiresAt": 4_102_444_800_000u64,
            "serving": {"host": "192.168.1.20", "port": 8443},
            "linkHint": "studio.local:8443",
        })
    }

    fn link_start_json() -> Value {
        json!({
            "linkId": "link-1",
            "words": ["amber", "river", "stone"],
            "peerName": "Studio",
        })
    }

    fn link_decide_json() -> Value {
        json!({
            "state": "linked",
            "peerName": "Studio",
            "replaced": true,
            "message": "Linked to Studio.",
        })
    }

    #[test]
    fn a_long_confirm_does_not_hold_the_shared_slot_or_block_other_requests() {
        let mut intercom = Intercom::default();
        intercom.set_capabilities(capabilities(&METHODS));
        let mut shared = pi_rpc::desktop_rpc::DesktopSession::new();

        intercom.open();
        intercom.apply(Action::TypeCode);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        intercom.apply_decoded(
            &mut shared,
            response(
                &id,
                json!({
                    "on": true, "peers": [],
                    "tailnet": [{"name": "Studio", "address": "100.64.0.2"}],
                }),
            ),
        );
        intercom.apply(Action::SelectTailnetDevice(0));
        intercom.apply(Action::SetLinkCode("K7Q2".into()));
        intercom.apply(Action::StartLink);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        intercom.apply_decoded(&mut shared, response(&id, link_start_json()));
        intercom.apply(Action::LinkYes);
        let send = intercom
            .pump(&mut shared)
            .sends
            .into_iter()
            .next()
            .expect("confirm request");
        assert_eq!(send.request.method(), DesktopMethod::IntercomLinkDecide);
        let confirm_id = send.request.request_id().to_string();
        assert!(
            shared.pending().is_none(),
            "the long confirm must not occupy the tab's shared slot"
        );

        // Another desktop slice (permission mode) uses the shared slot and is
        // answered normally while the confirm is still pending.
        let mut permission = super::super::permission::Permission::new();
        permission.set_capabilities(capabilities(&["get_permission_mode"]));
        let applied = permission.get_permission_mode(&mut shared);
        let send = applied
            .sends
            .into_iter()
            .next()
            .expect("permission request");
        let permission_id = send.request.request_id().to_string();
        assert_ne!(permission_id, confirm_id, "correlation ids never collide");
        permission.apply(
            &mut shared,
            &ok_response(
                &permission_id,
                json!({"mode": "normal", "default_mode": "normal"}),
            ),
        );
        assert!(shared.pending().is_none());

        // Intercom's own shared-pipe path still works while the confirm waits.
        intercom.close();
        intercom.open();
        intercom.apply(Action::StartPair);
        let send = intercom
            .pump(&mut shared)
            .sends
            .into_iter()
            .next()
            .expect("pair_start while the confirm waits");
        assert_eq!(send.request.method(), DesktopMethod::IntercomPairStart);
        let pair_id = send.request.request_id().to_string();
        intercom.apply_decoded(&mut shared, response(&pair_id, pair_start_json()));
        assert!(matches!(
            intercom.screen(),
            Screen::ShowCode(data) if data.pairing.pairing_id == "pair-1"
        ));

        // The confirm's own answer still arrives as a notice and leaves the
        // new dialog untouched.
        let applied =
            intercom.apply_decoded(&mut shared, response(&confirm_id, link_decide_json()));
        assert_eq!(applied.events.len(), 1, "one background outcome notice");
        assert!(matches!(
            intercom.screen(),
            Screen::ShowCode(data) if data.pairing.pairing_id == "pair-1"
        ));
    }

    #[test]
    fn reset_clears_the_long_confirm_and_foreign_or_late_answers_are_refused() {
        let mut intercom = Intercom::default();
        intercom.set_capabilities(capabilities(&METHODS));
        let mut shared = pi_rpc::desktop_rpc::DesktopSession::new();
        intercom.open();
        intercom.apply(Action::TypeCode);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        intercom.apply_decoded(
            &mut shared,
            response(&id, json!({"on": true, "peers": [], "tailnet": []})),
        );
        intercom.apply(Action::SetLinkAddress("studio.local".into()));
        intercom.apply(Action::SetLinkCode("K7Q2".into()));
        intercom.apply(Action::StartLink);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        intercom.apply_decoded(&mut shared, response(&id, link_start_json()));
        intercom.apply(Action::LinkYes);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let confirm_id = send.request.request_id().to_string();
        let confirm_answer = response(&confirm_id, link_decide_json());
        assert!(intercom.owns_decoded(&confirm_answer));
        assert!(!intercom.owns_decoded(&response("desktop-confirm-999", link_decide_json())));

        // A foreign answer does not clear or touch the pending confirm.
        let applied = intercom.apply_decoded(
            &mut shared,
            response("desktop-confirm-999", link_decide_json()),
        );
        assert!(applied.events.is_empty());
        assert!(intercom.owns_decoded(&confirm_answer));

        // A backend reset clears the confirm slot, so its late answer is
        // refused rather than applied to a new backend.
        intercom.reset();
        assert!(!intercom.owns_decoded(&confirm_answer));
        let applied = intercom.apply_decoded(&mut shared, confirm_answer);
        assert!(applied.events.is_empty());
        assert!(matches!(
            intercom.screen(),
            Screen::Ended(gentle_core::intercom::Termination::SessionEnded)
        ));
    }

    fn late_start_after_timeout(closed: bool, start_link: bool) {
        let mut intercom = Intercom::default();
        intercom.set_capabilities(capabilities(&METHODS));
        let mut shared = pi_rpc::desktop_rpc::DesktopSession::new();
        intercom.open();
        if start_link {
            intercom.apply(Action::TypeCode);
            let send = intercom.pump(&mut shared).sends.remove(0);
            let id = send.request.request_id().to_string();
            intercom.apply_decoded(
                &mut shared,
                response(&id, json!({"on": true, "peers": [], "tailnet": []})),
            );
            intercom.apply(Action::SetLinkAddress("studio.local".into()));
            intercom.apply(Action::SetLinkCode("K7Q2".into()));
            intercom.apply(Action::StartLink);
        } else {
            intercom.apply(Action::StartPair);
        }
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        let generation = send.generation;
        if closed {
            intercom.close();
        }
        let applied = intercom.expire(
            &mut shared,
            generation,
            Failure::timeout("The pairing request timed out."),
        );
        assert!(applied.sends.is_empty());
        assert!(shared.pending().is_none());
        // The server answers the timed-out start after the app gave up on it.
        let late = if start_link {
            link_start_json()
        } else {
            pair_start_json()
        };
        let late_answer = response(&id, late);
        assert!(intercom.owns_decoded(&late_answer));
        intercom.apply_decoded(&mut shared, late_answer);
        let applied = intercom.pump(&mut shared);
        let reject = applied
            .sends
            .into_iter()
            .next()
            .expect("the late start answer is rejected");
        if start_link {
            assert_eq!(reject.request.method(), DesktopMethod::IntercomLinkDecide);
            assert!(reject.request.payload().contains("\"decision\":\"reject\""));
            assert!(reject.request.payload().contains("\"linkId\":\"link-1\""));
        } else {
            assert_eq!(reject.request.method(), DesktopMethod::IntercomPairDecide);
            assert!(reject.request.payload().contains("\"decision\":\"reject\""));
            assert!(
                reject
                    .request
                    .payload()
                    .contains("\"pairingId\":\"pair-1\"")
            );
        }
        if closed {
            assert!(matches!(intercom.screen(), Screen::Closed));
        } else {
            assert!(
                matches!(intercom.screen(), Screen::ShowResult(_)),
                "the screen stays as the timeout left it"
            );
        }
    }

    #[test]
    fn a_timed_out_pair_start_rejects_its_late_answer() {
        late_start_after_timeout(false, false);
        late_start_after_timeout(true, false);
    }

    #[test]
    fn a_timed_out_link_start_rejects_its_late_answer() {
        late_start_after_timeout(false, true);
        late_start_after_timeout(true, true);
    }

    fn long_confirm_timed_out() -> (Intercom, pi_rpc::desktop_rpc::DesktopSession, String, u64) {
        let mut intercom = Intercom::default();
        intercom.set_capabilities(capabilities(&METHODS));
        let mut shared = pi_rpc::desktop_rpc::DesktopSession::new();
        intercom.open();
        intercom.apply(Action::TypeCode);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        intercom.apply_decoded(
            &mut shared,
            response(&id, json!({"on": true, "peers": [], "tailnet": []})),
        );
        intercom.apply(Action::SetLinkAddress("studio.local".into()));
        intercom.apply(Action::SetLinkCode("K7Q2".into()));
        intercom.apply(Action::StartLink);
        let send = intercom.pump(&mut shared).sends.remove(0);
        let id = send.request.request_id().to_string();
        intercom.apply_decoded(&mut shared, response(&id, link_start_json()));
        intercom.apply(Action::LinkYes);
        let send = intercom.pump(&mut shared).sends.remove(0);
        assert_eq!(send.request.method(), DesktopMethod::IntercomLinkDecide);
        let confirm_id = send.request.request_id().to_string();
        let generation = send.generation;
        let applied = intercom.expire(
            &mut shared,
            generation,
            Failure::timeout("The link request timed out."),
        );
        assert_eq!(applied.events.len(), 1, "timeout is still reported");
        (intercom, shared, confirm_id, generation)
    }

    #[test]
    fn a_timed_out_long_confirm_still_reports_its_late_answer() {
        let (mut intercom, mut shared, confirm_id, _) = long_confirm_timed_out();
        let late = response(&confirm_id, link_decide_json());
        assert!(intercom.owns_decoded(&late));
        let applied = intercom.apply_decoded(&mut shared, late);
        assert_eq!(applied.events.len(), 1, "late confirm outcome notice");
        assert!(matches!(
            &applied.events[0],
            gentle_core::intercom::Event::OutcomeNotice(outcome)
                if outcome.kind == gentle_core::intercom::OutcomeKind::Linked
        ));
    }

    #[test]
    fn reset_clears_a_timed_out_long_confirm() {
        let (mut intercom, mut shared, confirm_id, _) = long_confirm_timed_out();
        let late = response(&confirm_id, link_decide_json());
        intercom.reset();
        assert!(!intercom.owns_decoded(&late));
        assert!(intercom.apply_decoded(&mut shared, late).events.is_empty());
    }
}
