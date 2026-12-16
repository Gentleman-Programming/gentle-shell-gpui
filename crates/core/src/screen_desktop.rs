//! Mouse and keyboard input to the user's apps (any app `gentle-screen
//! launch` didn't start) requires the user's in-memory grant.
//!
//! The grant lasts [`SESSION_MS`] and ends at once with Stop, the panic
//! shortcut or its timeout; every end bumps the epoch, so input asked for
//! under an earlier grant is refused. Yolo mode (skip risky-action
//! confirmations, at most [`YOLO_MS`] and never past the grant) has its own
//! switch and ends with the grant, so a new grant always starts with
//! confirmations on. A "no" pauses grant requests for [`DECLINE_PAUSE_MS`].
//! Times are a [`Clock`]'s session time. Ported from Gentle Dot's
//! computer-control session.

use std::cell::Cell;

use crate::screen_blocklist::{AppIdentity, blocked_reason};

pub mod chord;

pub const SESSION_MS: u64 = 30 * 60 * 1000;
pub const YOLO_MS: u64 = 60 * 60 * 1000;
/// How long after the user declines a grant the agent's next requests are
/// refused without asking again.
pub const DECLINE_PAUSE_MS: u64 = 60 * 1000;

/// Why a grant request is refused during [`DECLINE_PAUSE_MS`].
pub const DECLINED_RECENTLY: &str =
    "the user just said no to desktop control; ask them in the conversation before trying again";

/// The time grants are measured in: milliseconds that advance by whichever
/// clock advanced more since the last reading, the monotonic one or the
/// wall clock. The monotonic clock of macOS and Linux stops while the
/// computer sleeps and the wall clock can be changed, so neither alone can
/// end a grant on time. A wall clock that goes back ends everything live.
#[derive(Debug)]
pub struct Clock {
    /// The last readings (monotonic, wall) and the session time then.
    last: Cell<(u64, u64, u64)>,
}

impl Clock {
    pub fn new(mono_ms: u64, wall_ms: u64) -> Self {
        Self {
            last: Cell::new((mono_ms, wall_ms, 0)),
        }
    }

    /// The session time at these readings; it never runs backwards.
    pub fn now(&self, mono_ms: u64, wall_ms: u64) -> u64 {
        let (mono, wall, time) = self.last.get();
        let ran = mono_ms.saturating_sub(mono);
        let step = if wall_ms < wall {
            // Past the end of any grant, yolo or pause still on.
            ran.max(SESSION_MS.max(YOLO_MS).max(DECLINE_PAUSE_MS))
        } else {
            ran.max(wall_ms - wall)
        };
        let now = time.saturating_add(step);
        self.last.set((mono_ms.max(mono), wall_ms, now));
        now
    }
}

/// Why a grant ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Stopped,
    Panic,
    Timeout,
}

#[derive(Debug)]
pub struct Session {
    ends_at: Option<u64>,
    epoch: u64,
    yolo_ends_at: Option<u64>,
    declined_at: Option<u64>,
}

impl Default for Session {
    fn default() -> Self {
        use std::hash::{BuildHasher as _, RandomState};

        // An in-flight CLI can reconnect after the app restarts. Its epoch
        // must not match the first grant in the new instance. This is a
        // generation identifier, not a credential.
        Self {
            ends_at: None,
            epoch: RandomState::new().hash_one(()),
            yolo_ends_at: None,
            declined_at: None,
        }
    }
}

impl Session {
    pub fn is_active(&self, now_ms: u64) -> bool {
        self.ends_at.is_some_and(|end| now_ms < end)
    }

