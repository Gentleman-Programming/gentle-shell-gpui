//! The other machines of the host's list as the phone's list of pages has
//! them ([`Hub::others`]), and the pages each says its projects serve
//! ([`Hub::pages`]), asked over its connection.

use std::time::{Duration, Instant};

use pi_rpc::remote::relay as wire;
use serde_json::Value;

use super::streams::{MALFORMED, NoStream, said};
use super::{Failure, Hub, Link};
use crate::pages_found::Found;

/// Why a machine that isn't connected can't be asked.
const AWAY: &str = "this machine has no connection to it now";

/// A machine of the list but this one.
pub struct Other {
    pub id: String,
    pub name: String,
    /// The system it said it runs on.
    pub os: Option<String>,
    /// Why no page of it opens now, as last known.
    pub closed: Option<NoStream>,
}

/// Why a machine's pages aren't known.
pub enum NoPages {
    Machine(NoStream),
    /// Connected, it didn't answer in time.
    Late,
}

impl Link {
    fn closed(&self) -> Option<NoStream> {
        match self.connection.lock().unwrap().as_ref() {
            None => Some(NoStream::OutOfReach(AWAY.into())),
            Some(peer) => (!peer.tcp).then_some(NoStream::TooOld),
        }
    }
}

impl Hub {
    /// The machines of `list` but this one, once each, in its order.
    pub fn others(&self, list: &[Value]) -> Vec<Other> {
        let mut others: Vec<Other> = Vec::new();
        for entry in list {
            let Some(id) = entry["fingerprint"].as_str() else {
                continue;
            };
            let (os, closed) = match self.other(id) {
                Ok(link) => {
                    let os = link.seen.lock().unwrap().os.clone();
                    (os, link.closed())
                }
                Err(NoStream::Paired) => (None, Some(NoStream::Paired)),
                // This one, by whichever address, or none to reach it by.
                Err(_) => continue,
            };
            if others.iter().any(|other| other.id == id) {
                continue;
            }
            others.push(Other {
                id: id.into(),
                name: entry["name"].as_str().unwrap_or(id).into(),
                os,
                closed,
            });
        }
        others
    }

    /// The pages `machine`, another one, says its projects serve, as
    /// [`wire::parse_pages`] reads them, within `deadline`; none, and why, when
    /// it refuses or says anything else.
    pub fn pages(&self, machine: &str, deadline: Duration) -> Result<Found, NoPages> {
        let link = self.other(machine).map_err(NoPages::Machine)?;
        let id = self.next("pages");
        let asked = Instant::now();
        match link.ask_within(&id, &wire::pages(&id), deadline) {
            Ok(reply) => Ok(match wire::parse_pages(&reply) {
                Some((pages, why)) => Found { pages, why },
                None if reply["type"] == "error" => {
                    Found::none(said(reply["message"].as_str().unwrap_or("refused")))
                }
                None => Found::none(MALFORMED),
            }),
            Err(Failure::Unsupported(_)) => Err(NoPages::Machine(NoStream::TooOld)),
            Err(_) => Err(match link.closed() {
                Some(why) => NoPages::Machine(why),
                // Its connection was lost, and is back since.
                None if asked.elapsed() < deadline => {
                    NoPages::Machine(NoStream::OutOfReach(AWAY.into()))
                }
                None => NoPages::Late,
            }),
        }
    }
}
