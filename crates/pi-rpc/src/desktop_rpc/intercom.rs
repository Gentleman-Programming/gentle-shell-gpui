//! `intercom_status`, `intercom_pair_start`, `intercom_pair_status`,
//! `intercom_pair_decide`, `intercom_link_start` and `intercom_link_decide`:
//! LAN intercom pairing through Gentle Shell's pairing core. The owner is
//! Gentle Agents; this client only builds the exact wire params, decodes the
//! typed answers and keeps the one-time code out of Debug output. The code
//! lives only in the Desktop widget channel: the pair-start answer carries
//! it and the link-start params send it, never a session entry.

use super::{
    DesktopMethod, DesktopRpcError, bool_field, closed_field, field_object, optional_bool_field,
    string_field, text_field, u64_field,
};
use serde_json::{Value, json};
use std::fmt;
use std::time::Duration;

/// Longest `code` accepted by `intercom_link_start`, in UTF-16 code units
/// like the other desktop character limits.
pub const MAX_INTERCOM_CODE_UNITS: usize = 32;
/// Longest optional `name` accepted by `intercom_link_start`.
pub const MAX_INTERCOM_NAME_UNITS: usize = 32;
/// Longest `pairingId` or `linkId` accepted by the intercom methods.
pub const MAX_INTERCOM_ID_UNITS: usize = 64;
/// Longest `address` accepted by the intercom methods.
pub const MAX_INTERCOM_ADDRESS_UNITS: usize = 262;
/// How long `intercom_link_decide` with `confirm` may wait for the other
/// owner: the pairing lives at most ten minutes. App-side request tracking
/// must not expire this method before this wait.
pub const INTERCOM_LINK_DECIDE_WAIT: Duration = Duration::from_secs(10 * 60);

wire_enum! {
    /// The owner's answer to a pending pairing or link request.
    IntercomDecision, "decision" {
        Confirm => "confirm",
        Reject => "reject",
    }
}

wire_enum! {
    /// Where a pairing or link request stands. `waiting` is for A to redeem
    /// the code, `confirming` is for both owners to see the words, and
    /// `linked`, `rejected`, `expired` and `failed` are ends.
    IntercomState, "state" {
        Waiting => "waiting",
        Confirming => "confirming",
        Linked => "linked",
        Rejected => "rejected",
        Expired => "expired",
        Failed => "failed",
    }
}

/// The documented intercom pairing failure codes. `invalid_request` and
/// `internal_error` are generic and not intercom-specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntercomErrorCode {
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
}

impl IntercomErrorCode {
    /// Every intercom failure code, in contract order.
    pub const ALL: [Self; 10] = [
        Self::PairingBusy,
        Self::LinkBusy,
        Self::PairingNotFound,
        Self::LinkNotFound,
        Self::NotServing,
        Self::LinkUnverified,
        Self::LinkUnreachable,
        Self::LinkRefused,
        Self::LinkInvalid,
        Self::Unavailable,
    ];

    /// The wire code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PairingBusy => "intercom_pairing_busy",
            Self::LinkBusy => "intercom_link_busy",
            Self::PairingNotFound => "intercom_pairing_not_found",
            Self::LinkNotFound => "intercom_link_not_found",
            Self::NotServing => "intercom_not_serving",
            Self::LinkUnverified => "intercom_link_unverified",
            Self::LinkUnreachable => "intercom_link_unreachable",
            Self::LinkRefused => "intercom_link_refused",
            Self::LinkInvalid => "intercom_link_invalid",
            Self::Unavailable => "intercom_unavailable",
        }
    }

    /// The intercom failure a wire code names, if it is one.
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == code)
    }
}

impl std::str::FromStr for IntercomErrorCode {
    type Err = DesktopRpcError;

    fn from_str(code: &str) -> Result<Self, Self::Err> {
        Self::parse(code).ok_or_else(|| DesktopRpcError::InvalidValue {
            field: "error.code",
            value: code.to_string(),
        })
    }
}

impl fmt::Display for IntercomErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One linked intercom peer, as `intercom_status` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomPeer {
    pub name: String,
    pub host: String,
    pub port: u16,
}

impl IntercomPeer {
    fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        if !data.is_object() {
            return Err(DesktopRpcError::MalformedPayload(
                "peer must be an object".into(),
            ));
        }
        Ok(Self {
            name: string_field(data, "name")?,
            host: string_field(data, "host")?,
            port: port_field(data, "port")?,
        })
    }
}

/// One online device of this machine's own tailnet, when Tailscale is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomTailnetDevice {
    pub name: String,
    pub address: String,
}

impl IntercomTailnetDevice {
    fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        if !data.is_object() {
            return Err(DesktopRpcError::MalformedPayload(
                "tailnet device must be an object".into(),
            ));
        }
        Ok(Self {
            name: string_field(data, "name")?,
            address: string_field(data, "address")?,
        })
    }
}

/// The decoded `intercom_status` data. `alias` is present only while `on`;
/// `tailnet` is absent without Tailscale. No credential or fingerprint is
/// part of this shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomStatus {
    pub on: bool,
    pub alias: Option<String>,
    pub peers: Vec<IntercomPeer>,
    pub tailnet: Option<Vec<IntercomTailnetDevice>>,
}

