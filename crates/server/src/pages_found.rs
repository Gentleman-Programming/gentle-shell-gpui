//! The pages the owner's projects serve on this machine: what
//! `Server::find_pages` answers, looked for once for everyone who asks
//! meanwhile. On macOS and Linux they are found by themselves
//! (`previews.rs`); on Windows nothing is looked for, run nor asked, and the
//! port is typed by hand, as it can be anywhere.

use std::path::PathBuf;
use std::sync::{Mutex, mpsc};

/// Why Windows lists none.
#[cfg(not(unix))]
const BY_HAND: &str = "On Windows your projects' pages aren't looked for: type the port by hand";

/// A web server of one of this machine's projects, as the phone may see it:
/// no process, folder nor command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// Its project's name.
    pub project: String,
    /// What it runs, by its short name (`vite`), when that is known.
    pub command: Option<String>,
    pub port: u16,
}

/// The pages found, by port; none, and why, when they couldn't be looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub pages: Vec<Page>,
    pub why: Option<String>,
}

impl Found {
    /// None, for `why`.
    pub fn none(why: impl Into<String>) -> Self {
        Self {
            pages: Vec::new(),
            why: Some(why.into()),
        }
    }
}

/// Look for the pages of the projects in session folders `folders`, on ports
/// the gateway `opens`: any other is neither asked nor listed.
#[cfg(unix)]
pub fn search(folders: impl FnOnce() -> Vec<PathBuf>, opens: impl Fn(u16) -> bool) -> Found {
    match crate::previews::servers(folders(), crate::paths::home().as_deref(), opens) {
        Ok(pages) => Found { pages, why: None },
        Err(why) => Found::none(why),
    }
}

#[cfg(not(unix))]
pub fn search(_folders: impl FnOnce() -> Vec<PathBuf>, _opens: impl Fn(u16) -> bool) -> Found {
    Found::none(BY_HAND)
}

/// The search under way, if any: whoever asks meanwhile gets what it finds.
#[derive(Default)]
pub struct Search {
    /// Who waits for it; none while nothing is looked for.
    waiting: Mutex<Option<Vec<mpsc::Sender<Found>>>>,
}

impl Search {
    /// What `search` finds, or what the one under way does. Nothing is locked
    /// while it looks.
    pub fn shared(&self, search: impl FnOnce() -> Found) -> Found {
        let under_way = {
            let mut waiting = self.waiting.lock().unwrap();
            match waiting.as_mut() {
                Some(waiting) => {
                    let (tell, told) = mpsc::channel();
                    waiting.push(tell);
                    Some(told)
                }
                None => {
                    *waiting = Some(Vec::new());
                    None
                }
            }
        };
        if let Some(told) = under_way {
            // Nothing is told only when that search panicked.
            return told
                .recv()
                .unwrap_or_else(|_| Found::none("the search for pages failed: try again"));
        }
        let mut ending = Ending {
            search: self,
            found: None,
        };
        ending.found.insert(search()).clone()
    }
}

/// The end of a search, when dropped: who waited is told what it `found`, or
/// left waiting no more when it panicked.
struct Ending<'a> {
    search: &'a Search,
    found: Option<Found>,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let waiting = self.search.waiting.lock().unwrap().take();
        if let Some(found) = &self.found {
            for waiting in waiting.into_iter().flatten() {
                let _ = waiting.send(found.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    fn found(port: u16) -> Found {
        let page = Page {
            project: "coffee-shop".into(),
            command: Some("vite".into()),
            port,
        };
        Found {
            pages: vec![page],
            why: None,
        }
    }

    /// Ask `search` from a thread of its own, which looks with `look`.
    fn ask(
        search: &Arc<Search>,
        look: impl FnOnce() -> Found + Send + 'static,
    ) -> std::thread::JoinHandle<Found> {
        let search = search.clone();
        std::thread::spawn(move || search.shared(look))
    }

    /// Wait until `count` ask while another's search is under way.
    fn wait_for(search: &Search, count: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while search.waiting.lock().unwrap().as_ref().map(Vec::len) != Some(count) {
            assert!(Instant::now() < until, "{count} never waited");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn who_asks_while_pages_are_looked_for_shares_that_search() {
        let search = Arc::new(Search::default());
        let looked = Arc::new(AtomicUsize::new(0));
        let (go_on, held) = mpsc::channel::<()>();
        let first = {
            let looked = looked.clone();
            ask(&search, move || {
                looked.fetch_add(1, Ordering::SeqCst);
                held.recv_timeout(Duration::from_secs(20)).unwrap();
                found(5173)
            })
        };
        // Its lock is free while it looks, so others can ask.
        wait_for(&search, 0);
        let others = [0; 3].map(|_| {
            let looked = looked.clone();
            ask(&search, move || {
                looked.fetch_add(1, Ordering::SeqCst);
                found(1)
            })
        });
        wait_for(&search, 3);
        go_on.send(()).unwrap();
        assert_eq!(first.join().unwrap(), found(5173));
        for other in others {
            assert_eq!(other.join().unwrap(), found(5173));
        }
        assert_eq!(looked.load(Ordering::SeqCst), 1);
        // Over, the next one looks again.
        assert_eq!(search.shared(|| found(3000)), found(3000));
    }

    #[test]
    fn a_search_that_panics_leaves_nobody_waiting() {
        let search = Arc::new(Search::default());
        let (go_on, held) = mpsc::channel::<()>();
        let first = ask(&search, move || {
            let _ = held.recv_timeout(Duration::from_secs(20));
            panic!("on purpose");
        });
        wait_for(&search, 0);
        let other = ask(&search, || found(1));
        wait_for(&search, 1);
        drop(go_on);
        assert!(first.join().is_err());
        let told = other.join().unwrap();
        assert_eq!(told, Found::none("the search for pages failed: try again"));
        assert_eq!(search.shared(|| found(3000)), found(3000));
    }

    /// Windows says no process's folder, so nothing there tells a project's
    /// server from any other program's.
    #[cfg(windows)]
    #[test]
    fn on_windows_nothing_is_looked_for_and_the_port_is_typed_by_hand() {
        let folders = || -> Vec<PathBuf> { panic!("asked for the sessions' folders") };
        let opens = |_: u16| -> bool { panic!("looked at a port") };
        assert_eq!(search(folders, opens), Found::none(BY_HAND));
    }
}
