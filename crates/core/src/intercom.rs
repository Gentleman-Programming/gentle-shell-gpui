//! LAN intercom pairing state shared by the desktop app: showing a code on
//! this machine or typing another machine's code, the three words both
//! owners compare, the outcomes, and the narrow state machine around the six
//! Desktop RPC methods. Pure: no clock, no RPC transport, no GPUI.

/// The port a picked Tailscale device gets when the typed address has none.
pub const DEFAULT_PORT: u16 = 8443;
/// Longest pairing code accepted by Gentle Shell, in UTF-16 code units.
pub const MAX_CODE_UNITS: usize = 32;
/// Longest optional name accepted by Gentle Shell, in UTF-16 code units:
/// the name this machine saves for the other machine.
pub const MAX_NAME_UNITS: usize = 32;
/// Longest `host:port` address accepted by Gentle Shell.
pub const MAX_ADDRESS_UNITS: usize = 262;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Confirm,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairState {
    Waiting,
    Confirming,
    Linked,
    Rejected,
    Expired,
    Failed,
}

impl PairState {
    pub fn is_end(self) -> bool {
        matches!(
            self,
            Self::Linked | Self::Rejected | Self::Expired | Self::Failed
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Termination {
    SessionEnded,
    TabClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    PairingBusy,
    LinkBusy,
    PairingNotFound,
    LinkNotFound,
    NotServing,
    LinkUnverified,
    LinkUnreachable,
    LinkRefused,
    LinkInvalid,
    Unavailable,
    InvalidRequest,
    Timeout,
    NotHandled,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: ErrorKind,
    pub message: Option<String>,
}

impl Failure {
    pub fn timeout(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Timeout,
            message: Some(message.into()),
        }
    }

    pub fn not_handled(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::NotHandled,
            message: Some(message.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailnetDevice {
    pub name: String,
    pub address: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusInfo {
    pub tailnet: Vec<TailnetDevice>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PairStartInfo {
    pub pairing_id: String,
    pub code: String,
    pub expires_at: u64,
    pub serving_host: String,
    pub serving_port: u16,
    pub link_hint: Option<String>,
}

impl std::fmt::Debug for PairStartInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairStartInfo")
            .field("pairing_id", &self.pairing_id)
            .field("code", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("serving_host", &self.serving_host)
            .field("serving_port", &self.serving_port)
            .field("link_hint", &self.link_hint)
            .finish()
    }
}

impl PairStartInfo {
    /// The address the other machine dials: `linkHint` when Gentle Shell
    /// sent one, else the serving host and port.
    pub fn address(&self) -> String {
        self.link_hint
            .clone()
            .unwrap_or_else(|| format!("{}:{}", self.serving_host, self.serving_port))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairStatusInfo {
    pub pairing_id: String,
    pub state: PairState,
    pub expires_at: u64,
    pub requester: Option<String>,
    pub words: Option<Vec<String>>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkStartInfo {
    pub link_id: String,
    pub words: Vec<String>,
    pub peer_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkDecideInfo {
    pub state: PairState,
    pub peer_name: String,
    pub replaced: Option<bool>,
    pub message: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LinkDraft {
    pub address: String,
    pub port: String,
    pub code: String,
    /// The optional name this machine saves for the other machine (the
    /// result reads "Linked to <name>" elsewhere).
    pub name: String,
}

impl Default for LinkDraft {
    fn default() -> Self {
        Self {
            address: String::new(),
            port: DEFAULT_PORT.to_string(),
            code: String::new(),
            name: String::new(),
        }
    }
}

impl std::fmt::Debug for LinkDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkDraft")
            .field("address", &self.address)
            .field("port", &self.port)
            .field("code", &"<redacted>")
            .field("name", &self.name)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormError {
    AddressMissing,
    AddressInvalid,
    PortInvalid,
    CodeMissing,
    CodeTooLong,
    NameTooLong,
    LinkWaiting,
    Server(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    ShowCode,
    TypeCode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeKind {
    Linked,
    Rejected,
    Expired,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub kind: OutcomeKind,
    pub message: Option<String>,
    pub replaced: bool,
    pub peer_name: Option<String>,
    pub back: Option<Path>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ShowCodeData {
    pub pairing: PairStartInfo,
    pub state: PairState,
    pub requester: Option<String>,
    pub words: Vec<String>,
    pub message: Option<String>,
    pub confirmed: bool,
    pub deciding: Option<Decision>,
}

impl std::fmt::Debug for ShowCodeData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShowCodeData")
            .field("pairing", &self.pairing)
            .field("state", &self.state)
            .field("requester", &self.requester)
            .field("words", &self.words)
            .field("message", &self.message)
            .field("confirmed", &self.confirmed)
            .field("deciding", &self.deciding)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkWordsData {
    pub link_id: String,
    pub peer_name: String,
    pub words: Vec<String>,
    pub deciding: Option<Decision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    ShowForm {
        address: String,
        error: Option<FormError>,
    },
    ShowStarting,
    ShowCode(ShowCodeData),
    ShowResult(Outcome),
    TypeForm {
        error: Option<FormError>,
    },
    LinkStarting,
    LinkWords(LinkWordsData),
    LinkWaiting {
        peer_name: String,
    },
    Ended(Termination),
    Closed,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Action {
    ShowCode,
    TypeCode,
    SetShowAddress(String),
    StartPair,
    PairYes,
    PairNo,
    SetLinkAddress(String),
    CommitLinkAddress,
    SetLinkPort(String),
    SetLinkCode(String),
    SetLinkName(String),
    SelectTailnetDevice(usize),
    StartLink,
    LinkYes,
    LinkNo,
    Back,
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ShowCode => f.write_str("ShowCode"),
            Self::TypeCode => f.write_str("TypeCode"),
            Self::SetShowAddress(value) => f.debug_tuple("SetShowAddress").field(value).finish(),
            Self::StartPair => f.write_str("StartPair"),
            Self::PairYes => f.write_str("PairYes"),
            Self::PairNo => f.write_str("PairNo"),
            Self::SetLinkAddress(value) => f.debug_tuple("SetLinkAddress").field(value).finish(),
            Self::CommitLinkAddress => f.write_str("CommitLinkAddress"),
            Self::SetLinkPort(value) => f.debug_tuple("SetLinkPort").field(value).finish(),
            Self::SetLinkCode(_) => f.debug_tuple("SetLinkCode").field(&"<redacted>").finish(),
            Self::SetLinkName(value) => f.debug_tuple("SetLinkName").field(value).finish(),
            Self::SelectTailnetDevice(index) => {
                f.debug_tuple("SelectTailnetDevice").field(index).finish()
            }
            Self::StartLink => f.write_str("StartLink"),
            Self::LinkYes => f.write_str("LinkYes"),
            Self::LinkNo => f.write_str("LinkNo"),
            Self::Back => f.write_str("Back"),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Command {
    Status,
    PairStart {
        address: Option<String>,
    },
    PairStatus {
        pairing_id: String,
    },
    PairDecide {
        pairing_id: String,
        decision: Decision,
    },
    LinkStart {
        address: String,
        code: String,
        name: Option<String>,
    },
    LinkDecide {
        link_id: String,
        decision: Decision,
    },
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status => f.write_str("Status"),
            Self::PairStart { address } => f
                .debug_struct("PairStart")
                .field("address", address)
                .finish(),
            Self::PairStatus { pairing_id } => f
                .debug_struct("PairStatus")
                .field("pairing_id", pairing_id)
                .finish(),
            Self::PairDecide {
                pairing_id,
                decision,
            } => f
                .debug_struct("PairDecide")
                .field("pairing_id", pairing_id)
                .field("decision", decision)
                .finish(),
            Self::LinkStart { address, name, .. } => f
                .debug_struct("LinkStart")
                .field("address", address)
                .field("code", &"<redacted>")
                .field("name", name)
                .finish(),
            Self::LinkDecide { link_id, decision } => f
                .debug_struct("LinkDecide")
                .field("link_id", link_id)
                .field("decision", decision)
                .finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    OutcomeNotice(Outcome),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Status,
    PairStart,
    PairStatus,
    PairDecide(Decision),
    LinkStart,
    LinkDecide(Decision),
}

fn target_of(command: &Command) -> Option<String> {
    match command {
        Command::PairStatus { pairing_id } | Command::PairDecide { pairing_id, .. } => {
            Some(pairing_id.clone())
        }
        Command::LinkDecide { link_id, .. } => Some(link_id.clone()),
        _ => None,
    }
}

impl Kind {
    fn of(command: &Command) -> Self {
        match command {
            Command::Status => Self::Status,
            Command::PairStart { .. } => Self::PairStart,
            Command::PairStatus { .. } => Self::PairStatus,
            Command::PairDecide { decision, .. } => Self::PairDecide(*decision),
            Command::LinkStart { .. } => Self::LinkStart,
            Command::LinkDecide { decision, .. } => Self::LinkDecide(*decision),
        }
    }
}

struct Queued {
    generation: u64,
    command: Command,
    keep_on_close: bool,
}

struct InFlight {
    generation: u64,
    kind: Kind,
    target: Option<String>,
}

pub struct Intercom {
    open: bool,
    generation: u64,
    screen: Screen,
    show_address: String,
    draft: LinkDraft,
    name_from_device: bool,
    draft_epoch: u64,
    tailnet: Vec<TailnetDevice>,
    status_requested: bool,
    queue: std::collections::VecDeque<Queued>,
    in_flight: Option<InFlight>,
    long_queue: Option<Queued>,
    long_in_flight: Option<InFlight>,
    events: Vec<Event>,
}

impl std::fmt::Debug for Intercom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Intercom")
            .field("open", &self.open)
            .field("generation", &self.generation)
            .field("screen", &self.screen)
            .field("draft", &self.draft)
            .finish()
    }
}

impl Intercom {
    pub fn new() -> Self {
        Self {
            open: false,
            generation: 0,
            screen: Screen::Closed,
            show_address: String::new(),
            draft: LinkDraft::default(),
            name_from_device: false,
            draft_epoch: 0,
            tailnet: Vec::new(),
            status_requested: false,
            queue: std::collections::VecDeque::new(),
            in_flight: None,
            long_queue: None,
            long_in_flight: None,
            events: Vec::new(),
        }
    }

    pub fn open(&mut self) {
        if self.open {
            self.close();
        }
        self.open = true;
        self.generation += 1;
        self.show_address.clear();
        self.draft = LinkDraft::default();
        self.name_from_device = false;
        self.draft_epoch += 1;
        self.tailnet.clear();
        self.status_requested = false;
        self.screen = Screen::ShowForm {
            address: String::new(),
            error: None,
        };
        self.queue.retain(|queued| queued.keep_on_close);
    }

    pub fn close(&mut self) {
        self.prepare_close();
    }

    /// Drop the dialog and queue the rejects its open pairing or link needs.
    /// Leaves in-flight cleanup to the late answer it is still owed.
    fn prepare_close(&mut self) -> bool {
        if !self.open {
            self.draft.code.clear();
            return false;
        }
        let closing_generation = self.generation;
        let in_flight_same = self
            .in_flight
            .as_ref()
            .filter(|op| op.generation == closing_generation)
            .map(|op| op.kind);
        let mut reject_pair = None;
        let mut reject_link = None;
        match &self.screen {
            Screen::ShowCode(data) if !data.state.is_end() => match in_flight_same {
                Some(Kind::PairStart) | Some(Kind::PairDecide(_)) => {}
                _ if data.deciding == Some(Decision::Reject) => {}
                _ => reject_pair = Some(data.pairing.pairing_id.clone()),
            },
            Screen::LinkWords(data)
                if !matches!(in_flight_same, Some(Kind::LinkDecide(_)))
                    && data.deciding != Some(Decision::Reject) =>
            {
                reject_link = Some(data.link_id.clone());
            }
            _ => {}
        }
        self.queue.retain(|queued| queued.keep_on_close);
        if let Some(pairing_id) = reject_pair {
            self.queue.push_back(Queued {
                generation: closing_generation,
                command: Command::PairDecide {
                    pairing_id,
                    decision: Decision::Reject,
                },
                keep_on_close: true,
            });
        }
        if let Some(link_id) = reject_link {
            self.queue.push_back(Queued {
                generation: closing_generation,
                command: Command::LinkDecide {
                    link_id,
                    decision: Decision::Reject,
                },
                keep_on_close: true,
            });
        }
        self.open = false;
        self.screen = Screen::Closed;
        self.draft.code.clear();
        self.draft_epoch += 1;
        self.generation += 1;
        true
    }

    pub fn session_ended(&mut self, reason: Termination) {
        let was_open = self.open;
        match reason {
            Termination::SessionEnded => {
                self.generation += 1;
                self.queue.clear();
                self.in_flight = None;
                self.long_queue = None;
                self.long_in_flight = None;
                self.draft.code.clear();
                self.draft_epoch += 1;
                if was_open {
                    self.screen = Screen::Ended(reason);
                }
            }
            Termination::TabClosed => {
                let was_open = self.prepare_close();
                if was_open {
                    self.screen = Screen::Ended(reason);
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.session_ended(Termination::SessionEnded);
    }

    pub fn apply(&mut self, action: Action) -> bool {
        if !self.open {
            return false;
        }
        match action {
            Action::SetShowAddress(value) => {
                let Screen::ShowForm { address, error } = &mut self.screen else {
                    return false;
                };
                if *address == value && error.is_none() {
                    return false;
                }
                self.show_address.clone_from(&value);
                *address = value;
                *error = None;
                true
            }
            Action::ShowCode => {
                if matches!(self.screen, Screen::TypeForm { .. }) {
                    self.screen = Screen::ShowForm {
                        address: self.show_address.clone(),
                        error: None,
                    };
                    true
                } else {
                    false
                }
            }
            Action::TypeCode => {
                if !matches!(self.screen, Screen::ShowForm { .. }) {
                    return false;
                }
                self.screen = Screen::TypeForm {
                    error: self.link_waiting().then_some(FormError::LinkWaiting),
                };
                if !self.status_requested {
                    self.status_requested = true;
                    self.enqueue(Command::Status, false);
                }
                true
            }
            Action::StartPair => {
                if !matches!(self.screen, Screen::ShowForm { .. }) {
                    return false;
                }
                let address = self.show_address.trim().to_string();
                let address = if address.is_empty() {
                    None
                } else if valid_address(&address) {
                    Some(address)
                } else {
                    self.screen = Screen::ShowForm {
                        address: self.show_address.clone(),
                        error: Some(FormError::AddressInvalid),
                    };
                    return true;
                };
                self.screen = Screen::ShowStarting;
                self.enqueue(Command::PairStart { address }, false);
                true
            }
            Action::PairYes => {
                let Screen::ShowCode(data) = &mut self.screen else {
                    return false;
                };
                if data.state != PairState::Confirming || data.confirmed || data.deciding.is_some()
                {
                    return false;
                }
                let pairing_id = data.pairing.pairing_id.clone();
                data.deciding = Some(Decision::Confirm);
                self.enqueue(
                    Command::PairDecide {
                        pairing_id,
                        decision: Decision::Confirm,
                    },
                    false,
                );
                true
            }
            Action::PairNo => {
                let Screen::ShowCode(data) = &mut self.screen else {
                    return false;
                };
                if data.state != PairState::Confirming || data.deciding.is_some() {
                    return false;
                }
                let pairing_id = data.pairing.pairing_id.clone();
                data.deciding = Some(Decision::Reject);
                self.enqueue(
                    Command::PairDecide {
                        pairing_id,
                        decision: Decision::Reject,
                    },
                    true,
                );
                true
            }
            Action::SetLinkAddress(value) => self.set_link_field(Field::Address, value),
            Action::CommitLinkAddress => self.commit_link_address(),
            Action::SetLinkPort(value) => self.set_link_field(Field::Port, value),
            Action::SetLinkCode(value) => self.set_link_field(Field::Code, value),
            Action::SetLinkName(value) => self.set_link_field(Field::Name, value),
            Action::SelectTailnetDevice(index) => {
                if !matches!(self.screen, Screen::TypeForm { .. }) {
                    return false;
                }
                let Some(device) = self.tailnet.get(index).cloned() else {
                    return false;
                };
                self.draft.address = device.address;
                if (1..=MAX_NAME_UNITS).contains(&device.name.encode_utf16().count()) {
                    self.draft.name = device.name;
                    self.name_from_device = true;
                } else {
                    if self.name_from_device {
                        self.draft.name.clear();
                    }
                    self.name_from_device = false;
                }
                if self.draft.port.trim().is_empty() {
                    self.draft.port = DEFAULT_PORT.to_string();
                }
                self.draft_epoch += 1;
                self.screen = Screen::TypeForm { error: None };
                true
            }
            Action::StartLink => {
                if !matches!(self.screen, Screen::TypeForm { .. }) {
                    return false;
                }
                self.commit_link_address();
                if self.link_waiting() {
                    self.screen = Screen::TypeForm {
                        error: Some(FormError::LinkWaiting),
                    };
                    return true;
                }
                match self.draft.validate() {
                    Ok((address, name)) => {
                        let code = self.draft.code.clone();
                        self.screen = Screen::LinkStarting;
                        self.enqueue(
                            Command::LinkStart {
                                address,
                                code,
                                name,
                            },
                            false,
                        );
                        true
                    }
                    Err(error) => {
                        self.screen = Screen::TypeForm { error: Some(error) };
                        true
                    }
                }
            }
            Action::LinkYes => {
                if self.link_waiting() {
                    return false;
                }
                let Screen::LinkWords(data) = &mut self.screen else {
                    return false;
                };
                if data.deciding.is_some() {
                    return false;
                }
                let link_id = data.link_id.clone();
                let peer_name = data.peer_name.clone();
                data.deciding = Some(Decision::Confirm);
                self.screen = Screen::LinkWaiting { peer_name };
                self.long_queue = Some(Queued {
                    generation: self.generation,
                    command: Command::LinkDecide {
                        link_id,
                        decision: Decision::Confirm,
                    },
                    keep_on_close: true,
                });
                true
            }
            Action::LinkNo => {
                let Screen::LinkWords(data) = &mut self.screen else {
                    return false;
                };
                if data.deciding.is_some() {
                    return false;
                }
                let link_id = data.link_id.clone();
                data.deciding = Some(Decision::Reject);
                self.enqueue(
                    Command::LinkDecide {
                        link_id,
                        decision: Decision::Reject,
                    },
                    true,
                );
                true
            }
            Action::Back => {
                let Screen::ShowResult(outcome) = &self.screen else {
                    return false;
                };
                match outcome.back {
                    Some(Path::ShowCode) => {
                        self.screen = Screen::ShowForm {
                            address: self.show_address.clone(),
                            error: None,
                        };
                        true
                    }
                    Some(Path::TypeCode) => {
                        self.screen = Screen::TypeForm { error: None };
                        true
                    }
                    None => false,
                }
            }
        }
    }

    fn commit_link_address(&mut self) -> bool {
        if !matches!(self.screen, Screen::TypeForm { .. }) {
            return false;
        }
        let Some((host, port)) = split_host_port(&self.draft.address) else {
            return false;
        };
        if self.draft.address == host && self.draft.port == port {
            return false;
        }
        self.draft.address = host;
        self.draft.port = port;
        self.draft_epoch += 1;
        if let Screen::TypeForm { error } = &mut self.screen {
            *error = None;
        }
        true
    }

    fn set_link_field(&mut self, field: Field, value: String) -> bool {
        if !matches!(self.screen, Screen::TypeForm { .. }) {
            return false;
        }
        if matches!(field, Field::Name) {
            self.name_from_device = false;
        }
        let slot = match field {
            Field::Address => &mut self.draft.address,
            Field::Port => &mut self.draft.port,
            Field::Code => &mut self.draft.code,
            Field::Name => &mut self.draft.name,
        };
        if *slot == value {
            return false;
        }
        *slot = value;
        self.screen = Screen::TypeForm { error: None };
        true
    }

    fn enqueue(&mut self, command: Command, keep_on_close: bool) {
        self.queue.push_back(Queued {
            generation: self.generation,
            command,
            keep_on_close,
        });
    }

    fn take_in_flight(&mut self, kind: Kind) -> Option<InFlight> {
        match &self.in_flight {
            Some(op) if op.kind == kind => self.in_flight.take(),
            _ => None,
        }
    }

    fn take_decision(&mut self) -> Option<(InFlight, Decision)> {
        let decision = match &self.in_flight.as_ref()?.kind {
            Kind::PairDecide(decision) | Kind::LinkDecide(decision) => *decision,
            _ => return None,
        };
        self.in_flight.take().map(|op| (op, decision))
    }

    fn enqueue_late_reject(&mut self, generation: u64, command: Command) {
        self.queue.push_front(Queued {
            generation,
            command,
            keep_on_close: true,
        });
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn draft(&self) -> &LinkDraft {
        &self.draft
    }

    pub fn draft_epoch(&self) -> u64 {
        self.draft_epoch
    }

    /// A link confirm is still waiting for the other machine.
    pub fn link_waiting(&self) -> bool {
        self.long_queue.is_some() || self.long_in_flight.is_some()
    }

    pub fn tailnet(&self) -> &[TailnetDevice] {
        &self.tailnet
    }

    pub fn poll_tick_at(&mut self, now_ms: u64) -> bool {
        if self.open
            && let Screen::ShowCode(data) = &self.screen
            && !data.state.is_end()
            && now_ms >= data.pairing.expires_at
        {
            self.screen = Screen::ShowResult(Outcome {
                kind: OutcomeKind::Expired,
                message: None,
                replaced: false,
                peer_name: None,
                back: None,
            });
            return false;
        }
        self.poll_tick()
    }

    pub fn poll_tick(&mut self) -> bool {
        if !self.wants_poll() || self.in_flight.is_some() {
            return false;
        }
        if matches!(&self.screen, Screen::ShowCode(data) if data.deciding.is_some()) {
            return false;
        }
        if self.queue.iter().any(|q| {
            matches!(
                q.command,
                Command::PairStatus { .. } | Command::PairDecide { .. }
            )
        }) {
            return false;
        }
        let Screen::ShowCode(data) = &self.screen else {
            return false;
        };
        let pairing_id = data.pairing.pairing_id.clone();
        self.enqueue(Command::PairStatus { pairing_id }, false);
        true
    }

    pub fn wants_poll(&self) -> bool {
        self.open
            && matches!(
                &self.screen,
                Screen::ShowCode(data) if !data.state.is_end()
            )
    }

    pub fn next_command(&mut self) -> Option<Command> {
        if self.in_flight.is_some() {
            return None;
        }
        let queued = self.queue.pop_front()?;
        self.in_flight = Some(InFlight {
            generation: queued.generation,
            kind: Kind::of(&queued.command),
            target: target_of(&queued.command),
        });
        Some(queued.command)
    }

    /// The long link confirm, on its own slot so the shared channel stays
    /// free for every other request.
    pub fn next_long_command(&mut self) -> Option<Command> {
        if self.long_in_flight.is_some() {
            return None;
        }
        let queued = self.long_queue.take()?;
        self.long_in_flight = Some(InFlight {
            generation: queued.generation,
            kind: Kind::of(&queued.command),
            target: target_of(&queued.command),
        });
        Some(queued.command)
    }

    pub fn on_status(&mut self, result: Result<StatusInfo, Failure>) {
        let Some(op) = self.take_in_flight(Kind::Status) else {
            return;
        };
        if !self.open || op.generation != self.generation {
            return;
        }
        match result {
            Ok(info) => self.tailnet = info.tailnet,
            Err(_) => self.status_requested = false,
        }
    }

    pub fn on_pair_start(&mut self, result: Result<PairStartInfo, Failure>) {
        let Some(op) = self.take_in_flight(Kind::PairStart) else {
            return;
        };
        let current = self.open
            && op.generation == self.generation
            && matches!(self.screen, Screen::ShowStarting);
        match result {
            Ok(info) => {
                if current {
                    self.screen = Screen::ShowCode(ShowCodeData {
                        pairing: info,
                        state: PairState::Waiting,
                        requester: None,
                        words: Vec::new(),
                        message: None,
                        confirmed: false,
                        deciding: None,
                    });
                } else {
                    self.enqueue_late_reject(
                        op.generation,
                        Command::PairDecide {
                            pairing_id: info.pairing_id,
                            decision: Decision::Reject,
                        },
                    );
                }
            }
            Err(failure) => {
                if current {
                    self.screen = Screen::ShowResult(Outcome {
                        kind: OutcomeKind::Failed,
                        message: failure.message,
                        replaced: false,
                        peer_name: None,
                        back: Some(Path::ShowCode),
                    });
                }
            }
        }
    }

    pub fn on_pair_status(&mut self, result: Result<PairStatusInfo, Failure>) {
        let Some(op) = self.take_in_flight(Kind::PairStatus) else {
            return;
        };
        if !self.open || op.generation != self.generation {
            return;
        }
        if !op.target.as_deref().is_some_and(|target| {
            matches!(&self.screen, Screen::ShowCode(data)
                if data.pairing.pairing_id == target && !data.state.is_end())
        }) {
            return;
        }
        match result {
            Ok(status) => {
                let mut ended = None;
                if let Screen::ShowCode(data) = &mut self.screen {
                    if data.pairing.pairing_id != status.pairing_id {
                        return;
                    }
                    data.state = status.state;
                    data.pairing.expires_at = status.expires_at;
                    data.requester = status.requester.clone();
                    data.words = status.words.clone().unwrap_or_default();
                    data.message = status.message.clone();
                    if status.state.is_end() {
                        ended = Some(outcome_from_pair_status(status));
                    }
                }
                if let Some(outcome) = ended {
                    self.screen = Screen::ShowResult(outcome);
                }
            }
            Err(failure) if failure.kind == ErrorKind::PairingNotFound => {
                self.screen = Screen::ShowResult(Outcome {
                    kind: OutcomeKind::Failed,
                    message: failure.message,
                    replaced: false,
                    peer_name: None,
                    back: None,
                });
            }
            Err(_) => {}
        }
    }

    pub fn on_pair_decide(&mut self, result: Result<PairStatusInfo, Failure>) {
        let Some((op, decision)) = self.take_decision() else {
            return;
        };
        if !matches!(op.kind, Kind::PairDecide(_)) {
            self.in_flight = Some(op);
            return;
        }
        let current = self.open && op.generation == self.generation;
        match result {
            Ok(status) => {
                if decision == Decision::Reject {
                    let mut ended = None;
                    if current
                        && let Screen::ShowCode(data) = &mut self.screen
                        && data.pairing.pairing_id == status.pairing_id
                    {
                        if status.state.is_end() {
                            ended = Some(outcome_from_pair_status(status));
                        } else {
                            data.deciding = None;
                            data.message = status.message;
                        }
                    }
                    if let Some(outcome) = ended {
                        self.screen = Screen::ShowResult(outcome);
                    }
                } else if current
                    && status.state.is_end()
                    && op.target.as_deref() == Some(status.pairing_id.as_str())
                {
                    self.screen = Screen::ShowResult(outcome_from_pair_status(status));
                } else if current {
                    let mut ended = None;
                    if let Screen::ShowCode(data) = &mut self.screen
                        && data.pairing.pairing_id == status.pairing_id
                    {
                        if status.state.is_end() {
                            ended = Some(outcome_from_pair_status(status));
                        } else {
                            data.deciding = None;
                            data.confirmed = true;
                            data.state = status.state;
                            data.pairing.expires_at = status.expires_at;
                            data.requester = status.requester;
                            data.words = status.words.unwrap_or_default();
                            data.message = status.message;
                        }
                    }
                    if let Some(outcome) = ended {
                        self.screen = Screen::ShowResult(outcome);
                    }
                } else if !status.state.is_end() {
                    self.enqueue_late_reject(
                        op.generation,
                        Command::PairDecide {
                            pairing_id: status.pairing_id,
                            decision: Decision::Reject,
                        },
                    );
                }
            }
            Err(failure) => {
                let missing = failure.kind == ErrorKind::PairingNotFound;
                let transient = matches!(failure.kind, ErrorKind::Timeout | ErrorKind::NotHandled);
                let live = current && matches!(self.screen, Screen::ShowCode(_));
                if current && let Screen::ShowCode(data) = &mut self.screen {
                    data.deciding = None;
                    if !transient {
                        self.screen = Screen::ShowResult(Outcome {
                            kind: OutcomeKind::Failed,
                            message: failure.message,
                            replaced: false,
                            peer_name: None,
                            back: Some(Path::ShowCode),
                        });
                    }
                }
                if decision == Decision::Confirm
                    && !missing
                    && (!live || !transient)
                    && let Some(pairing_id) = op.target
                {
                    self.enqueue_cleanup_reject(Command::PairDecide {
                        pairing_id,
                        decision: Decision::Reject,
                    });
                }
            }
        }
    }

    pub fn on_link_start(&mut self, result: Result<LinkStartInfo, Failure>) {
        let Some(op) = self.take_in_flight(Kind::LinkStart) else {
            return;
        };
        let current = self.open
            && op.generation == self.generation
            && matches!(self.screen, Screen::LinkStarting);
        match result {
            Ok(info) => {
                if current {
                    self.draft.code.clear();
                    self.draft_epoch += 1;
                    self.screen = Screen::LinkWords(LinkWordsData {
                        link_id: info.link_id,
                        peer_name: info.peer_name,
                        words: info.words,
                        deciding: None,
                    });
                } else {
                    self.enqueue_late_reject(
                        op.generation,
                        Command::LinkDecide {
                            link_id: info.link_id,
                            decision: Decision::Reject,
                        },
                    );
                }
            }
            Err(failure) => {
                if current {
                    self.draft.code.clear();
                    self.draft_epoch += 1;
                    if failure.kind == ErrorKind::LinkUnverified {
                        self.screen = Screen::TypeForm {
                            error: Some(FormError::Server(failure.message.unwrap_or_default())),
                        };
                    } else {
                        self.screen = Screen::ShowResult(Outcome {
                            kind: OutcomeKind::Failed,
                            message: failure.message,
                            replaced: false,
                            peer_name: None,
                            back: Some(Path::TypeCode),
                        });
                    }
                }
            }
        }
    }

    pub fn on_link_decide(&mut self, result: Result<LinkDecideInfo, Failure>) {
        let Some((op, decision)) = self.take_decision() else {
            return;
        };
        if !matches!(op.kind, Kind::LinkDecide(_)) {
            self.in_flight = Some(op);
            return;
        }
        if decision == Decision::Confirm {
            self.apply_link_confirm(op, result);
            return;
        }
        let current = self.open && op.generation == self.generation;
        if !current {
            return;
        }
        match result {
            Ok(info) => self.screen = Screen::ShowResult(link_outcome(info)),
            Err(failure) => {
                self.screen = Screen::ShowResult(Outcome {
                    kind: OutcomeKind::Failed,
                    message: failure.message,
                    replaced: false,
                    peer_name: None,
                    back: None,
                });
            }
        }
    }

    /// The answer to the long link confirm, on its own slot.
    pub fn on_link_confirm(&mut self, result: Result<LinkDecideInfo, Failure>) {
        let Some(op) = self.long_in_flight.take() else {
            return;
        };
        if !matches!(op.kind, Kind::LinkDecide(Decision::Confirm)) {
            self.long_in_flight = Some(op);
            return;
        }
        self.apply_link_confirm(op, result);
    }

    fn apply_link_confirm(&mut self, op: InFlight, result: Result<LinkDecideInfo, Failure>) {
        let current = self.open && op.generation == self.generation;
        let outcome = match result {
            Ok(info) => link_outcome(info),
            Err(failure) => Outcome {
                kind: OutcomeKind::Failed,
                message: failure.message,
                replaced: false,
                peer_name: None,
                back: None,
            },
        };
        self.events.push(Event::OutcomeNotice(outcome.clone()));
        if current && matches!(self.screen, Screen::LinkWaiting { .. }) {
            self.screen = Screen::ShowResult(outcome);
            return;
        }
        if let Screen::TypeForm { error } = &mut self.screen
            && matches!(error, Some(FormError::LinkWaiting))
        {
            *error = None;
        }
    }

    /// The long link confirm failed without an answer (timeout, not handled,
    /// or the transport dropped it).
    pub fn long_request_failed(&mut self, failure: Failure) {
        let Some(op) = self.long_in_flight.take() else {
            return;
        };
        self.apply_link_confirm(op, Err(failure));
    }

    pub fn late_link_confirm(&mut self, result: Result<LinkDecideInfo, Failure>) {
        let outcome = match result {
            Ok(info) => link_outcome(info),
            Err(failure) => Outcome {
                kind: OutcomeKind::Failed,
                message: failure.message,
                replaced: false,
                peer_name: None,
                back: None,
            },
        };
        self.events.push(Event::OutcomeNotice(outcome));
    }

    pub fn request_failed(&mut self, failure: Failure) {
        let Some(op) = self.in_flight.take() else {
            return;
        };
        let current = self.open && op.generation == self.generation;
        let recoverable = matches!(failure.kind, ErrorKind::Timeout | ErrorKind::NotHandled);
        match op.kind {
            Kind::Status => {
                self.status_requested = false;
            }
            Kind::PairStatus => {}
            Kind::PairStart => {
                if current {
                    self.screen = Screen::ShowResult(Outcome {
                        kind: OutcomeKind::Failed,
                        message: failure.message,
                        replaced: false,
                        peer_name: None,
                        back: Some(Path::ShowCode),
                    });
                }
            }
            Kind::PairDecide(decision) => {
                if decision == Decision::Confirm {
                    if recoverable {
                        // The pairing is still alive; its id is known. Go back
                        // to polling instead of declaring it failed.
                        if current && let Screen::ShowCode(data) = &mut self.screen {
                            data.deciding = None;
                        } else if !current && let Some(pairing_id) = op.target {
                            self.enqueue_cleanup_reject(Command::PairDecide {
                                pairing_id,
                                decision: Decision::Reject,
                            });
                        }
                    } else if current && let Screen::ShowCode(data) = &mut self.screen {
                        data.deciding = None;
                        self.screen = Screen::ShowResult(Outcome {
                            kind: OutcomeKind::Failed,
                            message: failure.message,
                            replaced: false,
                            peer_name: None,
                            back: Some(Path::ShowCode),
                        });
                        if failure.kind != ErrorKind::PairingNotFound
                            && let Some(pairing_id) = op.target.clone()
                        {
                            self.enqueue_cleanup_reject(Command::PairDecide {
                                pairing_id,
                                decision: Decision::Reject,
                            });
                        }
                    } else if !current
                        && failure.kind != ErrorKind::PairingNotFound
                        && let Some(pairing_id) = op.target
                    {
                        self.enqueue_cleanup_reject(Command::PairDecide {
                            pairing_id,
                            decision: Decision::Reject,
                        });
                    }
                } else if current && matches!(self.screen, Screen::ShowCode(_)) {
                    if let Screen::ShowCode(data) = &mut self.screen {
                        data.deciding = None;
                    }
                    self.screen = Screen::ShowResult(Outcome {
                        kind: OutcomeKind::Failed,
                        message: failure.message,
                        replaced: false,
                        peer_name: None,
                        back: Some(Path::ShowCode),
                    });
                }
            }
            Kind::LinkStart => {
                if current {
                    self.draft.code.clear();
                    self.draft_epoch += 1;
                    self.screen = Screen::ShowResult(Outcome {
                        kind: OutcomeKind::Failed,
                        message: failure.message,
                        replaced: false,
                        peer_name: None,
                        back: Some(Path::TypeCode),
                    });
                }
            }
            Kind::LinkDecide(decision) => {
                if decision == Decision::Confirm {
                    self.apply_link_confirm(op, Err(failure));
                } else if current && matches!(self.screen, Screen::LinkWords(_)) {
                    self.screen = Screen::ShowResult(Outcome {
                        kind: OutcomeKind::Failed,
                        message: failure.message,
                        replaced: false,
                        peer_name: None,
                        back: None,
                    });
                }
            }
        }
    }

    /// A late Ok answer to an abandoned start still needs its server slot
    /// rejected; it never moves the screen.
    pub fn abandoned_pair_start(&mut self, pairing_id: String) {
        self.enqueue_cleanup_reject(Command::PairDecide {
            pairing_id,
            decision: Decision::Reject,
        });
    }

    pub fn abandoned_link_start(&mut self, link_id: String) {
        self.enqueue_cleanup_reject(Command::LinkDecide {
            link_id,
            decision: Decision::Reject,
        });
    }

    fn enqueue_cleanup_reject(&mut self, command: Command) {
        self.queue.push_front(Queued {
            generation: u64::MAX,
            command,
            keep_on_close: true,
        });
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }
}

#[derive(Clone, Copy)]
enum Field {
    Address,
    Port,
    Code,
    Name,
}

fn outcome_kind(state: PairState) -> OutcomeKind {
    match state {
        PairState::Linked => OutcomeKind::Linked,
        PairState::Rejected => OutcomeKind::Rejected,
        PairState::Expired => OutcomeKind::Expired,
        PairState::Failed | PairState::Waiting | PairState::Confirming => OutcomeKind::Failed,
    }
}

fn outcome_from_pair_status(status: PairStatusInfo) -> Outcome {
    Outcome {
        kind: outcome_kind(status.state),
        message: status.message,
        replaced: false,
        peer_name: status.requester,
        back: None,
    }
}

fn link_outcome(info: LinkDecideInfo) -> Outcome {
    Outcome {
        kind: outcome_kind(info.state),
        message: Some(info.message),
        replaced: info.replaced.unwrap_or(false),
        peer_name: Some(info.peer_name),
        back: None,
    }
}

fn valid_host(host: &str) -> bool {
    if host.is_empty()
        || host
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    if host.starts_with('[') {
        let Some(inner) = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
        else {
            return false;
        };
        return !inner.is_empty() && !inner.contains(['[', ']']) && inner.contains(':');
    }
    !host.contains([':', '[', ']'])
}

fn valid_address(address: &str) -> bool {
    let units = address.encode_utf16().count();
    if units == 0 || units > MAX_ADDRESS_UNITS {
        return false;
    }
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    valid_host(host)
        && (1..=5).contains(&port.len())
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0)
}

/// Split a pasted `host:port` (or `[IPv6]:port`) into the fields it shows:
/// the address field keeps the host (IPv6 keeps its brackets) and the port
/// field takes the port. A bare IPv6 address or a host alone stays whole.
fn split_host_port(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = format!("[{}]", &rest[..close]);
        let port = rest[close + 1..].strip_prefix(':')?;
        if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        return Some((host, port.to_string()));
    }
    let (host, port) = value.split_once(':')?;
    if host.is_empty()
        || port.is_empty()
        || port.contains(':')
        || !port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((host.to_string(), port.to_string()))
}

impl LinkDraft {
    pub fn validate(&self) -> Result<(String, Option<String>), FormError> {
        let raw_address = self.address.trim();
        if raw_address.is_empty() {
            return Err(FormError::AddressMissing);
        }
        let (host, explicit_port) = match split_host_port(raw_address) {
            Some((host, port)) => (host, Some(port)),
            None => (raw_address.to_string(), None),
        };
        let host_for_address = if host.starts_with('[') {
            if !valid_host(&host) {
                return Err(FormError::AddressInvalid);
            }
            host
        } else if host.contains(':') {
            if host.parse::<std::net::Ipv6Addr>().is_err() {
                return Err(FormError::AddressInvalid);
            }
            format!("[{host}]")
        } else {
            if !valid_host(&host) {
                return Err(FormError::AddressInvalid);
            }
            host
        };
        let port_text = explicit_port.unwrap_or_else(|| self.port.trim().to_string());
        let port: u16 = port_text.parse().map_err(|_| FormError::PortInvalid)?;
        if port == 0 {
            return Err(FormError::PortInvalid);
        }
        let address = format!("{host_for_address}:{port}");
        if address.encode_utf16().count() > MAX_ADDRESS_UNITS {
            return Err(FormError::AddressInvalid);
        }
        let code_units = self.code.encode_utf16().count();
        if code_units == 0 {
            return Err(FormError::CodeMissing);
        }
        if code_units > MAX_CODE_UNITS {
            return Err(FormError::CodeTooLong);
        }
        let name = self.name.trim();
        let name = if name.is_empty() {
            None
        } else if name.encode_utf16().count() > MAX_NAME_UNITS {
            return Err(FormError::NameTooLong);
        } else {
            Some(name.to_string())
        };
        Ok((address, name))
    }
}

impl Default for Intercom {
    fn default() -> Self {
        Self::new()
    }
}

/// Whole seconds left before `expires_at_ms` (Unix milliseconds), never
/// wrapping below zero. Rounds up, so a code with 900 ms left shows 1 s.
pub fn remaining_seconds(expires_at_ms: u64, now_ms: u64) -> u64 {
    let left = expires_at_ms.saturating_sub(now_ms);
    left.div_ceil(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Intercom {
        let mut machine = Intercom::new();
        machine.open();
        machine
    }

    fn started() -> PairStartInfo {
        PairStartInfo {
            pairing_id: "pair-1".into(),
            code: "K7Q2-SECRET".into(),
            expires_at: 1_700_000_600_000,
            serving_host: "192.168.1.20".into(),
            serving_port: 8443,
            link_hint: Some("studio.local:8443".into()),
        }
    }

    fn confirming(words: &[&str]) -> PairStatusInfo {
        PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Confirming,
            expires_at: 1_700_000_600_000,
            requester: Some("Ana's laptop".into()),
            words: Some(words.iter().map(|word| (*word).to_string()).collect()),
            message: None,
        }
    }

    fn linked(peer: &str, replaced: Option<bool>, message: &str) -> LinkDecideInfo {
        LinkDecideInfo {
            state: PairState::Linked,
            peer_name: peer.into(),
            replaced,
            message: message.into(),
        }
    }

    fn words(machine: &Intercom) -> Vec<String> {
        match machine.screen() {
            Screen::ShowCode(data) => data.words.clone(),
            Screen::LinkWords(data) => data.words.clone(),
            other => panic!("not on a words screen: {other:?}"),
        }
    }

    #[test]
    fn show_code_path_polls_shows_words_confirms_and_ends_linked() {
        let mut machine = open();
        assert!(matches!(
            machine.screen(),
            Screen::ShowForm { address, error: None } if address.is_empty()
        ));
        assert!(!machine.wants_poll());

        machine.apply(Action::StartPair);
        let command = machine.next_command().expect("pair_start");
        assert!(matches!(command, Command::PairStart { address: None }));
        machine.on_pair_start(Ok(started()));

        match machine.screen() {
            Screen::ShowCode(data) => {
                assert_eq!(data.pairing.code, "K7Q2-SECRET");
                assert_eq!(data.pairing.address(), "studio.local:8443");
                assert_eq!(data.state, PairState::Waiting);
            }
            other => panic!("expected code screen, got {other:?}"),
        }
        assert!(machine.wants_poll());

        assert!(machine.poll_tick(), "first poll is owed");
        let poll = machine.next_command().expect("pair_status");
        assert!(matches!(
            poll,
            Command::PairStatus { pairing_id } if pairing_id == "pair-1"
        ));

        machine.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));
        assert_eq!(words(&machine), ["amber", "river", "stone"]);
        match machine.screen() {
            Screen::ShowCode(data) => {
                assert_eq!(data.state, PairState::Confirming);
                assert_eq!(data.requester.as_deref(), Some("Ana's laptop"));
            }
            other => panic!("expected confirming, got {other:?}"),
        }

        machine.apply(Action::PairYes);
        let decide = machine.next_command().expect("pair_decide");
        assert!(matches!(
            decide,
            Command::PairDecide {
                pairing_id,
                decision: Decision::Confirm
            } if pairing_id == "pair-1"
        ));
        machine.on_pair_decide(Ok(PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Linked,
            expires_at: 1_700_000_600_000,
            requester: None,
            words: None,
            message: Some("Linked. The two machines can talk now.".into()),
        }));

        match machine.screen() {
            Screen::ShowResult(outcome) => {
                assert_eq!(outcome.kind, OutcomeKind::Linked);
                assert_eq!(
                    outcome.message.as_deref(),
                    Some("Linked. The two machines can talk now.")
                );
                assert!(!outcome.replaced);
            }
            other => panic!("expected result, got {other:?}"),
        }
        assert!(!machine.wants_poll());
    }

    #[test]
    fn polls_never_overlap_and_resume_after_each_answer() {
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command();
        machine.on_pair_start(Ok(started()));

        assert!(machine.poll_tick());
        assert!(!machine.poll_tick(), "a poll is already queued");
        let _ = machine.next_command().expect("first poll");
        assert!(!machine.poll_tick(), "a poll is already in flight");
        assert!(!machine.poll_tick());

        machine.on_pair_status(Ok(PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Waiting,
            expires_at: 1_700_000_600_000,
            requester: None,
            words: None,
            message: None,
        }));
        assert!(machine.poll_tick(), "the next poll is owed");
        assert!(matches!(
            machine.next_command(),
            Some(Command::PairStatus { .. })
        ));
    }

    #[test]
    fn show_code_outcomes_keep_gentle_shells_message() {
        for (state, kind) in [
            (PairState::Rejected, OutcomeKind::Rejected),
            (PairState::Expired, OutcomeKind::Expired),
            (PairState::Failed, OutcomeKind::Failed),
        ] {
            let mut machine = open();
            machine.apply(Action::StartPair);
            let _ = machine.next_command();
            machine.on_pair_start(Ok(started()));
            machine.poll_tick();
            let _ = machine.next_command().expect("poll");
            machine.on_pair_status(Ok(PairStatusInfo {
                pairing_id: "pair-1".into(),
                state,
                expires_at: 1_700_000_600_000,
                requester: None,
                words: None,
                message: Some("The pairing ended for a reason only Shell knows.".into()),
            }));
            match machine.screen() {
                Screen::ShowResult(outcome) => {
                    assert_eq!(outcome.kind, kind);
                    assert_eq!(
                        outcome.message.as_deref(),
                        Some("The pairing ended for a reason only Shell knows.")
                    );
                }
                other => panic!("expected {kind:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn show_address_is_optional_but_validated_then_sent() {
        let mut machine = open();
        machine.apply(Action::SetShowAddress("studio.local:8443".into()));
        machine.apply(Action::StartPair);
        assert!(matches!(
            machine.next_command(),
            Some(Command::PairStart { address: Some(address) }) if address == "studio.local:8443"
        ));

        let mut invalid = open();
        invalid.apply(Action::SetShowAddress("not a host".into()));
        invalid.apply(Action::StartPair);
        assert!(invalid.next_command().is_none());
        assert!(matches!(
            invalid.screen(),
            Screen::ShowForm {
                error: Some(FormError::AddressInvalid),
                ..
            }
        ));
    }

    #[test]
    fn closing_the_code_side_rejects_an_open_pairing_or_a_late_start() {
        // An open pairing: close queues the reject immediately.
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command();
        machine.on_pair_start(Ok(started()));
        machine.close();
        assert!(matches!(machine.screen(), Screen::Closed));
        assert!(matches!(
            machine.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));

        // A start still in flight: its late answer is rejected.
        let mut late = open();
        late.apply(Action::StartPair);
        let _ = late.next_command().expect("pair_start in flight");
        late.close();
        late.on_pair_start(Ok(started()));
        assert!(matches!(late.screen(), Screen::Closed));
        assert!(matches!(
            late.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));

        // A poll in flight: the reject waits for the poll's answer, then goes.
        let mut polling = open();
        polling.apply(Action::StartPair);
        let _ = polling.next_command();
        polling.on_pair_start(Ok(started()));
        polling.poll_tick();
        let _ = polling.next_command().expect("poll in flight");
        polling.close();
        assert!(polling.next_command().is_none(), "slot still held by poll");
        polling.on_pair_status(Ok(PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Waiting,
            expires_at: 1_700_000_600_000,
            requester: None,
            words: None,
            message: None,
        }));
        assert!(matches!(
            polling.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));
    }

    #[test]
    fn paired_start_errors_keep_message_and_allow_back() {
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command();
        machine.on_pair_start(Err(Failure {
            kind: ErrorKind::Unavailable,
            message: Some("The intercom daemon could not start.".into()),
        }));
        match machine.screen() {
            Screen::ShowResult(outcome) => {
                assert_eq!(outcome.kind, OutcomeKind::Failed);
                assert_eq!(
                    outcome.message.as_deref(),
                    Some("The intercom daemon could not start.")
                );
                assert_eq!(outcome.back, Some(Path::ShowCode));
            }
            other => panic!("expected failed result, got {other:?}"),
        }
        machine.apply(Action::Back);
        assert!(matches!(machine.screen(), Screen::ShowForm { .. }));
    }

    #[test]
    fn typing_path_lists_tailnet_devices_adds_default_port_and_prefills_name() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        assert!(matches!(machine.next_command(), Some(Command::Status)));
        machine.on_status(Ok(StatusInfo {
            tailnet: vec![
                TailnetDevice {
                    name: "Studio".into(),
                    address: "100.64.0.2".into(),
                },
                TailnetDevice {
                    name: "x".repeat(MAX_NAME_UNITS + 1),
                    address: "100.64.0.3".into(),
                },
            ],
        }));
        assert_eq!(machine.tailnet().len(), 2);
        assert_eq!(machine.draft().port, DEFAULT_PORT.to_string());

        machine.apply(Action::SelectTailnetDevice(0));
        assert_eq!(machine.draft().address, "100.64.0.2");
        assert_eq!(machine.draft().port, "8443");
        assert_eq!(machine.draft().name, "Studio");

        machine.apply(Action::SetLinkCode("K7Q2".into()));
        machine.apply(Action::StartLink);
        let command = machine.next_command().expect("link_start");
        match &command {
            Command::LinkStart {
                address,
                code,
                name,
            } => {
                assert_eq!(address, "100.64.0.2:8443");
                assert_eq!(code, "K7Q2");
                assert_eq!(name.as_deref(), Some("Studio"));
            }
            other => panic!("expected link_start, got {other:?}"),
        }
        assert!(
            !format!("{command:?}").contains("K7Q2"),
            "the code never appears in Debug output"
        );

        // A device name over 32 characters does not prefill the name.
        let mut long = open();
        long.apply(Action::TypeCode);
        let _ = long.next_command().expect("status");
        long.on_status(Ok(StatusInfo {
            tailnet: vec![TailnetDevice {
                name: "y".repeat(33),
                address: "100.64.0.9".into(),
            }],
        }));
        long.apply(Action::SelectTailnetDevice(0));
        assert_eq!(long.draft().address, "100.64.0.9");
        assert!(long.draft().name.is_empty());
    }

    #[test]
    fn typing_path_limits_code_and_name_and_validates_address_and_port() {
        let mut bad_name = open();
        bad_name.apply(Action::TypeCode);
        let _ = bad_name.next_command().expect("status");
        bad_name.on_status(Ok(StatusInfo::default()));
        bad_name.apply(Action::SetLinkAddress("studio.local".into()));
        bad_name.apply(Action::SetLinkCode("ABCD".into()));
        bad_name.apply(Action::SetLinkName("n".repeat(MAX_NAME_UNITS + 1)));
        bad_name.apply(Action::StartLink);
        assert!(bad_name.next_command().is_none());
        assert!(matches!(
            bad_name.screen(),
            Screen::TypeForm {
                error: Some(FormError::NameTooLong)
            }
        ));

        let mut bad_code = open();
        bad_code.apply(Action::TypeCode);
        let _ = bad_code.next_command().expect("status");
        bad_code.on_status(Ok(StatusInfo::default()));
        bad_code.apply(Action::SetLinkAddress("studio.local".into()));
        bad_code.apply(Action::SetLinkCode("c".repeat(MAX_CODE_UNITS + 1)));
        bad_code.apply(Action::StartLink);
        assert!(bad_code.next_command().is_none());
        assert!(matches!(
            bad_code.screen(),
            Screen::TypeForm {
                error: Some(FormError::CodeTooLong)
            }
        ));

        let mut bad_port = open();
        bad_port.apply(Action::TypeCode);
        let _ = bad_port.next_command().expect("status");
        bad_port.on_status(Ok(StatusInfo::default()));
        bad_port.apply(Action::SetLinkAddress("studio.local".into()));
        bad_port.apply(Action::SetLinkPort("0".into()));
        bad_port.apply(Action::SetLinkCode("ABCD".into()));
        bad_port.apply(Action::StartLink);
        assert!(bad_port.next_command().is_none());
        assert!(matches!(
            bad_port.screen(),
            Screen::TypeForm {
                error: Some(FormError::PortInvalid)
            }
        ));
    }

    #[test]
    fn wrong_or_used_code_goes_back_keeping_address_and_clearing_code() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("studio.local".into()));
        machine.apply(Action::SetLinkPort("9000".into()));
        machine.apply(Action::SetLinkName("Desk".into()));
        machine.apply(Action::SetLinkCode("WRONG".into()));
        machine.apply(Action::StartLink);
        let _ = machine.next_command().expect("link_start");
        let epoch = machine.draft_epoch();
        machine.on_link_start(Err(Failure {
            kind: ErrorKind::LinkUnverified,
            message: Some("That code is wrong, used or expired.".into()),
        }));
        match machine.screen() {
            Screen::TypeForm {
                error: Some(FormError::Server(message)),
            } => assert_eq!(message, "That code is wrong, used or expired."),
            other => panic!("expected retryable form, got {other:?}"),
        }
        assert_eq!(machine.draft().address, "studio.local");
        assert_eq!(machine.draft().port, "9000");
        assert_eq!(machine.draft().name, "Desk");
        assert!(machine.draft().code.is_empty(), "the code was cleared");
        assert!(machine.draft_epoch() > epoch);

        // Retyping sends the kept address with the new code.
        machine.apply(Action::SetLinkCode("RIGHT".into()));
        machine.apply(Action::StartLink);
        assert!(matches!(
            machine.next_command(),
            Some(Command::LinkStart { address, code, name })
                if address == "studio.local:9000" && code == "RIGHT" && name.as_deref() == Some("Desk")
        ));
    }

    #[test]
    fn unreachable_machine_result_keeps_the_firewall_hint() {
        let hint = "Nothing answered on studio.local:8443. Check that the other machine serves intercom \
                    and that its firewall and tailnet ACL allow the port.";
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("studio.local".into()));
        machine.apply(Action::SetLinkCode("ABCD".into()));
        machine.apply(Action::StartLink);
        let _ = machine.next_command().expect("link_start");
        machine.on_link_start(Err(Failure {
            kind: ErrorKind::LinkUnreachable,
            message: Some(hint.into()),
        }));
        match machine.screen() {
            Screen::ShowResult(outcome) => {
                assert_eq!(outcome.kind, OutcomeKind::Failed);
                assert_eq!(outcome.message.as_deref(), Some(hint));
                assert_eq!(outcome.back, Some(Path::TypeCode));
            }
            other => panic!("expected failed result, got {other:?}"),
        }
        assert!(machine.draft().code.is_empty());
    }

    #[test]
    fn link_words_yes_waits_and_result_is_a_notice_once_closed() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("studio.local".into()));
        machine.apply(Action::SetLinkCode("K7Q2".into()));
        machine.apply(Action::StartLink);
        let _ = machine.next_command().expect("link_start");
        machine.on_link_start(Ok(LinkStartInfo {
            link_id: "link-1".into(),
            words: vec!["amber".into(), "river".into(), "stone".into()],
            peer_name: "Studio".into(),
        }));
        assert_eq!(words(&machine), ["amber", "river", "stone"]);
        match machine.screen() {
            Screen::LinkWords(data) => assert_eq!(data.peer_name, "Studio"),
            other => panic!("expected words, got {other:?}"),
        }

        machine.apply(Action::LinkYes);
        assert!(matches!(
            machine.screen(),
            Screen::LinkWaiting { peer_name } if peer_name == "Studio"
        ));
        assert!(matches!(
            machine.next_long_command(),
            Some(Command::LinkDecide {
                link_id,
                decision: Decision::Confirm
            }) if link_id == "link-1"
        ));

        machine.close();
        assert!(machine.next_command().is_none(), "no reject after Yes");
        machine.on_link_confirm(Ok(linked(
            "Studio",
            Some(true),
            "Linked, replacing the earlier link.",
        )));
        let events = machine.take_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            Event::OutcomeNotice(outcome) => {
                assert_eq!(outcome.kind, OutcomeKind::Linked);
                assert!(outcome.replaced);
                assert_eq!(outcome.peer_name.as_deref(), Some("Studio"));
                assert_eq!(
                    outcome.message.as_deref(),
                    Some("Linked, replacing the earlier link.")
                );
            }
        }
        assert!(matches!(machine.screen(), Screen::Closed));
    }

    #[test]
    fn link_words_yes_result_shows_in_an_open_dialog_and_replaced_is_kept() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("studio.local".into()));
        machine.apply(Action::SetLinkCode("K7Q2".into()));
        machine.apply(Action::StartLink);
        let _ = machine.next_command();
        machine.on_link_start(Ok(LinkStartInfo {
            link_id: "link-1".into(),
            words: vec!["amber".into(), "river".into(), "stone".into()],
            peer_name: "Studio".into(),
        }));
        machine.apply(Action::LinkYes);
        let _ = machine.next_long_command().expect("confirm");
        machine.on_link_confirm(Ok(linked("Studio", Some(true), "Linked.")));
        match machine.screen() {
            Screen::ShowResult(outcome) => {
                assert_eq!(outcome.kind, OutcomeKind::Linked);
                assert!(outcome.replaced);
                assert_eq!(outcome.message.as_deref(), Some("Linked."));
            }
            other => panic!("expected result, got {other:?}"),
        }
        assert!(matches!(
            machine.take_events().as_slice(),
            [Event::OutcomeNotice(outcome)] if outcome.replaced
        ));
    }

    #[test]
    fn typing_side_no_and_closing_before_yes_send_reject() {
        let started_words = |machine: &mut Intercom| {
            machine.apply(Action::TypeCode);
            let _ = machine.next_command().expect("status");
            machine.on_status(Ok(StatusInfo::default()));
            machine.apply(Action::SetLinkAddress("studio.local".into()));
            machine.apply(Action::SetLinkCode("K7Q2".into()));
            machine.apply(Action::StartLink);
            let _ = machine.next_command();
            machine.on_link_start(Ok(LinkStartInfo {
                link_id: "link-1".into(),
                words: vec!["amber".into(), "river".into(), "stone".into()],
                peer_name: "Studio".into(),
            }));
        };

        let mut no = open();
        started_words(&mut no);
        no.apply(Action::LinkNo);
        assert!(matches!(
            no.next_command(),
            Some(Command::LinkDecide {
                link_id,
                decision: Decision::Reject
            }) if link_id == "link-1"
        ));
        no.on_link_decide(Ok(LinkDecideInfo {
            state: PairState::Rejected,
            peer_name: "Studio".into(),
            replaced: None,
            message: "The other owner said no.".into(),
        }));
        match no.screen() {
            Screen::ShowResult(outcome) => {
                assert_eq!(outcome.kind, OutcomeKind::Rejected);
                assert_eq!(outcome.message.as_deref(), Some("The other owner said no."));
            }
            other => panic!("expected rejected result, got {other:?}"),
        }
        assert!(no.take_events().is_empty(), "No is not a background notice");

        let mut closed = open();
        started_words(&mut closed);
        closed.close();
        assert!(matches!(
            closed.next_command(),
            Some(Command::LinkDecide {
                link_id,
                decision: Decision::Reject
            }) if link_id == "link-1"
        ));

        let mut late = open();
        late.apply(Action::TypeCode);
        let _ = late.next_command().expect("status");
        late.on_status(Ok(StatusInfo::default()));
        late.apply(Action::SetLinkAddress("studio.local".into()));
        late.apply(Action::SetLinkCode("K7Q2".into()));
        late.apply(Action::StartLink);
        let _ = late.next_command().expect("link_start in flight");
        late.close();
        late.on_link_start(Ok(LinkStartInfo {
            link_id: "link-2".into(),
            words: vec!["one".into(), "two".into(), "three".into()],
            peer_name: "Studio".into(),
        }));
        assert!(matches!(late.screen(), Screen::Closed));
        assert!(matches!(
            late.next_command(),
            Some(Command::LinkDecide {
                link_id,
                decision: Decision::Reject
            }) if link_id == "link-2"
        ));
    }

    #[test]
    fn late_start_answers_do_not_touch_a_newer_dialog() {
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command().expect("old pair_start");
        machine.close();
        machine.open();
        assert!(matches!(machine.screen(), Screen::ShowForm { .. }));

        machine.on_pair_start(Ok(started()));
        assert!(
            matches!(machine.screen(), Screen::ShowForm { .. }),
            "the old start never moves the new dialog"
        );
        assert!(matches!(
            machine.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));

        // Another dialog's stale poll answer is ignored too.
        machine.on_pair_decide(Ok(PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Rejected,
            expires_at: 1_700_000_600_000,
            requester: None,
            words: None,
            message: Some("Rejected.".into()),
        }));
        machine.apply(Action::StartPair);
        let _ = machine.next_command().expect("new pair_start");
        machine.on_pair_start(Ok(PairStartInfo {
            pairing_id: "pair-2".into(),
            ..started()
        }));
        machine.poll_tick();
        let _ = machine.next_command().expect("poll");
        machine.close();
        machine.open();
        machine.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));
        assert!(matches!(machine.screen(), Screen::ShowForm { .. }));
    }

    #[test]
    fn closing_after_confirming_on_the_code_side_rejects_if_still_open() {
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command();
        machine.on_pair_start(Ok(started()));
        machine.poll_tick();
        let _ = machine.next_command().expect("poll");
        machine.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));
        machine.apply(Action::PairYes);
        let _ = machine.next_command().expect("pair_decide confirm");
        machine.close();
        assert!(machine.next_command().is_none(), "confirm still in flight");
        machine.on_pair_decide(Ok(confirming(&["amber", "river", "stone"])));
        assert!(matches!(
            machine.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));
    }