impl IntercomStatus {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        let on = bool_field(data, "on")?;
        let alias = text_field(data, "alias")?;
        // A stray alias while off is ignored, but a wrong type still fails.
        let alias = if on { alias } else { None };
        let peers = data
            .get("peers")
            .and_then(Value::as_array)
            .ok_or_else(|| DesktopRpcError::MalformedPayload("peers must be an array".into()))?
            .iter()
            .map(IntercomPeer::from_data)
            .collect::<Result<_, _>>()?;
        let tailnet = match data.get("tailnet") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(IntercomTailnetDevice::from_data)
                    .collect::<Result<_, _>>()?,
            ),
            Some(_) => {
                return Err(DesktopRpcError::MalformedPayload(
                    "tailnet must be an array or null".into(),
                ));
            }
        };
        Ok(Self {
            on,
            alias,
            peers,
            tailnet,
        })
    }
}

/// Where the intercom daemon serves on B.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomServing {
    pub host: String,
    pub port: u16,
}

impl IntercomServing {
    fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            host: string_field(data, "host")?,
            port: port_field(data, "port")?,
        })
    }
}

/// The decoded `intercom_pair_start` answer. `code` is the single-use
/// pairing code; its `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct IntercomPairStartResult {
    pub pairing_id: String,
    pub code: String,
    pub expires_at: u64,
    pub serving: IntercomServing,
    pub link_hint: Option<String>,
}

impl fmt::Debug for IntercomPairStartResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IntercomPairStartResult")
            .field("pairing_id", &self.pairing_id)
            .field("code", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("serving", &self.serving)
            .field("link_hint", &self.link_hint)
            .finish()
    }
}

impl IntercomPairStartResult {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            pairing_id: string_field(data, "pairingId")?,
            code: string_field(data, "code")?,
            expires_at: u64_field(data, "expiresAt")?,
            serving: IntercomServing::from_data(field_object(data, "serving")?)?,
            link_hint: text_field(data, "linkHint")?,
        })
    }
}

/// The decoded `intercom_pair_status` and `intercom_pair_decide` answer:
/// the pairing's current state (or the status after a decision) and its end
/// message, which names no code, word or credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomPairStatus {
    pub pairing_id: String,
    pub state: IntercomState,
    pub expires_at: u64,
    pub requester: Option<String>,
    /// The three words B shows, only while `confirming`.
    pub words: Option<Vec<String>>,
    pub message: Option<String>,
}

impl IntercomPairStatus {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        let state = closed_field(data, "state")?;
        let words = optional_string_array_field(data, "words")?;
        // Keep rejecting a wrong type, but drop stray words outside confirming.
        let words = if state == IntercomState::Confirming {
            words
        } else {
            None
        };
        Ok(Self {
            pairing_id: string_field(data, "pairingId")?,
            state,
            expires_at: u64_field(data, "expiresAt")?,
            requester: text_field(data, "requester")?,
            words,
            message: text_field(data, "message")?,
        })
    }
}

/// The typed `intercom_link_start` params. `code` is the one-time code A
/// typed; its `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct IntercomLinkStartParams {
    pub address: String,
    pub code: String,
    pub name: Option<String>,
}

impl IntercomLinkStartParams {
    /// Build the params, leaving `name` absent when `None`.
    pub fn new(address: impl Into<String>, code: impl Into<String>, name: Option<&str>) -> Self {
        Self {
            address: address.into(),
            code: code.into(),
            name: name.map(str::to_string),
        }
    }

    pub(super) fn params(&self) -> Result<Value, DesktopRpcError> {
        validate_address(&self.address)?;
        if !within_intercom_limit(&self.code, MAX_INTERCOM_CODE_UNITS) {
            return Err(DesktopRpcError::InvalidIntercomCode);
        }
        let mut params = json!({
            "address": self.address,
            "code": self.code,
        });
        if let Some(name) = &self.name {
            if !within_intercom_limit(name, MAX_INTERCOM_NAME_UNITS) {
                return Err(DesktopRpcError::InvalidIntercomName);
            }
            params["name"] = json!(name);
        }
        Ok(params)
    }
}

impl fmt::Debug for IntercomLinkStartParams {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IntercomLinkStartParams")
            .field("address", &self.address)
            .field("code", &"<redacted>")
            .field("name", &self.name)
            .finish()
    }
}

/// The decoded `intercom_link_start` answer: B proved the code for its
/// certificate and issued a pending credential; nothing is stored yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomLinkStartResult {
    pub link_id: String,
    pub words: Vec<String>,
    pub peer_name: String,
}

impl IntercomLinkStartResult {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            link_id: string_field(data, "linkId")?,
            words: string_array_field(data, "words")?,
            peer_name: string_field(data, "peerName")?,
        })
    }
}

/// The decoded `intercom_link_decide` answer. `confirm` waits for B's owner
/// for at most [`INTERCOM_LINK_DECIDE_WAIT`], then stores the link only if
/// both owners confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntercomLinkDecideResult {
    pub state: IntercomState,
    pub peer_name: String,
    /// Whether the new link replaced an earlier one; present only when
    /// `state` is `linked`.
    pub replaced: Option<bool>,
    pub message: String,
}

impl IntercomLinkDecideResult {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        let state = closed_field(data, "state")?;
        let replaced = optional_bool_field(data, "replaced")?;
        // Keep rejecting a wrong type, but drop a stray flag outside linked.
        let replaced = if state == IntercomState::Linked {
            replaced
        } else {
            None
        };
        Ok(Self {
            state,
            peer_name: string_field(data, "peerName")?,
            replaced,
            message: string_field(data, "message")?,
        })
    }
}