    /// When the grant ends, while it is active.
    pub fn ends_at(&self, now_ms: u64) -> Option<u64> {
        self.ends_at.filter(|_| self.is_active(now_ms))
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn yolo(&self, now_ms: u64) -> bool {
        self.yolo_ends_at.is_some_and(|end| now_ms < end)
    }

    /// When yolo mode ends, while it is on.
    pub fn yolo_ends_at(&self, now_ms: u64) -> Option<u64> {
        self.yolo_ends_at.filter(|_| self.yolo(now_ms))
    }

    /// Starts (or renews) a grant of [`SESSION_MS`].
    pub fn grant(&mut self, now_ms: u64) {
        // A lapse nobody observed yet still ends the old grant first, so its
        // epoch can't carry over into the new one.
        self.expire(now_ms);
        self.ends_at = Some(now_ms + SESSION_MS);
    }

    /// Ends the grant; false when there was none to end.
    pub fn end(&mut self, _why: End) -> bool {
        // Yolo belongs to the grant: a new grant starts with confirmations on.
        self.yolo_ends_at = None;
        if self.ends_at.take().is_none() {
            return false;
        }
        self.epoch = self.epoch.wrapping_add(1);
        true
    }

    /// Turns yolo mode on for [`YOLO_MS`] but never past the grant's end
    /// (without a grant it stays off), or off.
    pub fn set_yolo(&mut self, on: bool, now_ms: u64) {
        self.yolo_ends_at = on
            .then_some(now_ms + YOLO_MS)
            .zip(self.ends_at(now_ms))
            .map(|(yolo, grant)| yolo.min(grant));
    }

    /// The user declined a grant at `now_ms`: refuse requests without
    /// asking for [`DECLINE_PAUSE_MS`].
    pub fn decline(&mut self, now_ms: u64) {
        self.declined_at = Some(now_ms);
    }

    fn declined_recently(&self, now_ms: u64) -> bool {
        self.declined_at
            .is_some_and(|at| now_ms < at.saturating_add(DECLINE_PAUSE_MS))
    }

    /// Ends the grant (with [`End::Timeout`]) and yolo mode once `now_ms`
    /// reaches their end; true when either changed.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        let yolo_over = self.yolo_ends_at.is_some_and(|end| now_ms >= end);
        if yolo_over {
            self.yolo_ends_at = None;
        }
        let grant_over = self.ends_at.is_some_and(|end| now_ms >= end) && self.end(End::Timeout);
        yolo_over || grant_over
    }
}

/// How input may reach a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The user's app, under an active desktop-control grant of this epoch.
    Desktop { epoch: u64 },
    /// The user's app, with no active grant.
    NotGranted,
    /// The user's app is one input may never reach (see [`crate::screen_blocklist`]).
    Blocked(&'static str),
}

/// For an app `launch` didn't start, only the blocklist and the live grant
/// determine whether input may reach it (launched apps never ask).
pub fn access(session: &Session, now_ms: u64, app: &AppIdentity, own_pid: u32) -> Access {
    // First: a blocked app is never reached, launched or not.
    if let Some(reason) = blocked_reason(app, own_pid) {
        Access::Blocked(reason)
    } else if !session.is_active(now_ms) {
        Access::NotGranted
    } else {
        Access::Desktop {
            epoch: session.epoch,
        }
    }
}

impl Session {
    /// Whether input allowed under `epoch` may still go on at `now_ms`:
    /// the grant it came from is the active one. Checked before each piece
    /// of input, so Stop and panic cut an op that is under way.
    pub fn holds(&self, epoch: u64, now_ms: u64) -> bool {
        self.epoch == epoch && self.is_active(now_ms)
    }
}

/// What `gentle-screen` asks the running app before sending input.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// May input reach `app`, and does it need the user's confirmation?
    Authorize {
        app: AppIdentity,
        #[serde(default)]
        risk: Option<crate::screen_risk::Risk>,
    },
    /// May input allowed under `epoch` go on?
    Holds { epoch: u64 },
}

/// The app's answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Allow {
        epoch: u64,
    },
    /// No grant yet: ask the user for one, then answer again.
    AskGrant,
    /// Allowed once the user confirms `risk` (and the grant still holds).
    Confirm {
        epoch: u64,
        risk: crate::screen_risk::Risk,
    },
    Refuse {
        kind: &'static str,
        message: String,
    },
}

/// How the app answers `request` at `now_ms`; `own_pid` is the app's.
pub fn answer(session: &Session, now_ms: u64, own_pid: u32, request: &Request) -> Answer {
    match request {
        Request::Holds { epoch } if session.holds(*epoch, now_ms) => {
            Answer::Allow { epoch: *epoch }
        }
        Request::Holds { .. } => Answer::Refuse {
            kind: "stopped",
            message:
                "desktop control ended (Stop, panic or timeout); ask the user to grant it again"
                    .into(),
        },
        Request::Authorize { app, risk } => match access(session, now_ms, app, own_pid) {
            Access::Desktop { epoch } => match risk {
                Some(risk) if !session.yolo(now_ms) => Answer::Confirm {
                    epoch,
                    risk: risk.clone(),
                },
                _ => Answer::Allow { epoch },
            },
            Access::Blocked(label) => Answer::Refuse {
                kind: "blocked",
                message: format!("desktop control never drives {label}"),
            },
            Access::NotGranted if session.declined_recently(now_ms) => Answer::Refuse {
                kind: "declined",
                message: DECLINED_RECENTLY.into(),
            },
            Access::NotGranted => Answer::AskGrant,
        },
    }
}