    #[test]
    fn session_end_ends_the_dialog_with_a_short_explanation_and_clears_the_code() {
        let mut leaked = open();
        leaked.apply(Action::TypeCode);
        let _ = leaked.next_command();
        leaked.apply(Action::SetLinkCode("TOPSECRET".into()));
        leaked.session_ended(Termination::TabClosed);
        assert!(matches!(
            leaked.screen(),
            Screen::Ended(Termination::TabClosed)
        ));
        assert!(leaked.draft().code.is_empty());
        assert!(leaked.next_command().is_none());

        let mut code_side = open();
        code_side.apply(Action::StartPair);
        let _ = code_side.next_command();
        code_side.on_pair_start(Ok(started()));
        code_side.session_ended(Termination::SessionEnded);
        assert!(matches!(
            code_side.screen(),
            Screen::Ended(Termination::SessionEnded)
        ));
        assert!(!code_side.wants_poll());
        assert!(code_side.next_command().is_none());

        // Closing the tab keeps the backend alive long enough to reject an
        // open pairing or a start still in flight.
        let mut closed_tab = open();
        closed_tab.apply(Action::StartPair);
        let _ = closed_tab.next_command();
        closed_tab.on_pair_start(Ok(started()));
        closed_tab.session_ended(Termination::TabClosed);
        assert!(matches!(
            closed_tab.screen(),
            Screen::Ended(Termination::TabClosed)
        ));
        assert!(matches!(
            closed_tab.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));

        let mut late_tab = open();
        late_tab.apply(Action::StartPair);
        let _ = late_tab.next_command().expect("start in flight");
        late_tab.session_ended(Termination::TabClosed);
        late_tab.on_pair_start(Ok(started()));
        assert!(matches!(
            late_tab.next_command(),
            Some(Command::PairDecide {
                pairing_id,
                decision: Decision::Reject
            }) if pairing_id == "pair-1"
        ));
    }