pub(super) fn pair_start_params(address: Option<&str>) -> Result<Value, DesktopRpcError> {
    match address {
        None => Ok(json!({})),
        Some(address) => {
            validate_address(address)?;
            Ok(json!({ "address": address }))
        }
    }
}

pub(super) fn pair_status_params(pairing_id: &str) -> Result<Value, DesktopRpcError> {
    require_id(pairing_id, DesktopMethod::IntercomPairStatus)?;
    Ok(json!({ "pairingId": pairing_id }))
}

pub(super) fn pair_decide_params(
    pairing_id: &str,
    decision: IntercomDecision,
) -> Result<Value, DesktopRpcError> {
    require_id(pairing_id, DesktopMethod::IntercomPairDecide)?;
    Ok(json!({ "pairingId": pairing_id, "decision": decision.as_str() }))
}

pub(super) fn link_decide_params(
    link_id: &str,
    decision: IntercomDecision,
) -> Result<Value, DesktopRpcError> {
    require_id(link_id, DesktopMethod::IntercomLinkDecide)?;
    Ok(json!({ "linkId": link_id, "decision": decision.as_str() }))
}

fn require_id(id: &str, method: DesktopMethod) -> Result<(), DesktopRpcError> {
    if (1..=MAX_INTERCOM_ID_UNITS).contains(&id.encode_utf16().count()) {
        Ok(())
    } else {
        Err(DesktopRpcError::InvalidId(method))
    }
}

fn within_intercom_limit(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.encode_utf16().count())
}

fn validate_address(address: &str) -> Result<(), DesktopRpcError> {
    if !valid_address(address) {
        return Err(DesktopRpcError::InvalidIntercomAddress);
    }
    Ok(())
}

/// Whether `address` is at most [`MAX_INTERCOM_ADDRESS_UNITS`] characters
/// and ends in `:port` (1 to 5 digits, a non-zero valid port), matching the
/// server's own limit. Bracketed IPv6 and bare host names are accepted.
fn valid_address(address: &str) -> bool {
    let units = address.encode_utf16().count();
    if units == 0 || units > MAX_INTERCOM_ADDRESS_UNITS {
        return false;
    }
    if address
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && (1..=5).contains(&port.len())
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0)
}

/// A required array of strings, such as the three intercom words.
fn string_array_field(data: &Value, field: &'static str) -> Result<Vec<String>, DesktopRpcError> {
    let items = data.get(field).and_then(Value::as_array).ok_or_else(|| {
        DesktopRpcError::MalformedPayload(format!("{field} must be an array of strings"))
    })?;
    items
        .iter()
        .map(|item| {
            item.as_str().map(str::to_string).ok_or_else(|| {
                DesktopRpcError::MalformedPayload(format!("{field} must be an array of strings"))
            })
        })
        .collect()
}

/// An optional array of strings: absent and `null` both decode to `None`.
fn optional_string_array_field(
    data: &Value,
    field: &'static str,
) -> Result<Option<Vec<String>>, DesktopRpcError> {
    match data.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(_)) => string_array_field(data, field).map(Some),
        Some(_) => Err(DesktopRpcError::MalformedPayload(format!(
            "{field} must be an array of strings"
        ))),
    }
}

fn port_field(data: &Value, field: &'static str) -> Result<u16, DesktopRpcError> {
    data.get(field)
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            DesktopRpcError::MalformedPayload(format!("{field} must be a port from 1 to 65535"))
        })
}

#[cfg(test)]
mod tests {
    use crate::desktop_rpc::{
        Capabilities, DesktopErrorCode, DesktopErrorInfo, DesktopMethod, DesktopRecord,
        DesktopRequest, DesktopResponse, DesktopRpcError, DesktopSession, IntercomDecision,
        IntercomErrorCode, IntercomLinkStartParams, IntercomState, PROMPT_COMMAND, SCHEMA,
        WIDGET_KEY, decode_payload,
    };
    use serde_json::{Value, json};

    fn response(data: Value) -> DesktopResponse {
        let line = json!({
            "schema": SCHEMA,
            "kind": "response",
            "requestId": "desktop-1",
            "ok": true,
            "data": data,
        })
        .to_string();
        match decode_payload(&line).unwrap() {
            DesktopRecord::Response(response) => response,
            other => panic!("expected response, got {other:?}"),
        }
    }

    fn error_response(code: &str, message: &str) -> DesktopResponse {
        let line = json!({
            "schema": SCHEMA,
            "kind": "response",
            "requestId": "desktop-1",
            "ok": false,
            "error": { "code": code, "message": message },
        })
        .to_string();
        match decode_payload(&line).unwrap() {
            DesktopRecord::Response(response) => response,
            other => panic!("expected response, got {other:?}"),
        }
    }

    fn payload(request_id: &str, method: &str, params: &str) -> String {
        format!(
            r#"{{"schema":"{SCHEMA}","requestId":"{request_id}","method":"{method}","params":{params}}}"#
        )
    }

    fn capabilities_with(methods: &[&str]) -> Capabilities {
        Capabilities {
            methods: methods.iter().map(|method| method.to_string()).collect(),
            events: Vec::new(),
            schema: Some(SCHEMA.into()),
            command: Some(PROMPT_COMMAND.into()),
            widget: Some(WIDGET_KEY.into()),
        }
    }