/// `answer` as the JSON line `gentle-screen` reads. A `Confirm` the user
/// hasn't answered yet is refused: nothing runs without the confirmation.
pub fn reply(answer: &Answer) -> serde_json::Value {
    match answer {
        Answer::Allow { epoch } => crate::screen::ok(serde_json::json!({ "epoch": epoch })),
        Answer::Confirm { .. } => {
            crate::screen::error("declined", "the user didn't confirm this input")
        }
        Answer::AskGrant => crate::screen::error(
            "not_granted",
            "desktop control is off and the user didn't turn it on",
        ),
        Answer::Refuse { kind, message } => crate::screen::error(kind, message.clone()),
    }
}

/// How many characters desktop-control typing sends between grant checks.
pub const TYPE_PIECE: usize = 16;

/// `text` in the pieces desktop-control typing sends, checking the grant
/// before each: at most [`TYPE_PIECE`] characters, and each newline or
/// carriage return (Linux sends both as Return) ends one (Return may send,
/// so Stop must land before the next line), as does a tab (it can move the
/// focus to a button the next space presses).
pub fn type_pieces(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let (mut start, mut count) = (0, 0);
    for (at, c) in text.char_indices() {
        count += 1;
        let end = at + c.len_utf8();
        if matches!(c, '\n' | '\r' | '\t') || count == TYPE_PIECE {
            pieces.push(&text[start..end]);
            (start, count) = (end, 0);
        }
    }
    if start < text.len() {
        pieces.push(&text[start..]);
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000_000;

    #[test]
    fn a_new_session_is_idle() {
        let session = Session::default();
        assert!(!session.is_active(NOW));
        assert_eq!(session.ends_at(NOW), None);
        assert!(!session.holds(session.epoch(), NOW));
        assert!(!session.yolo(NOW));
    }

    #[test]
    fn a_grant_lasts_thirty_minutes() {
        let mut session = Session::default();
        session.grant(NOW);
        assert!(session.is_active(NOW + SESSION_MS - 1));
        assert_eq!(session.ends_at(NOW + 5), Some(NOW + SESSION_MS));
        assert!(!session.is_active(NOW + SESSION_MS));
        assert_eq!(session.ends_at(NOW + SESSION_MS), None);
    }

    #[test]
    fn renewing_a_grant_restarts_its_thirty_minutes() {
        let mut session = Session::default();
        let initial = session.epoch();
        session.grant(NOW);
        session.grant(NOW + 1_000);
        assert_eq!(session.ends_at(NOW + 1_000), Some(NOW + 1_000 + SESSION_MS));
        assert_eq!(session.epoch(), initial);
    }

    #[test]
    fn renewing_after_an_unobserved_lapse_still_bumps_the_epoch() {
        let mut session = Session::default();
        let initial = session.epoch();
        session.grant(NOW);
        // The grant lapsed, but nothing called `expire` before the renewal.
        session.grant(NOW + SESSION_MS + 10);
        assert_eq!(session.epoch(), initial.wrapping_add(1));
        assert!(session.is_active(NOW + SESSION_MS + 10));
    }

    #[test]
    fn stop_and_panic_end_the_grant_at_once_and_bump_the_epoch() {
        for why in [End::Stopped, End::Panic] {
            let mut session = Session::default();
            let initial = session.epoch();
            session.grant(NOW);
            assert!(session.end(why));
            assert!(!session.is_active(NOW));
            assert_eq!(session.epoch(), initial.wrapping_add(1));
        }
    }

    #[test]
    fn ending_an_idle_session_changes_nothing() {
        let mut session = Session::default();
        let initial = session.epoch();
        assert!(!session.end(End::Stopped));
        assert_eq!(session.epoch(), initial);
    }

    #[test]
    fn the_grant_times_out_once() {
        let mut session = Session::default();
        let initial = session.epoch();
        session.grant(NOW);
        assert!(!session.expire(NOW + SESSION_MS - 1));
        assert!(session.expire(NOW + SESSION_MS));
        assert_eq!(session.epoch(), initial.wrapping_add(1));
        assert!(!session.expire(NOW + SESSION_MS + 1));
        assert_eq!(session.epoch(), initial.wrapping_add(1));
    }

    /// Yolo never outlives the grant it skips confirmations for: it ends
    /// when the grant does, and there is none without a grant.
    #[test]
    fn yolo_ends_with_the_grant_at_the_latest() {
        let mut session = Session::default();
        session.set_yolo(true, NOW);
        assert!(!session.yolo(NOW), "no grant, no yolo");
        session.grant(NOW);
        session.set_yolo(true, NOW + 60_000);
        assert_eq!(session.yolo_ends_at(NOW + 60_000), Some(NOW + SESSION_MS));
        assert!(session.yolo(NOW + SESSION_MS - 1));
        assert!(!session.yolo(NOW + SESSION_MS));
        assert!(session.expire(NOW + SESSION_MS));
        assert!(!session.expire(NOW + SESSION_MS + 1));
        session.grant(NOW);
        session.set_yolo(true, NOW);
        session.set_yolo(false, NOW + 5);
        assert!(!session.yolo(NOW + 5));
    }

    /// After the user says no, the agent's next requests are refused
    /// without asking (and without pulling the window forward) for a minute.
    #[test]
    fn a_decline_pauses_grant_requests_for_a_minute() {
        let mut session = Session::default();
        let request = Request::Authorize {
            app: app(7, "firefox"),
            risk: None,
        };
        session.decline(NOW);
        for at in [NOW, NOW + DECLINE_PAUSE_MS - 1] {
            assert_eq!(
                answer(&session, at, OWN, &request),
                Answer::Refuse {
                    kind: "declined",
                    message: DECLINED_RECENTLY.into()
                }
            );
        }
        assert_eq!(
            answer(&session, NOW + DECLINE_PAUSE_MS, OWN, &request),
            Answer::AskGrant
        );
        // A blocked app is still named as blocked.
        session.decline(NOW);
        assert!(matches!(
            answer(
                &session,
                NOW,
                OWN,
                &Request::Authorize {
                    app: app(7, "keepassxc"),
                    risk: None
                }
            ),
            Answer::Refuse {
                kind: "blocked",
                ..
            }
        ));
    }

    #[test]
    fn every_end_of_the_grant_turns_yolo_off() {
        for why in [End::Stopped, End::Panic] {
            let mut session = Session::default();
            session.grant(NOW);
            session.set_yolo(true, NOW);
            session.end(why);
            assert!(!session.yolo(NOW), "{why:?}");
            // The next grant starts with confirmations on.
            session.grant(NOW + 1);
            assert!(!session.yolo(NOW + 1), "{why:?}");
        }
        let mut session = Session::default();
        session.grant(NOW);
        session.set_yolo(true, NOW);
        assert!(session.expire(NOW + SESSION_MS));
        assert!(!session.yolo(NOW + SESSION_MS));
        // Panic with no grant still turns yolo off.
        session.set_yolo(true, NOW);
        assert!(!session.end(End::Panic));
        assert!(!session.yolo(NOW));
    }

    const OWN: u32 = 4242;

    fn app(pid: u32, id: &str) -> AppIdentity {
        AppIdentity {
            pid,
            id: Some(id.into()),
            name: id.into(),
        }
    }

    #[test]
    fn a_blocked_app_is_blocked_even_when_launched() {
        // `launch --app keepassxc` could adopt the user's running password
        // manager; being "launched" never opens a blocked app.
        let session = Session::default();
        let keepass = app(42, "keepassxc");
        assert_eq!(
            access(&session, NOW, &keepass, OWN),
            Access::Blocked("KeePassXC")
        );
    }

    #[test]
    fn a_launch_record_never_replaces_a_live_grant() {
        let launched = [42];
        let parent = |pid| (pid == 43).then_some(42);
        for pid in [42, 43] {
            let target = app(pid, "chrome");
            assert!(crate::screen::is_launched(pid, &launched, parent));
            let check = |session: &Session, now| access(session, now, &target, OWN);
            let mut session = Session::default();
            assert_eq!(check(&session, NOW), Access::NotGranted);
            session.grant(NOW);
            assert_eq!(
                check(&session, NOW),
                Access::Desktop {
                    epoch: session.epoch()
                }
            );
            session.end(End::Stopped);
            assert_eq!(check(&session, NOW), Access::NotGranted);
            session.grant(NOW);
            assert_eq!(check(&session, NOW + SESSION_MS), Access::NotGranted);
            assert_eq!(check(&Session::default(), NOW), Access::NotGranted);
        }
    }

    #[test]
    fn stop_revokes_input_even_if_the_launched_process_is_still_running() {
        let mut session = Session::default();
        let request = Request::Authorize {
            app: app(42, "chrome"),
            risk: None,
        };
        session.grant(NOW);
        assert_eq!(
            answer(&session, NOW, OWN, &request),
            Answer::Allow {
                epoch: session.epoch()
            }
        );
        session.end(End::Stopped);
        assert_eq!(answer(&session, NOW, OWN, &request), Answer::AskGrant);
        assert_eq!(
            answer(&Session::default(), NOW, OWN, &request),
            Answer::AskGrant
        );
    }

    #[test]
    fn restarting_does_not_revalidate_an_old_input_when_control_is_granted_again() {
        let mut previous = Session::default();
        previous.grant(NOW);
        let epoch = previous.epoch();
        let mut restarted = Session::default();
        assert!(!restarted.holds(epoch, NOW));
        restarted.grant(NOW);
        assert!(!restarted.holds(epoch, NOW));
        assert!(restarted.holds(restarted.epoch(), NOW));
    }

    #[test]
    fn the_users_apps_need_a_grant() {
        let session = Session::default();
        assert_eq!(
            access(&session, NOW, &app(7, "firefox"), OWN),
            Access::NotGranted
        );
    }

    #[test]
    fn the_users_apps_are_reachable_under_a_grant_with_its_epoch() {
        let mut session = Session::default();
        let initial = session.epoch();
        session.grant(NOW);
        session.end(End::Stopped);
        session.grant(NOW);
        assert_eq!(
            access(&session, NOW, &app(7, "firefox"), OWN),
            Access::Desktop {
                epoch: initial.wrapping_add(1)
            }
        );
    }

    #[test]
    fn a_grant_never_reaches_a_blocked_app() {
        let mut session = Session::default();
        session.grant(NOW);
        let blocked = access(&session, NOW, &app(7, "keepassxc"), OWN);
        assert_eq!(blocked, Access::Blocked("KeePassXC"));
        let me = access(&session, NOW, &app(OWN, "anything"), OWN);
        assert!(matches!(me, Access::Blocked(_)));
        let unknown = AppIdentity {
            pid: 0,
            id: None,
            name: String::new(),
        };
        assert_eq!(
            access(&session, NOW, &unknown, OWN),
            Access::Blocked(crate::screen_blocklist::UNIDENTIFIED)
        );
    }

    #[test]
    fn an_expired_or_stopped_grant_needs_a_new_one() {
        let mut session = Session::default();
        session.grant(NOW);
        let firefox = app(7, "firefox");
        assert_eq!(
            access(&session, NOW + SESSION_MS, &firefox, OWN),
            Access::NotGranted
        );
        session.end(End::Panic);
        assert_eq!(access(&session, NOW, &firefox, OWN), Access::NotGranted);
    }

    #[test]
    fn input_holds_only_under_the_grant_it_came_from() {
        let mut session = Session::default();
        let initial = session.epoch();
        assert!(!session.holds(initial, NOW));
        session.grant(NOW);
        assert!(session.holds(initial, NOW));
        assert!(!session.holds(initial, NOW + SESSION_MS));
        session.end(End::Stopped);
        assert!(!session.holds(initial, NOW));
        session.grant(NOW);
        assert!(
            !session.holds(initial, NOW),
            "a stopped grant's input never resumes under the next one"
        );
        assert!(session.holds(initial.wrapping_add(1), NOW));
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    const MONO: u64 = 5_000;
    const WALL: u64 = 1_700_000_000_000;

    #[test]
    fn session_time_follows_the_monotonic_clock_while_both_agree() {
        let clock = Clock::new(MONO, WALL);
        assert_eq!(clock.now(MONO, WALL), 0);
        assert_eq!(clock.now(MONO + 1_000, WALL + 1_000), 1_000);
        assert_eq!(clock.now(MONO + 1_500, WALL + 1_400), 1_500);
    }

    /// macOS and Linux monotonic clocks stop while the computer sleeps;
    /// the wall clock doesn't, so a grant given before closing the lid is
    /// over the next morning.
    #[test]
    fn time_asleep_counts_against_the_grant() {
        let clock = Clock::new(MONO, WALL);
        let mut session = Session::default();
        session.grant(clock.now(MONO, WALL));
        let night = 8 * 60 * 60 * 1000;
        let now = clock.now(MONO + 1_000, WALL + night);
        assert!(!session.is_active(now));
        assert!(session.expire(now));
    }

    #[test]
    fn a_wall_clock_set_back_ends_the_grant_and_yolo() {
        let clock = Clock::new(MONO, WALL);
        let mut session = Session::default();
        session.grant(clock.now(MONO, WALL));
        session.set_yolo(true, clock.now(MONO, WALL));
        let now = clock.now(MONO + 1_000, WALL - 24 * 60 * 60 * 1000);
        assert!(!session.is_active(now));
        assert!(!session.yolo(now));
        // Session time never runs backwards, and a new grant works as usual.
        let later = clock.now(MONO + 2_000, WALL - 24 * 60 * 60 * 1000 + 1_000);
        assert!(later > now);
        session.grant(later);
        assert!(session.is_active(clock.now(MONO + 3_000, WALL - 24 * 60 * 60 * 1000 + 2_000)));
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use crate::screen_risk::{Risk, Role};
    use serde_json::json;

    const NOW: u64 = 1_700_000_000_000;
    const OWN: u32 = 4242;

    fn authorize(id: &str, risk: Option<Risk>) -> Request {
        Request::Authorize {
            app: AppIdentity {
                pid: 7,
                id: Some(id.into()),
                name: id.into(),
            },
            risk,
        }
    }

    fn send() -> Risk {
        Risk::Press {
            role: Role::Button,
            label: "Send".into(),
        }
    }

    fn refused(answer: Answer) -> &'static str {
        match answer {
            Answer::Refuse { kind, .. } => kind,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn requests_read_from_the_cli_json() {
        let line = json!({"op": "authorize", "app": {"pid": 7, "id": "firefox", "name": "Firefox"},
            "risk": {"kind": "press", "role": "button", "label": "Send"}});
        let request: Request = serde_json::from_value(line).unwrap();
        assert_eq!(
            request,
            Request::Authorize {
                app: AppIdentity {
                    pid: 7,
                    id: Some("firefox".into()),
                    name: "Firefox".into()
                },
                risk: Some(send()),
            }
        );
        let holds: Request = serde_json::from_value(json!({"op": "holds", "epoch": 3})).unwrap();
        assert_eq!(holds, Request::Holds { epoch: 3 });
        let unreadable: Request = serde_json::from_value(
            json!({"op": "authorize", "app": {"pid": 7}, "risk": {"kind": "unreadable"}}),
        )
        .unwrap();
        assert!(matches!(
            unreadable,
            Request::Authorize {
                risk: Some(Risk::Unreadable),
                ..
            }
        ));
    }

    #[test]
    fn without_a_grant_the_app_asks_the_user_first() {
        let session = Session::default();
        assert_eq!(
            answer(&session, NOW, OWN, &authorize("firefox", None)),
            Answer::AskGrant
        );
        // Unanswered, it is no grant.
        assert_eq!(reply(&Answer::AskGrant)["error"]["kind"], "not_granted");
    }

    #[test]
    fn a_blocked_app_is_refused_without_asking() {
        let session = Session::default();
        assert_eq!(
            refused(answer(&session, NOW, OWN, &authorize("keepassxc", None))),
            "blocked"
        );
    }

    #[test]
    fn a_blocked_app_is_refused_and_named() {
        let mut session = Session::default();
        session.grant(NOW);
        let a = answer(&session, NOW, OWN, &authorize("keepassxc", None));
        assert!(
            matches!(&a, Answer::Refuse { kind: "blocked", message } if message.contains("KeePassXC")),
            "{a:?}"
        );
    }

    #[test]
    fn granted_input_is_allowed_with_its_epoch() {
        let mut session = Session::default();
        session.grant(NOW);
        assert_eq!(
            answer(&session, NOW, OWN, &authorize("firefox", None)),
            Answer::Allow {
                epoch: session.epoch()
            }
        );
    }

    #[test]
    fn risky_input_needs_a_confirmation_unless_yolo_is_on() {
        let mut session = Session::default();
        session.grant(NOW);
        assert_eq!(
            answer(&session, NOW, OWN, &authorize("firefox", Some(send()))),
            Answer::Confirm {
                epoch: session.epoch(),
                risk: send()
            }
        );
        session.set_yolo(true, NOW);
        assert_eq!(
            answer(&session, NOW, OWN, &authorize("firefox", Some(send()))),
            Answer::Allow {
                epoch: session.epoch()
            }
        );
        // Yolo never opens a blocked app or skips the grant.
        assert_eq!(
            refused(answer(
                &session,
                NOW,
                OWN,
                &authorize("keepassxc", Some(send()))
            )),
            "blocked"
        );
        session.end(End::Stopped);
        assert_eq!(
            answer(&session, NOW, OWN, &authorize("firefox", None)),
            Answer::AskGrant
        );
    }

    #[test]
    fn input_under_way_holds_only_under_its_grant() {
        let mut session = Session::default();
        let initial = session.epoch();
        session.grant(NOW);
        assert_eq!(
            answer(&session, NOW, OWN, &Request::Holds { epoch: initial }),
            Answer::Allow { epoch: initial }
        );
        session.end(End::Panic);
        assert_eq!(
            refused(answer(
                &session,
                NOW,
                OWN,
                &Request::Holds { epoch: initial }
            )),
            "stopped"
        );
    }

    #[test]
    fn replies_are_the_screen_json_shape() {
        assert_eq!(
            reply(&Answer::Allow { epoch: 2 }),
            json!({"ok": {"epoch": 2}})
        );
        let unconfirmed = reply(&Answer::Confirm {
            epoch: 2,
            risk: send(),
        });
        assert_eq!(unconfirmed["error"]["kind"], "declined");
        assert_eq!(
            reply(&Answer::Refuse {
                kind: "blocked",
                message: "no".into()
            }),
            json!({"error": {"kind": "blocked", "message": "no"}})
        );
    }
}

#[cfg(test)]
mod type_tests {
    use super::*;

    #[test]
    fn typing_is_cut_into_short_pieces_ending_at_each_newline() {
        assert_eq!(type_pieces("hi"), ["hi"]);
        assert_eq!(type_pieces("one\ntwo\n"), ["one\n", "two\n"]);
        let long = "a".repeat(TYPE_PIECE * 2 + 3);
        let pieces = type_pieces(&long);
        assert_eq!(
            pieces.iter().map(|p| p.chars().count()).collect::<Vec<_>>(),
            [TYPE_PIECE, TYPE_PIECE, 3]
        );
        assert_eq!(pieces.concat(), long);
    }

    /// Linux sends a carriage return as Return, so it ends a piece too.
    #[test]
    fn a_carriage_return_ends_a_piece() {
        assert_eq!(type_pieces("one\rtwo"), ["one\r", "two"]);
        assert_eq!(type_pieces("a\r\nb"), ["a\r", "\n", "b"]);
    }

    #[test]
    fn a_tab_ends_a_piece() {
        // Tab can move the focus to a button the next space presses.
        assert_eq!(type_pieces("a\t b"), ["a\t", " b"]);
    }

    #[test]
    fn pieces_never_split_a_character_and_keep_every_one() {
        let text = "ñandú 🦀 ".repeat(5);
        assert_eq!(type_pieces(&text).concat(), text);
        assert!(type_pieces("").is_empty());
    }
}

/// Whole minutes left until `ends_at` at `now_ms`, as the pill shows them:
/// rounded up, so the last seconds read 1 and an end already past reads 0.
pub fn minutes_left(ends_at: u64, now_ms: u64) -> u64 {
    ends_at.saturating_sub(now_ms).div_ceil(60_000)
}

#[cfg(test)]
mod minutes_tests {
    use super::*;

    #[test]
    fn minutes_left_round_up_and_stop_at_zero() {
        assert_eq!(minutes_left(SESSION_MS, 0), 30);
        assert_eq!(minutes_left(SESSION_MS, 1), 30);
        assert_eq!(minutes_left(60_000, 59_999), 1);
        assert_eq!(minutes_left(60_000, 60_000), 0);
        assert_eq!(minutes_left(60_000, 90_000), 0);
    }
}
