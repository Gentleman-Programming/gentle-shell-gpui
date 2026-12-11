//! The phone host's narrow request to its running Desktop over loopback.

use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const INSTANCE_FILE: &str = "instance.json";

#[derive(Serialize, Deserialize)]
pub struct InstanceRecord {
    pub port: u16,
    pub token: String,
    pub pid: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rename {
    pub name: String,
    /// An exact expected value from the catalog, never a path to open.
    pub root: String,
    pub new_name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Operation {
    RenameGuarded(Rename),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameOutcome {
    Renamed,
    Invalid,
    Conflict,
    Unavailable,
    Unknown,
}

/// Try once, using only the Desktop data directory chosen by the host. No
/// connection or setup failure can have sent a request; once writing starts,
/// only an explicit typed reply can establish the outcome.
pub fn rename(desktop_dir: &Path, request: Rename) -> RenameOutcome {
    use RenameOutcome::{Unavailable, Unknown};

    #[derive(Serialize)]
    struct Message {
        token: String,
        // Use the existing typed workspace field. Older listeners reject an
        // unknown command rather than mistaking it for a launch request.
        workspace: Operation,
    }

    let Ok(raw) = std::fs::read(desktop_dir.join(INSTANCE_FILE)) else {
        return Unavailable;
    };
    let Ok(record) = serde_json::from_slice::<InstanceRecord>(&raw) else {
        return Unavailable;
    };
    let address = SocketAddr::from(([127, 0, 0, 1], record.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(400)) else {
        return Unavailable;
    };
    if stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .is_err()
        || stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .is_err()
    {
        return Unavailable;
    }
    let Ok(mut line) = serde_json::to_vec(&Message {
        token: record.token,
        workspace: Operation::RenameGuarded(request),
    }) else {
        return Unavailable;
    };
    line.push(b'\n');
    if stream.write_all(&line).is_err() {
        return Unknown;
    }
    let mut reply = Vec::new();
    if BufReader::new(stream)
        .take(64)
        .read_until(b'\n', &mut reply)
        .is_err()
        || !reply.ends_with(b"\n")
    {
        return Unknown;
    }
    serde_json::from_slice(&reply).unwrap_or(Unknown)
}