    const INTERCOM_METHODS: [&str; 6] = [
        "intercom_status",
        "intercom_pair_start",
        "intercom_pair_status",
        "intercom_pair_decide",
        "intercom_link_start",
        "intercom_link_decide",
    ];

    #[test]
    fn intercom_methods_use_the_exact_wire_names_in_contract_order() {
        let methods = [
            DesktopMethod::IntercomStatus,
            DesktopMethod::IntercomPairStart,
            DesktopMethod::IntercomPairStatus,
            DesktopMethod::IntercomPairDecide,
            DesktopMethod::IntercomLinkStart,
            DesktopMethod::IntercomLinkDecide,
        ];
        for (method, name) in methods.into_iter().zip(INTERCOM_METHODS) {
            assert_eq!(method.as_str(), name);
            assert_eq!(method.to_string(), name);
            assert_eq!(DesktopMethod::parse(name).unwrap(), method);
            assert_eq!(name.parse::<DesktopMethod>().unwrap(), method);
        }
        assert!(DesktopMethod::ALL.ends_with(&methods));
    }

    #[test]
    fn intercom_requests_encode_the_exact_contract_params() {
        assert_eq!(
            DesktopRequest::intercom_status("desktop-1")
                .unwrap()
                .payload(),
            payload("desktop-1", "intercom_status", "{}")
        );
        assert_eq!(
            DesktopRequest::intercom_pair_start("desktop-2", None)
                .unwrap()
                .payload(),
            payload("desktop-2", "intercom_pair_start", "{}")
        );
        assert_eq!(
            DesktopRequest::intercom_pair_start("desktop-3", Some("studio.local:8443"))
                .unwrap()
                .payload(),
            payload(
                "desktop-3",
                "intercom_pair_start",
                r#"{"address":"studio.local:8443"}"#
            )
        );
        assert_eq!(
            DesktopRequest::intercom_pair_status("desktop-4", "pair-1")
                .unwrap()
                .payload(),
            payload(
                "desktop-4",
                "intercom_pair_status",
                r#"{"pairingId":"pair-1"}"#
            )
        );
        assert_eq!(
            DesktopRequest::intercom_pair_decide("desktop-5", "pair-1", IntercomDecision::Confirm)
                .unwrap()
                .payload(),
            payload(
                "desktop-5",
                "intercom_pair_decide",
                r#"{"pairingId":"pair-1","decision":"confirm"}"#
            )
        );
        assert_eq!(
            DesktopRequest::intercom_pair_decide("desktop-6", "pair-1", IntercomDecision::Reject)
                .unwrap()
                .payload(),
            payload(
                "desktop-6",
                "intercom_pair_decide",
                r#"{"pairingId":"pair-1","decision":"reject"}"#
            )
        );
        let named = IntercomLinkStartParams::new("studio.local:8443", "K7Q2", Some("Laptop"));
        assert_eq!(
            DesktopRequest::intercom_link_start("desktop-7", &named)
                .unwrap()
                .payload(),
            payload(
                "desktop-7",
                "intercom_link_start",
                r#"{"address":"studio.local:8443","code":"K7Q2","name":"Laptop"}"#
            )
        );
        let unnamed = IntercomLinkStartParams::new("studio.local:8443", "K7Q2", None);
        assert_eq!(
            DesktopRequest::intercom_link_start("desktop-8", &unnamed)
                .unwrap()
                .payload(),
            payload(
                "desktop-8",
                "intercom_link_start",
                r#"{"address":"studio.local:8443","code":"K7Q2"}"#
            )
        );
        assert_eq!(
            DesktopRequest::intercom_link_decide("desktop-9", "link-1", IntercomDecision::Confirm)
                .unwrap()
                .payload(),
            payload(
                "desktop-9",
                "intercom_link_decide",
                r#"{"linkId":"link-1","decision":"confirm"}"#
            )
        );
    }

    #[test]
    fn intercom_session_issue_uses_typed_constructors() {
        let mut status = DesktopSession::new();
        assert_eq!(
            status
                .issue(DesktopMethod::IntercomStatus)
                .unwrap()
                .payload(),
            payload("desktop-1", "intercom_status", "{}")
        );
        let mut pair = DesktopSession::new();
        assert_eq!(
            pair.issue(DesktopMethod::IntercomPairStart)
                .unwrap()
                .payload(),
            payload("desktop-1", "intercom_pair_start", "{}")
        );
        let mut typed = DesktopSession::new();
        assert_eq!(
            typed
                .issue_intercom_pair_status("pair-1")
                .unwrap()
                .payload(),
            payload(
                "desktop-1",
                "intercom_pair_status",
                r#"{"pairingId":"pair-1"}"#
            )
        );
        let mut link = DesktopSession::new();
        assert_eq!(
            link.issue_intercom_link_decide("link-1", IntercomDecision::Reject)
                .unwrap()
                .payload(),
            payload(
                "desktop-1",
                "intercom_link_decide",
                r#"{"linkId":"link-1","decision":"reject"}"#
            )
        );
        for method in [
            DesktopMethod::IntercomPairStatus,
            DesktopMethod::IntercomPairDecide,
            DesktopMethod::IntercomLinkStart,
            DesktopMethod::IntercomLinkDecide,
        ] {
            let mut fresh = DesktopSession::new();
            assert_eq!(
                fresh.issue(method),
                Err(DesktopRpcError::TypedParamsRequired(method))
            );
            assert_eq!(fresh.pending(), None);
        }
        assert_eq!(
            DesktopRequest::new("desktop-1", DesktopMethod::IntercomPairStatus, json!({})),
            Err(DesktopRpcError::TypedParamsRequired(
                DesktopMethod::IntercomPairStatus
            ))
        );
    }