    #[test]
    fn the_code_never_appears_in_any_debug_output() {
        let secret = "CODE-SECRET-987";
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("studio.local".into()));
        machine.apply(Action::SetLinkCode(secret.into()));
        assert!(!format!("{:?}", machine).contains(secret));
        assert!(!format!("{:?}", machine.draft()).contains(secret));
        machine.apply(Action::StartLink);
        let command = machine.next_command().expect("link_start");
        assert!(!format!("{command:?}").contains(secret));

        let mut shown = open();
        shown.apply(Action::StartPair);
        let _ = shown.next_command();
        let mut info = started();
        info.code = secret.into();
        shown.on_pair_start(Ok(info));
        assert!(!format!("{:?}", shown).contains(secret));
        assert!(!format!("{:?}", shown.screen()).contains(secret));
    }

    #[test]
    fn a_pair_confirm_timeout_returns_to_polling_the_pairing() {
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command().expect("pair_start");
        machine.on_pair_start(Ok(started()));
        machine.poll_tick();
        let _ = machine.next_command().expect("poll");
        machine.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));

        machine.apply(Action::PairYes);
        let _ = machine.next_command().expect("pair_decide confirm");
        machine.request_failed(Failure::timeout("The pairing request timed out."));

        match machine.screen() {
            Screen::ShowCode(data) => {
                assert_eq!(data.state, PairState::Confirming);
                assert!(data.deciding.is_none(), "the pending decision is cleared");
            }
            other => panic!("expected the live pairing screen, got {other:?}"),
        }
        assert!(machine.wants_poll());
        assert!(machine.poll_tick(), "polling resumes");
        let _ = machine.next_command().expect("pair_status");
        machine.on_pair_status(Ok(PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Linked,
            expires_at: 1_700_000_600_000,
            requester: None,
            words: None,
            message: Some("Linked.".into()),
        }));
        assert!(matches!(
            machine.screen(),
            Screen::ShowResult(Outcome {
                kind: OutcomeKind::Linked,
                ..
            })
        ));
    }

    fn type_link_address(machine: &mut Intercom, text: &str) {
        let mut typed = String::new();
        for ch in text.chars() {
            typed.push(ch);
            machine.apply(Action::SetLinkAddress(typed.clone()));
            assert_eq!(
                machine.draft().address,
                typed,
                "the address field is never rewritten while typing"
            );
        }
    }

    #[test]
    fn typing_host_and_port_moves_it_only_on_blur() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));

        type_link_address(&mut machine, "127.0.0.1:18555");
        assert_eq!(machine.draft().port, DEFAULT_PORT.to_string());
        let epoch = machine.draft_epoch();
        machine.apply(Action::CommitLinkAddress);
        assert_eq!(machine.draft().address, "127.0.0.1");
        assert_eq!(machine.draft().port, "18555");
        assert!(machine.draft_epoch() > epoch, "the port field is refreshed");

        machine.apply(Action::SetLinkAddress("[::1]:9000".into()));
        machine.apply(Action::CommitLinkAddress);
        assert_eq!(machine.draft().address, "[::1]");
        assert_eq!(machine.draft().port, "9000");
    }

    #[test]
    fn typing_host_and_port_then_link_moves_it_before_sending() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        // A port typed in the Port field loses to one written in the address.
        machine.apply(Action::SetLinkPort("9999".into()));
        type_link_address(&mut machine, "127.0.0.1:18555");
        machine.apply(Action::SetLinkCode("ABCD".into()));
        machine.apply(Action::StartLink);
        assert_eq!(machine.draft().address, "127.0.0.1");
        assert_eq!(machine.draft().port, "18555");
        assert!(matches!(
            machine.next_command(),
            Some(Command::LinkStart { address, .. }) if address == "127.0.0.1:18555"
        ));
    }

    #[test]
    fn ipv6_brackets_and_bare_ipv6_keep_working() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("[::1]:9000".into()));
        machine.apply(Action::SetLinkCode("ABCD".into()));
        machine.apply(Action::StartLink);
        assert!(matches!(
            machine.next_command(),
            Some(Command::LinkStart { address, .. }) if address == "[::1]:9000"
        ));

        let mut bare = open();
        bare.apply(Action::TypeCode);
        let _ = bare.next_command().expect("status");
        bare.on_status(Ok(StatusInfo::default()));
        bare.apply(Action::SetLinkAddress("fe80::1".into()));
        bare.apply(Action::SetLinkCode("ABCD".into()));
        bare.apply(Action::StartLink);
        assert!(matches!(
            bare.next_command(),
            Some(Command::LinkStart { address, .. }) if address == "[fe80::1]:8443"
        ));
    }

    #[test]
    fn action_debug_redacts_the_typed_code() {
        let secret = "CODE-SECRET-123";
        let debug = format!("{:?}", Action::SetLinkCode(secret.into()));
        assert!(!debug.contains(secret), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn a_failed_status_is_asked_again_the_next_time_type_a_code_is_shown() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        assert!(matches!(machine.next_command(), Some(Command::Status)));
        machine.on_status(Err(Failure {
            kind: ErrorKind::Other,
            message: Some("status failed".into()),
        }));

        machine.apply(Action::ShowCode);
        machine.apply(Action::TypeCode);
        assert!(
            matches!(machine.next_command(), Some(Command::Status)),
            "the failed status is retried next time Type a code is shown"
        );
    }

    #[test]
    fn closing_after_a_queued_code_side_yes_ends_with_exactly_one_reject() {
        // The Yes is queued behind a poll that has not gone out yet.
        let mut machine = open();
        machine.apply(Action::StartPair);
        let _ = machine.next_command();
        machine.on_pair_start(Ok(started()));
        machine.poll_tick();
        let _ = machine.next_command().expect("poll");
        machine.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));

        machine.poll_tick();
        machine.apply(Action::PairYes);
        machine.close();
        let command = machine.next_command().expect("one reject");
        assert!(matches!(
            command,
            Command::PairDecide {
                decision: Decision::Reject,
                ..
            }
        ));
        machine.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));
        assert!(machine.next_command().is_none(), "only one cleanup reject");

        // The Yes was already on the wire when the dialog closed.
        let mut sent = open();
        sent.apply(Action::StartPair);
        let _ = sent.next_command();
        sent.on_pair_start(Ok(started()));
        sent.poll_tick();
        let _ = sent.next_command();
        sent.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));
        sent.apply(Action::PairYes);
        let _ = sent.next_command().expect("pair_decide confirm in flight");
        sent.close();
        assert!(sent.next_command().is_none(), "the shared slot is held");
        sent.on_pair_decide(Ok(confirming(&["amber", "river", "stone"])));
        assert!(matches!(
            sent.next_command(),
            Some(Command::PairDecide {
                decision: Decision::Reject,
                ..
            })
        ));
        sent.on_pair_decide(Ok(PairStatusInfo {
            pairing_id: "pair-1".into(),
            state: PairState::Rejected,
            expires_at: 1_700_000_600_000,
            requester: None,
            words: None,
            message: Some("Rejected.".into()),
        }));
        assert!(sent.next_command().is_none(), "still only one reject");
    }

    #[test]
    fn a_waiting_link_blocks_type_a_code_but_not_show_a_code() {
        let mut machine = open();
        machine.apply(Action::TypeCode);
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("studio.local".into()));
        machine.apply(Action::SetLinkCode("K7Q2".into()));
        machine.apply(Action::StartLink);
        let _ = machine.next_command().expect("link_start");
        machine.on_link_start(Ok(LinkStartInfo {
            link_id: "link-1".into(),
            words: vec!["amber".into(), "river".into(), "stone".into()],
            peer_name: "Studio".into(),
        }));
        machine.apply(Action::LinkYes);
        let _ = machine.next_long_command().expect("long confirm");

        machine.close();
        machine.open();
        assert!(machine.link_waiting());
        machine.apply(Action::TypeCode);
        assert!(matches!(
            machine.screen(),
            Screen::TypeForm {
                error: Some(FormError::LinkWaiting)
            }
        ));
        let _ = machine.next_command().expect("status");
        machine.on_status(Ok(StatusInfo::default()));
        machine.apply(Action::SetLinkAddress("other.local".into()));
        machine.apply(Action::SetLinkCode("ABCD".into()));
        machine.apply(Action::StartLink);
        assert!(
            machine.next_command().is_none(),
            "a doomed link_start is never sent while the confirm waits"
        );

        machine.apply(Action::ShowCode);
        machine.apply(Action::StartPair);
        assert!(matches!(
            machine.next_command(),
            Some(Command::PairStart { .. })
        ));
        machine.on_link_confirm(Ok(linked("Studio", Some(false), "Linked to Studio.")));
        assert!(!machine.link_waiting());
        assert!(matches!(machine.screen(), Screen::ShowStarting));
        assert_eq!(machine.take_events().len(), 1);
    }

    fn confirming_machine() -> Intercom {
        let mut m = open();
        m.apply(Action::StartPair);
        let _ = m.next_command().expect("pair_start");
        m.on_pair_start(Ok(started()));
        m.poll_tick();
        let _ = m.next_command().expect("poll");
        m.on_pair_status(Ok(confirming(&["amber", "river", "stone"])));
        m
    }

    fn failure(kind: ErrorKind) -> Failure {
        let mut failure = Failure::not_handled("x");
        failure.kind = kind;
        failure
    }

    fn linked_status() -> PairStatusInfo {
        let mut status = confirming(&["a"]);
        status.state = PairState::Linked;
        status
    }

    #[test]
    fn polls_are_fenced_from_decisions_and_ended_screens() {
        let mut q = confirming_machine();
        q.apply(Action::PairYes);
        assert!(!q.poll_tick(), "no poll while a decision is queued");

        let mut m = confirming_machine();
        m.poll_tick();
        let _ = m.next_command().expect("poll in flight");
        m.apply(Action::PairYes);
        m.on_pair_status(Err(failure(ErrorKind::Other)));
        assert!(matches!(m.screen(), Screen::ShowCode(_)));
        let _ = m.next_command().expect("queued pair_decide");
        m.on_pair_decide(Ok(linked_status()));
        assert!(matches!(m.screen(), Screen::ShowResult(o) if o.kind == OutcomeKind::Linked));

        m.in_flight = Some(InFlight {
            generation: m.generation,
            kind: Kind::PairStatus,
            target: Some("pair-1".into()),
        });
        m.on_pair_status(Err(failure(ErrorKind::Other)));
        assert!(matches!(m.screen(), Screen::ShowResult(o) if o.kind == OutcomeKind::Linked));
    }

    #[test]
    fn transient_poll_errors_keep_polling_and_not_found_or_expiry_end_it() {
        let mut m = confirming_machine();
        m.poll_tick();
        let _ = m.next_command().expect("poll");
        m.on_pair_status(Err(failure(ErrorKind::Unavailable)));
        assert!(matches!(m.screen(), Screen::ShowCode(_)) && m.wants_poll());

        let mut gone = confirming_machine();
        gone.poll_tick();
        let _ = gone.next_command().expect("poll");
        gone.on_pair_status(Err(failure(ErrorKind::PairingNotFound)));
        assert!(matches!(gone.screen(), Screen::ShowResult(o) if o.kind == OutcomeKind::Failed));

        let mut exp = confirming_machine();
        exp.poll_tick();
        let _ = exp.next_command().expect("poll");
        exp.on_pair_status(Err(failure(ErrorKind::Other)));
        assert!(!exp.poll_tick_at(1_700_000_600_001));
        assert!(matches!(exp.screen(), Screen::ShowResult(o) if o.kind == OutcomeKind::Expired));
    }

    #[test]
    fn a_failed_confirmation_queues_a_reject_unless_the_pairing_is_gone() {
        for closed in [false, true] {
            let mut m = confirming_machine();
            m.apply(Action::PairYes);
            let _ = m.next_command().expect("pair_decide");
            if closed {
                m.close();
            }
            m.on_pair_decide(Err(failure(ErrorKind::Unavailable)));
            assert!(matches!(
                m.next_command(),
                Some(Command::PairDecide { pairing_id, decision: Decision::Reject })
                    if pairing_id == "pair-1"
            ));
            assert!(m.next_command().is_none(), "exactly one reject");
        }
        let mut missing = confirming_machine();
        missing.apply(Action::PairYes);
        let _ = missing.next_command().expect("pair_decide");
        missing.on_pair_decide(Err(failure(ErrorKind::PairingNotFound)));
        assert!(missing.next_command().is_none());
    }

    #[test]
    fn closing_after_no_while_its_reject_is_queued_sends_one_reject() {
        let mut pair = confirming_machine();
        pair.apply(Action::PairNo);
        pair.close();
        assert!(matches!(
            pair.next_command(),
            Some(Command::PairDecide { pairing_id, decision: Decision::Reject })
                if pairing_id == "pair-1"
        ));
        pair.on_pair_decide(Ok(PairStatusInfo {
            state: PairState::Rejected,
            ..confirming(&["a"])
        }));
        assert!(pair.next_command().is_none(), "one pair reject");

        let mut link = open();
        link.apply(Action::TypeCode);
        let _ = link.next_command().expect("status");
        link.on_status(Ok(StatusInfo::default()));
        link.apply(Action::SetLinkAddress("studio.local".into()));
        link.apply(Action::SetLinkCode("K7Q2".into()));
        link.apply(Action::StartLink);
        let _ = link.next_command().expect("link_start");
        link.on_link_start(Ok(LinkStartInfo {
            link_id: "link-1".into(),
            words: vec!["amber".into(), "river".into(), "stone".into()],
            peer_name: "Studio".into(),
        }));
        link.apply(Action::LinkNo);
        link.close();
        assert!(matches!(
            link.next_command(),
            Some(Command::LinkDecide { link_id, decision: Decision::Reject })
                if link_id == "link-1"
        ));
        link.on_link_decide(Ok(LinkDecideInfo {
            state: PairState::Rejected,
            peer_name: "Studio".into(),
            replaced: None,
            message: "No.".into(),
        }));
        assert!(link.next_command().is_none(), "one link reject");
    }

    #[test]
    fn a_reopened_dialog_clears_a_stale_link_waiting_error() {
        let mut m = open();
        m.apply(Action::TypeCode);
        let _ = m.next_command().expect("status");
        m.on_status(Ok(StatusInfo::default()));
        m.apply(Action::SetLinkAddress("studio.local".into()));
        m.apply(Action::SetLinkCode("K7Q2".into()));
        m.apply(Action::StartLink);
        let _ = m.next_command().expect("link_start");
        m.on_link_start(Ok(LinkStartInfo {
            link_id: "link-1".into(),
            words: vec!["amber".into(), "river".into(), "stone".into()],
            peer_name: "Studio".into(),
        }));
        m.apply(Action::LinkYes);
        let _ = m.next_long_command().expect("long confirm");
        m.close();
        m.open();
        m.apply(Action::TypeCode);
        assert!(matches!(
            m.screen(),
            Screen::TypeForm {
                error: Some(FormError::LinkWaiting)
            }
        ));
        m.on_link_confirm(Ok(linked("Studio", None, "Linked.")));
        assert!(
            matches!(m.screen(), Screen::TypeForm { error: None }),
            "got {:?}",
            m.screen()
        );
    }

    #[test]
    fn picking_a_device_clears_only_name_it_prefilled() {
        let mut m = open();
        m.apply(Action::TypeCode);
        let _ = m.next_command().expect("status");
        m.on_status(Ok(StatusInfo {
            tailnet: vec![
                TailnetDevice {
                    name: "Studio".into(),
                    address: "100.64.0.2".into(),
                },
                TailnetDevice {
                    name: String::new(),
                    address: "100.64.0.3".into(),
                },
                TailnetDevice {
                    name: "x".repeat(MAX_NAME_UNITS + 1),
                    address: "100.64.0.4".into(),
                },
            ],
        }));
        m.apply(Action::SelectTailnetDevice(0));
        assert_eq!(m.draft().name, "Studio");
        m.apply(Action::SelectTailnetDevice(1));
        assert_eq!(
            m.draft().name,
            "",
            "empty second device clears prefilled name"
        );
        m.apply(Action::SelectTailnetDevice(0));
        m.apply(Action::SelectTailnetDevice(2));
        assert_eq!(
            m.draft().name,
            "",
            "overlong second device clears prefilled name"
        );
        m.apply(Action::SetLinkName("Careful".into()));
        m.apply(Action::SelectTailnetDevice(1));
        assert_eq!(m.draft().name, "Careful", "typed name is kept");
    }

    #[test]
    fn remaining_time_rounds_up_and_never_underflows() {
        assert_eq!(remaining_seconds(1_000, 0), 1);
        assert_eq!(remaining_seconds(1_000, 1), 1);
        assert_eq!(remaining_seconds(9_500, 0), 10);
        assert_eq!(remaining_seconds(500, 1_000), 0);
    }
}
