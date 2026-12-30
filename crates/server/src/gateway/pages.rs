//! Which page each of the gateway's listeners has, kept owner-only in
//! `<state>/gateway-pages.json`, so a page keeps its address on every device
//! and across restarts, for whom it was: with another identity let in, or a
//! file that can't be read, or not whole, no listener has any.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use pi_rpc::remote::proxy::Identity;
use serde_json::{Value, json};

use super::Target;

pub(super) struct Pages {
    file: PathBuf,
    whose: Identity,
    /// By the listener's port.
    on: BTreeMap<u16, Target>,
    /// The file couldn't be read this time: it is left as it is.
    unread: bool,
}

impl Pages {
    /// The pages kept in `state` for `whose`; none, kept so, when what is
    /// there isn't theirs or makes no sense. None either when it can't be read
    /// now, but then the file stays, for the next time.
    pub(super) fn load(state: &Path, whose: Identity) -> Self {
        let file = state.join("gateway-pages.json");
        let saved = std::fs::read_to_string(&file);
        let mut pages = Self {
            file,
            whose,
            on: BTreeMap::new(),
            unread: false,
        };
        if let Err(error) = &saved {
            match error.kind() {
                ErrorKind::NotFound => return pages,
                // Not text.
                ErrorKind::InvalidData => {}
                _ => {
                    eprintln!(
                        "preview gateway: could not read which page each address has: {error}; \
                         until it is served again, make their links again"
                    );
                    pages.unread = true;
                    return pages;
                }
            }
        }
        match saved.ok().and_then(|text| parse(&text, &pages.whose)) {
            Some(on) => pages.on = on,
            None => {
                eprintln!(
                    "preview gateway: which page each address has isn't known any more; \
                     make their links again"
                );
                pages.save();
            }
        }
        pages
    }

    /// The page `listener` has.
    pub(super) fn get(&self, listener: u16) -> Option<&Target> {
        self.on.get(&listener)
    }

    /// Give `listener` to `page`, which leaves any other it had; whether it
    /// wasn't its already.
    pub(super) fn put(&mut self, listener: u16, page: &Target) -> bool {
        if self.get(listener) == Some(page) {
            return false;
        }
        self.on.retain(|_, had| had != page);
        self.on.insert(listener, page.clone());
        self.save();
        true
    }

    /// Keep only the pages `kept` takes.
    pub(super) fn retain(&mut self, kept: impl Fn(&Target) -> bool) {
        let before = self.on.len();
        self.on.retain(|_, page| kept(page));
        if self.on.len() != before {
            self.save();
        }
    }

    /// Not saved, the pages of before are there after a restart: the cookies
    /// of those opened since don't agree with them, so they open nothing.
    fn save(&self) {
        if self.unread {
            return;
        }
        let pages: serde_json::Map<String, Value> = self
            .on
            .iter()
            .map(|(listener, page)| {
                let page = json!({"machine": page.machine, "port": page.port});
                (listener.to_string(), page)
            })
            .collect();
        let text = json!({"identity": self.whose.to_json(), "pages": pages});
        if let Err(error) = crate::saved::write_private(&self.file, &text.to_string()) {
            eprintln!("preview gateway: could not save which page each address has: {error:#}");
        }
    }
}

/// The pages `text` keeps ([`Pages::save`]) when they are `whose`; all of
/// them or none.
fn parse(text: &str, whose: &Identity) -> Option<BTreeMap<u16, Target>> {
    let saved: Value = serde_json::from_str(text).ok()?;
    if Identity::from_json(&saved["identity"])? != *whose {
        return None;
    }
    let pages = saved["pages"].as_object()?.iter();
    pages
        .map(|(listener, page)| {
            let target = Target {
                machine: page["machine"].as_str()?.to_string(),
                port: u16::try_from(page["port"].as_u64()?).ok()?,
            };
            Some((listener.parse().ok()?, target))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file from before pages of other machines loads, and one with them as
    /// whole; anything else in it leaves none.
    #[test]
    fn a_file_from_before_other_machines_loads() {
        let whose = pi_rpc::remote::proxy::WebProxy::default().identity();
        let read = |pages: Value| {
            let text = json!({"identity": whose.to_json(), "pages": pages}).to_string();
            let on = parse(&text, &whose)?;
            Some(
                on.into_iter()
                    .map(|(at, page)| (at, page.machine, page.port))
                    .collect(),
            )
        };
        let before = json!({"47474": {"machine": "this", "port": 5173}});
        let one = (47474, "this".to_string(), 5173);
        assert_eq!(read(before), Some(vec![one.clone()]));
        let both = json!({"47474": {"machine": "this", "port": 5173},
            "47475": {"machine": "ssh://me@box", "port": 5173}});
        let other = (47475, "ssh://me@box".to_string(), 5173);
        assert_eq!(read(both), Some(vec![one, other]));
        let odd = json!({"47474": {"port": 5173}});
        assert_eq!(read(odd), None::<Vec<(u16, String, u16)>>);
    }
}