    #[test]
    fn intercom_invalid_params_are_refused_before_sending() {
        for address in [
            "",
            "studio.local",
            ":8443",
            "studio.local:",
            "studio.local:0",
            "studio.local:abc",
            "studio.local:70000",
            "studio.local:123456",
            "studio.local:+8443",
            "studio local:8443",
        ] {
            assert_eq!(
                DesktopRequest::intercom_pair_start("desktop-1", Some(address)),
                Err(DesktopRpcError::InvalidIntercomAddress),
                "{address:?}"
            );
        }
        let longest = format!("{}:8443", "a".repeat(257));
        assert_eq!(longest.len(), 262);
        let too_long = format!("{}:8443", "a".repeat(258));
        assert_eq!(too_long.len(), 263);
        assert_eq!(
            DesktopRequest::intercom_pair_start("desktop-1", Some(&too_long)),
            Err(DesktopRpcError::InvalidIntercomAddress)
        );
        for address in [
            "studio.local:8443",
            "192.168.1.5:8443",
            "100.64.0.1:8443",
            "[fd7a:115c:a1e0::1]:8443",
            longest.as_str(),
        ] {
            assert!(
                DesktopRequest::intercom_pair_start("desktop-1", Some(address)).is_ok(),
                "{address:?}"
            );
        }
        for code in [String::new(), "c".repeat(33)] {
            let params = IntercomLinkStartParams::new("studio.local:8443", code, None);
            assert_eq!(
                DesktopRequest::intercom_link_start("desktop-1", &params),
                Err(DesktopRpcError::InvalidIntercomCode)
            );
        }
        assert!(
            DesktopRequest::intercom_link_start(
                "desktop-1",
                &IntercomLinkStartParams::new("studio.local:8443", "c".repeat(32), None)
            )
            .is_ok()
        );
        for name in [Some(String::new()), Some("n".repeat(33))] {
            let params = IntercomLinkStartParams::new("studio.local:8443", "K7Q2", name.as_deref());
            assert_eq!(
                DesktopRequest::intercom_link_start("desktop-1", &params),
                Err(DesktopRpcError::InvalidIntercomName)
            );
        }
        assert!(
            DesktopRequest::intercom_link_start(
                "desktop-1",
                &IntercomLinkStartParams::new("studio.local:8443", "K7Q2", Some(&"n".repeat(32)))
            )
            .is_ok()
        );
        assert_eq!(
            DesktopRequest::intercom_pair_status("desktop-1", ""),
            Err(DesktopRpcError::InvalidId(
                DesktopMethod::IntercomPairStatus
            ))
        );
        assert_eq!(
            DesktopRequest::intercom_link_decide("desktop-1", "", IntercomDecision::Confirm),
            Err(DesktopRpcError::InvalidId(
                DesktopMethod::IntercomLinkDecide
            ))
        );
        let id_at_limit = "i".repeat(64);
        let id_too_long = "i".repeat(65);
        assert!(DesktopRequest::intercom_pair_status("desktop-1", &id_at_limit).is_ok());
        assert!(
            DesktopRequest::intercom_pair_decide(
                "desktop-1",
                &id_at_limit,
                IntercomDecision::Reject
            )
            .is_ok()
        );
        assert!(
            DesktopRequest::intercom_link_decide(
                "desktop-1",
                &id_at_limit,
                IntercomDecision::Reject
            )
            .is_ok()
        );
        for (request, method) in [
            (
                DesktopRequest::intercom_pair_status("desktop-1", &id_too_long),
                DesktopMethod::IntercomPairStatus,
            ),
            (
                DesktopRequest::intercom_pair_decide(
                    "desktop-1",
                    &id_too_long,
                    IntercomDecision::Reject,
                ),
                DesktopMethod::IntercomPairDecide,
            ),
            (
                DesktopRequest::intercom_link_decide(
                    "desktop-1",
                    &id_too_long,
                    IntercomDecision::Reject,
                ),
                DesktopMethod::IntercomLinkDecide,
            ),
        ] {
            assert_eq!(request, Err(DesktopRpcError::InvalidId(method)));
        }
        assert_eq!(
            "maybe".parse::<IntercomDecision>(),
            Err(DesktopRpcError::InvalidValue {
                field: "decision",
                value: "maybe".into()
            })
        );
        assert_eq!(
            IntercomDecision::ALL
                .iter()
                .map(|decision| decision.as_str())
                .collect::<Vec<_>>(),
            ["confirm", "reject"]
        );
        assert_eq!(
            IntercomState::ALL
                .iter()
                .map(|state| state.as_str())
                .collect::<Vec<_>>(),
            [
                "waiting",
                "confirming",
                "linked",
                "rejected",
                "expired",
                "failed"
            ]
        );
    }

