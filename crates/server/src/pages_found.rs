//! The pages the owner's projects serve on this machine: what
//! `Server::find_pages` answers phone access, and `Server::pages_here` the
//! host of another list, each looked for once for everyone who asks
//! meanwhile. On macOS and Linux they are found by themselves
//! (`previews.rs`); on Windows nothing is looked for, run nor asked, and the
//! port is typed by hand, as it can be anywhere.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long a search may take: whoever asked is told so then. Reading a
/// folder of a network mount that is gone may never end.
const SEARCH_DEADLINE: Duration = Duration::from_secs(30);
/// The most searches running at once, those past [`SEARCH_DEADLINE`]
/// included: with so many stuck, no other begins until one ends.
const SEARCHES: usize = 4;

/// Why there are none once a search's time is up.
const LATE: &str = "looking for pages took too long: a folder or a program here doesn't answer. \
                    Try again, or type the port by hand";
/// Why there are none while [`SEARCHES`] are stuck.
const STUCK: &str = "earlier searches for pages are still waiting for a folder or a program here \
                     that doesn't answer: type the port by hand";
/// Why there are none after a search that panicked, or couldn't start.
const FAILED: &str = "the search for pages failed: try again";
/// Why none is looked for without a home folder, which no project is.
#[cfg(unix)]
const HOMELESS: &str = "this account's home folder isn't known (HOME), so its projects' pages \
                        can't be told apart";

/// Why Windows lists none; how it begins tells the phone, which says it in
/// its own words.
#[cfg(not(unix))]
const BY_HAND: &str = "On Windows your projects' pages aren't looked for: type the port by hand";

/// A web server of one of a machine's projects.
pub use pi_rpc::remote::relay::ServedPage as Page;

/// The pages found, by port, and why some may be missing, or all are: it
/// names no folder.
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

    /// These, `why` besides what they already say, if any.
    pub fn and_why(mut self, why: Option<&str>) -> Self {
        if let Some(why) = why {
            self.why = Some(match self.why {
                Some(said) => format!("{said}; {why}"),
                None => why.to_string(),
            });
        }
        self
    }
}

/// Look for the pages of the projects in session folders `folders`, on ports
/// the gateway `opens`: any other is neither asked nor listed. `home` is this
/// account's home folder.
#[cfg(unix)]
pub fn search(
    folders: impl FnOnce() -> Vec<PathBuf>,
    home: Option<PathBuf>,
    opens: impl Fn(u16) -> bool,
) -> Found {
    let Some(home) = home else {
        return Found::none(HOMELESS);
    };
    crate::previews::servers(folders(), &home, opens)
}

#[cfg(not(unix))]
pub fn search(
    _folders: impl FnOnce() -> Vec<PathBuf>,
    _home: Option<PathBuf>,
    _opens: impl Fn(u16) -> bool,
) -> Found {
    Found::none(BY_HAND)
}

/// The search under way, if any: whoever asks meanwhile gets what it finds.
/// Nobody waits past its deadline; the next one to ask then begins another.
#[derive(Default)]
pub struct Search {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    under_way: Option<UnderWay>,
    /// Searches running, also those nobody waits for any more.
    running: usize,
    /// Searches begun: the last one's number.
    begun: u64,
}

struct UnderWay {
    number: u64,
    until: Instant,
    /// Who waits for it.
    waiting: Vec<mpsc::Sender<Found>>,
}

impl Search {
    /// What `search` finds, or what the one under way does; none, and why,
    /// at its deadline. It runs on a thread of its own, with nothing locked.
    pub fn shared(self: &Arc<Self>, search: impl FnOnce() -> Found + Send + 'static) -> Found {
        self.within(SEARCH_DEADLINE, search)
    }

    /// [`Self::shared`], waiting `deadline` at most.
    fn within(
        self: &Arc<Self>,
        deadline: Duration,
        search: impl FnOnce() -> Found + Send + 'static,
    ) -> Found {
        let now = Instant::now();
        let (tell, told) = mpsc::channel();
        let (until, begins) = {
            let state = &mut *self.state.lock().unwrap();
            match state.under_way.as_mut().filter(|on| now < on.until) {
                Some(on) => {
                    on.waiting.push(tell);
                    (on.until.min(now + deadline), None)
                }
                None if state.running >= SEARCHES => return Found::none(STUCK),
                None => {
                    state.running += 1;
                    state.begun += 1;
                    let (number, until) = (state.begun, now + deadline);
                    state.under_way = Some(UnderWay {
                        number,
                        until,
                        waiting: vec![tell],
                    });
                    (until, Some(number))
                }
            }
        };
        if let Some(number) = begins {
            let ending = Ending {
                search: self.clone(),
                number,
                found: None,
            };
            // Not started, its end comes at once.
            let _ = std::thread::Builder::new()
                .name("find-pages".into())
                .spawn(move || {
                    let mut ending = ending;
                    ending.found = Some(search());
                });
        }
        match told.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(found) => found,
            Err(mpsc::RecvTimeoutError::Timeout) => Found::none(LATE),
            // It ended with nothing to tell.
            Err(mpsc::RecvTimeoutError::Disconnected) => Found::none(FAILED),
        }
    }
}

