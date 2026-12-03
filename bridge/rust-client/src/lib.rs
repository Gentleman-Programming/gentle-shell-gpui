//! Asynchronous protocol-v1 client. Transport is delegated to the existing bridge helper.
pub mod discovery;
mod protocol;
mod transport;
mod watch;

pub use protocol::{
    Client, ControlAction, ControlCode, ControlReceipt, Event, HistoryRow, Phase, Snapshot, Status,
    Subscription,
};
pub use transport::{Bridge, ProcessState, Remote, Session, Transport};
pub use watch::{Update, Watcher};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid bridge input: {0}")]
    Input(&'static str),
    #[error("bridge protocol: {0}")]
    Protocol(&'static str),
    #[error("bridge rejected the request: {0}")]
    Rejected(String),
    #[error("bridge request timed out")]
    Timeout,
    #[error("bridge disconnected")]
    Disconnected,
    #[error("helper exited unsuccessfully: {0}")]
    Helper(std::process::ExitStatus),
    #[error("connection is no longer usable")]
    Closed,
    #[error("control request {id}: outcome unconfirmed; inspect history before retrying: {source}")]
    Unconfirmed {
        id: String,
        #[source]
        source: Box<Error>,
    },
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) const MAX_FRAME: usize = 64 * 1024;
pub(crate) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub(crate) fn instance_id(id: &str) -> Result<()> {
    if id.len() == 36
        && uuid::Uuid::parse_str(id)
            .is_ok_and(|u| u.hyphenated().to_string().eq_ignore_ascii_case(id))
    {
        Ok(())
    } else {
        Err(Error::Input("invalid instance UUID"))
    }
}
pub(crate) fn request_id(id: &str) -> Result<()> {
    if !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(())
    } else {
        Err(Error::Input("invalid request ID"))
    }
}
pub fn new_request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