    #[test]
    fn intercom_status_decodes_full_and_minimal_answers() {
        let full = response(json!({
            "on": true,
            "alias": "Studio",
            "peers": [{ "name": "Laptop", "host": "100.64.0.2", "port": 8443 }],
            "tailnet": [{ "name": "Phone", "address": "100.64.0.9" }],
        }))
        .intercom_status()
        .unwrap();
        assert!(full.on);
        assert_eq!(full.alias.as_deref(), Some("Studio"));
        assert_eq!(full.peers.len(), 1);
        assert_eq!(full.peers[0].name, "Laptop");
        assert_eq!(full.peers[0].host, "100.64.0.2");
        assert_eq!(full.peers[0].port, 8443);
        let tailnet = full.tailnet.unwrap();
        assert_eq!(tailnet[0].name, "Phone");
        assert_eq!(tailnet[0].address, "100.64.0.9");

        let minimal = response(json!({ "on": false, "peers": [] }))
            .intercom_status()
            .unwrap();
        assert!(!minimal.on);
        assert_eq!(minimal.alias, None);
        assert!(minimal.peers.is_empty());
        assert_eq!(minimal.tailnet, None);

        // Real payload from gentle-shell's tests: a tailnet address is a
        // bare IPv4 with no port.
        let real = response(json!({
            "on": false,
            "peers": [],
            "tailnet": [{ "name": "workbox", "address": "127.0.0.1" }],
        }))
        .intercom_status()
        .unwrap();
        assert!(!real.on);
        let tailnet = real.tailnet.unwrap();
        assert_eq!(tailnet[0].name, "workbox");
        assert_eq!(tailnet[0].address, "127.0.0.1");

        // A stray alias while off is dropped rather than rejecting the status.
        let stray = response(json!({ "on": false, "alias": "Studio", "peers": [] }))
            .intercom_status()
            .unwrap();
        assert!(!stray.on);
        assert_eq!(stray.alias, None);
    }

    #[test]
    fn intercom_pair_start_decodes_full_and_minimal_answers() {
        let full = response(json!({
            "pairingId": "pair-1",
            "code": "K7Q2",
            "expiresAt": 1_700_000_000_000u64,
            "serving": { "host": "0.0.0.0", "port": 8443 },
            "linkHint": "100.64.0.1:8443",
        }))
        .intercom_pair_start()
        .unwrap();
        assert_eq!(full.pairing_id, "pair-1");
        assert_eq!(full.code, "K7Q2");
        assert_eq!(full.expires_at, 1_700_000_000_000);
        assert_eq!(full.serving.host, "0.0.0.0");
        assert_eq!(full.serving.port, 8443);
        assert_eq!(full.link_hint.as_deref(), Some("100.64.0.1:8443"));

        let minimal = response(json!({
            "pairingId": "pair-2",
            "code": "M4N8",
            "expiresAt": 1_700_000_000_000u64,
            "serving": { "host": "127.0.0.1", "port": 8443 },
        }))
        .intercom_pair_start()
        .unwrap();
        assert_eq!(minimal.link_hint, None);
    }

    #[test]
    fn intercom_pair_status_and_decide_decode_full_and_minimal_answers() {
        let full = response(json!({
            "pairingId": "pair-1",
            "state": "confirming",
            "expiresAt": 1_700_000_000_000u64,
            "requester": "Laptop",
            "words": ["amber", "river", "stone"],
            "message": "waiting for owner",
        }))
        .intercom_pair_status()
        .unwrap();
        assert_eq!(full.pairing_id, "pair-1");
        assert_eq!(full.state, IntercomState::Confirming);
        assert_eq!(full.expires_at, 1_700_000_000_000);
        assert_eq!(full.requester.as_deref(), Some("Laptop"));
        assert_eq!(
            full.words,
            Some(vec![
                "amber".to_string(),
                "river".to_string(),
                "stone".to_string()
            ])
        );
        assert_eq!(full.message.as_deref(), Some("waiting for owner"));

        let minimal = response(json!({
            "pairingId": "pair-1",
            "state": "waiting",
            "expiresAt": 1_700_000_000_000u64,
        }))
        .intercom_pair_status()
        .unwrap();
        assert_eq!(minimal.requester, None);
        assert_eq!(minimal.words, None);
        assert_eq!(minimal.message, None);

        let decided = response(json!({
            "pairingId": "pair-1",
            "state": "rejected",
            "expiresAt": 1_700_000_000_000u64,
            "message": "the owner rejected it",
        }))
        .intercom_pair_decide()
        .unwrap();
        assert_eq!(decided.state, IntercomState::Rejected);
        assert_eq!(decided.message.as_deref(), Some("the owner rejected it"));

        // Stray words outside `confirming` are dropped, not rejected.
        let stray = response(json!({
            "pairingId": "pair-1",
            "state": "rejected",
            "expiresAt": 1_700_000_000_000u64,
            "words": ["amber", "river", "stone"],
            "message": "the owner rejected it",
        }))
        .intercom_pair_status()
        .unwrap();
        assert_eq!(stray.state, IntercomState::Rejected);
        assert_eq!(stray.words, None);
    }