/// The end of a search, when dropped: who waited is told what it `found`, or
/// left waiting no more when it panicked.
struct Ending {
    search: Arc<Search>,
    number: u64,
    found: Option<Found>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        let mut state = self.search.state.lock().unwrap();
        state.running -= 1;
        // Another may have begun past its deadline.
        let own = state.under_way.take_if(|on| on.number == self.number);
        drop(state);
        if let (Some(own), Some(found)) = (own, &self.found) {
            for waiting in own.waiting {
                let _ = waiting.send(found.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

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

    /// Wait until `count` wait for the search under way.
    fn wait_for(search: &Search, count: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        let waiting = || {
            let state = search.state.lock().unwrap();
            state.under_way.as_ref().map(|on| on.waiting.len())
        };
        while waiting() != Some(count) {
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
        wait_for(&search, 1);
        let others = [0; 3].map(|_| {
            let looked = looked.clone();
            ask(&search, move || {
                looked.fetch_add(1, Ordering::SeqCst);
                found(1)
            })
        });
        wait_for(&search, 4);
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
        wait_for(&search, 1);
        let other = ask(&search, || found(1));
        wait_for(&search, 2);
        drop(go_on);
        for asked in [first, other] {
            assert_eq!(asked.join().unwrap(), Found::none(FAILED));
        }
        assert_eq!(search.shared(|| found(3000)), found(3000));
    }

    /// A search that never ends holds nobody past its deadline, whoever
    /// began it, nor the searches after it; so many stuck at once, no more
    /// begin until one ends. Those stuck end only when told, and the others
    /// have the whole deadline, so a busy machine changes nothing.
    #[test]
    fn a_stuck_search_holds_nobody_and_so_many_stuck_begin_no_more() {
        const SOON: Duration = Duration::from_millis(20);
        let search = Arc::new(Search::default());
        let (go_on, held) = mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let looked = Arc::new(AtomicUsize::new(0));
        let stuck = || {
            let (held, looked) = (held.clone(), looked.clone());
            move || {
                looked.fetch_add(1, Ordering::SeqCst);
                let _ = held.lock().unwrap().recv();
                found(1)
            }
        };
        let running = |count: usize| {
            let until = Instant::now() + Duration::from_secs(30);
            while search.state.lock().unwrap().running != count {
                assert!(Instant::now() < until, "never {count} running");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // Who shares one under way waits for its own deadline at most.
        let first = ask(&search, stuck());
        wait_for(&search, 1);
        let shared = search.within(SOON, || panic!("it began another"));
        assert_eq!(shared, Found::none(LATE));
        go_on.send(()).unwrap();
        assert_eq!(first.join().unwrap(), found(1));
        running(0);
        for _ in 0..SEARCHES {
            // The next one looks again, with those before still stuck.
            assert_eq!(search.shared(|| found(3000)), found(3000));
            assert_eq!(search.within(SOON, stuck()), Found::none(LATE));
        }
        assert_eq!(search.shared(|| found(3000)), Found::none(STUCK));
        // One ends: what it found late is nobody's, and another may begin.
        go_on.send(()).unwrap();
        running(SEARCHES - 1);
        assert_eq!(search.shared(|| found(3000)), found(3000));
        // Told to end, each has looked once.
        drop(go_on);
        running(0);
        assert_eq!(looked.load(Ordering::SeqCst), 1 + SEARCHES);
    }

    #[cfg(unix)]
    #[test]
    fn without_a_home_folder_none_is_looked_for_and_it_is_said() {
        let folders = || -> Vec<PathBuf> { panic!("asked for the sessions' folders") };
        let opens = |_: u16| -> bool { panic!("looked at a port") };
        assert_eq!(search(folders, None, opens), Found::none(HOMELESS));
    }

    /// Windows says no process's folder, so nothing there tells a project's
    /// server from any other program's.
    #[cfg(windows)]
    #[test]
    fn on_windows_nothing_is_looked_for_and_the_port_is_typed_by_hand() {
        let folders = || -> Vec<PathBuf> { panic!("asked for the sessions' folders") };
        let opens = |_: u16| -> bool { panic!("looked at a port") };
        assert_eq!(search(folders, None, opens), Found::none(BY_HAND));
        // The phone's words for it are told by these (`BY_HAND` in app.js).
        assert!(BY_HAND.starts_with("On Windows"));
    }
}