    #[test]
    fn intercom_link_start_and_decide_decode_full_and_minimal_answers() {
        let started = response(json!({
            "linkId": "link-1",
            "words": ["amber", "river", "stone"],
            "peerName": "Studio",
        }))
        .intercom_link_start()
        .unwrap();
        assert_eq!(started.link_id, "link-1");
        assert_eq!(
            started.words,
            vec![
                "amber".to_string(),
                "river".to_string(),
                "stone".to_string()
            ]
        );
        assert_eq!(started.peer_name, "Studio");

        // Real payload from gentle-shell's tests: `replaced` is a boolean.
        let full = response(json!({
            "state": "linked",
            "peerName": "workbox",
            "replaced": false,
            "message": "Linked to workbox.",
        }))
        .intercom_link_decide()
        .unwrap();
        assert_eq!(full.state, IntercomState::Linked);
        assert_eq!(full.peer_name, "workbox");
        assert_eq!(full.replaced, Some(false));
        assert_eq!(full.message, "Linked to workbox.");

        let replaced = response(json!({
            "state": "linked",
            "peerName": "workbox",
            "replaced": true,
            "message": "Linked to workbox.",
        }))
        .intercom_link_decide()
        .unwrap();
        assert_eq!(replaced.replaced, Some(true));

        let minimal = response(json!({
            "state": "expired",
            "peerName": "Studio",
            "message": "the code expired",
        }))
        .intercom_link_decide()
        .unwrap();
        assert_eq!(minimal.state, IntercomState::Expired);
        assert_eq!(minimal.replaced, None);

        // A stray replaced flag outside `linked` is dropped, not rejected.
        let stray = response(json!({
            "state": "expired",
            "peerName": "Studio",
            "replaced": false,
            "message": "the code expired",
        }))
        .intercom_link_decide()
        .unwrap();
        assert_eq!(stray.state, IntercomState::Expired);
        assert_eq!(stray.replaced, None);
    }

    #[test]
    fn intercom_answers_refuse_unknown_states_and_malformed_shapes() {
        for state in ["paused", "Waiting", ""] {
            let status = response(json!({
                "pairingId": "pair-1",
                "state": state,
                "expiresAt": 1u64,
            }));
            assert_eq!(
                status.intercom_pair_status(),
                Err(DesktopRpcError::InvalidValue {
                    field: "state",
                    value: state.into(),
                }),
                "{state:?}"
            );
            let decided = response(json!({
                "state": state,
                "peerName": "Studio",
                "message": "ended",
            }));
            assert_eq!(
                decided.intercom_link_decide(),
                Err(DesktopRpcError::InvalidValue {
                    field: "state",
                    value: state.into(),
                }),
                "{state:?}"
            );
        }
        for data in [
            json!({ "on": false, "alias": 7, "peers": [] }),
            json!({ "on": true, "peers": [{ "name": "Laptop", "host": "h", "port": 0 }] }),
            json!({ "on": true, "peers": "none" }),
            json!({ "on": true, "peers": [], "tailnet": {} }),
        ] {
            assert!(response(data.clone()).intercom_status().is_err(), "{data}");
        }
        for data in [
            json!({ "pairingId": "p", "code": "c", "expiresAt": 1 }),
            json!({
                "pairingId": "p", "code": "c", "expiresAt": 1,
                "serving": { "host": "h", "port": 0 }
            }),
            json!({
                "pairingId": "p", "code": "c", "expiresAt": 1,
                "serving": { "host": "h", "port": 8443 }, "linkHint": 7
            }),
        ] {
            assert!(
                response(data.clone()).intercom_pair_start().is_err(),
                "{data}"
            );
        }
        for data in [
            json!({
                "pairingId": "p", "state": "confirming", "expiresAt": 1,
                "words": "amber river stone"
            }),
            json!({
                "pairingId": "p", "state": "confirming", "expiresAt": 1,
                "words": ["amber", 2, "stone"]
            }),
            json!({
                "pairingId": "p", "state": "rejected", "expiresAt": 1,
                "words": "amber river stone"
            }),
        ] {
            assert!(
                response(data.clone()).intercom_pair_status().is_err(),
                "{data}"
            );
        }
        for data in [
            json!({ "linkId": "l", "words": "amber river stone", "peerName": "P" }),
            json!({ "linkId": "l", "words": ["amber", 2, "stone"], "peerName": "P" }),
        ] {
            assert!(
                response(data.clone()).intercom_link_start().is_err(),
                "{data}"
            );
        }
        for data in [
            json!({ "state": "linked", "peerName": "Studio" }),
            json!({
                "state": "linked", "peerName": "Studio", "replaced": "yes",
                "message": "Linked."
            }),
            json!({
                "state": "expired", "peerName": "Studio", "replaced": "yes",
                "message": "Expired."
            }),
        ] {
            assert!(
                response(data.clone()).intercom_link_decide().is_err(),
                "{data}"
            );
        }
    }

    #[test]
    fn a_prefixed_session_has_its_own_request_id_space_and_refuses_foreign_answers() {
        let mut shared = DesktopSession::new();
        let mut confirm = DesktopSession::with_request_prefix("desktop-confirm");
        let shared_request = shared
            .issue(DesktopMethod::Capabilities)
            .expect("shared issue");
        let confirm_request = confirm
            .issue_intercom_link_decide("link-1", IntercomDecision::Confirm)
            .expect("confirm issue");
        assert_eq!(shared_request.request_id(), "desktop-1");
        assert_eq!(confirm_request.request_id(), "desktop-confirm-1");
        assert_ne!(shared_request.request_id(), confirm_request.request_id());

        // The shared request's answer is foreign to the confirm session and
        // leaves its pending slot untouched.
        let foreign = decode_payload(
            &json!({
                "schema": SCHEMA, "kind": "response", "requestId": shared_request.request_id(),
                "ok": true, "data": {"state": "linked", "peerName": "Studio", "message": "Linked."},
            })
            .to_string(),
        );
        assert!(matches!(
            confirm.accept_decoded(foreign.map(Some)),
            Err(DesktopRpcError::UncorrelatedResponse { .. })
        ));
        assert_eq!(
            confirm.pending().map(|(_, method)| method),
            Some(DesktopMethod::IntercomLinkDecide)
        );

        // A reset clears the confirm slot, and ids keep advancing so an old
        // answer can never match a new request.
        confirm.reset();
        assert!(confirm.pending().is_none());
        let next = confirm
            .issue_intercom_link_decide("link-2", IntercomDecision::Confirm)
            .expect("next confirm");
        assert_eq!(next.request_id(), "desktop-confirm-2");
    }

    #[test]
    fn supports_intercom_requires_all_six_methods() {
        assert!(capabilities_with(&INTERCOM_METHODS).supports_intercom());
        for missing in INTERCOM_METHODS {
            let five: Vec<&str> = INTERCOM_METHODS
                .into_iter()
                .filter(|method| *method != missing)
                .collect();
            assert_eq!(five.len(), 5);
            assert!(
                !capabilities_with(&five).supports_intercom(),
                "without {missing}"
            );
        }
        assert!(!capabilities_with(&[]).supports_intercom());
        let old = capabilities_with(&["capabilities", "get_snapshot"]);
        assert!(!old.supports_intercom());
        for method in [
            DesktopMethod::IntercomStatus,
            DesktopMethod::IntercomPairStart,
            DesktopMethod::IntercomPairStatus,
            DesktopMethod::IntercomPairDecide,
            DesktopMethod::IntercomLinkStart,
            DesktopMethod::IntercomLinkDecide,
        ] {
            assert!(capabilities_with(&INTERCOM_METHODS).supports(method));
        }
    }

    #[test]
    fn intercom_error_codes_map_and_keep_the_message() {
        let expected = [
            "intercom_pairing_busy",
            "intercom_link_busy",
            "intercom_pairing_not_found",
            "intercom_link_not_found",
            "intercom_not_serving",
            "intercom_link_unverified",
            "intercom_link_unreachable",
            "intercom_link_refused",
            "intercom_link_invalid",
            "intercom_unavailable",
        ];
        assert_eq!(
            IntercomErrorCode::ALL.map(IntercomErrorCode::as_str),
            expected
        );
        for (code, wire) in IntercomErrorCode::ALL.into_iter().zip(expected) {
            assert_eq!(wire.parse::<IntercomErrorCode>().ok(), Some(code));
            assert_eq!(code.to_string(), wire);
            let info = DesktopErrorInfo {
                code: wire.into(),
                message: "check that the other machine serves intercom and its firewall".into(),
            };
            assert_eq!(info.intercom_error(), Some(code));
            assert!(info.kind().is_some(), "{wire}");
        }
        let busy = DesktopErrorInfo {
            code: "intercom_link_busy".into(),
            message: String::new(),
        };
        assert!(busy.kind().unwrap().is_retryable());

        let hint = "check that the other machine serves intercom and that its firewall and, on Tailscale, the tailnet ACL allow the port";
        let Err(DesktopRpcError::RemoteError(info)) =
            error_response("intercom_link_unreachable", hint).intercom_link_decide()
        else {
            panic!("expected remote error");
        };
        assert_eq!(
            info.intercom_error(),
            Some(IntercomErrorCode::LinkUnreachable)
        );
        assert_eq!(info.message, hint);
        assert_eq!(info.kind(), Some(DesktopErrorCode::IntercomLinkUnreachable));

        let invalid = DesktopErrorInfo {
            code: "invalid_request".into(),
            message: "Invalid intercom_link_start parameters".into(),
        };
        assert_eq!(invalid.intercom_error(), None);
        assert_eq!(invalid.kind(), Some(DesktopErrorCode::InvalidRequest));
        let unknown = DesktopErrorInfo {
            code: "teapot".into(),
            message: String::new(),
        };
        assert_eq!(unknown.intercom_error(), None);
        assert_eq!(unknown.kind(), None);
    }

    #[test]
    fn code_bearing_intercom_types_redact_the_code_from_debug_and_errors() {
        let code = "SECRET-CODE-123";
        let started = response(json!({
            "pairingId": "pair-1",
            "code": code,
            "expiresAt": 1_700_000_000_000u64,
            "serving": { "host": "0.0.0.0", "port": 8443 },
        }))
        .intercom_pair_start()
        .unwrap();
        let debug = format!("{started:?}");
        assert!(!debug.contains(code), "{debug}");
        assert!(debug.contains("pair-1"));

        let params = IntercomLinkStartParams::new("studio.local:8443", code, Some("Laptop"));
        let debug = format!("{params:?}");
        assert!(!debug.contains(code), "{debug}");
        assert!(debug.contains("studio.local:8443"));

        let request = DesktopRequest::intercom_link_start("desktop-1", &params).unwrap();
        let debug = format!("{request:?}");
        assert!(!debug.contains(code), "{debug}");
        assert!(debug.contains("IntercomLinkStart"));

        let too_long = format!("SECRET{}", "x".repeat(40));
        let invalid = IntercomLinkStartParams::new("studio.local:8443", too_long, None);
        let error = DesktopRequest::intercom_link_start("desktop-1", &invalid).unwrap_err();
        assert!(!format!("{error:?}").contains("SECRET"), "{error:?}");
        assert!(!error.to_string().contains("SECRET"), "{error}");
    }
}
