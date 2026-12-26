//! Estado exclusivamente visual y temporizadores vivos de una sesión.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;

use super::BubbleText;

/// What the view tracks beside the transcript: when running things started
/// (live timers), the prompt Pi has not picked up yet, picker and dialog
/// highlights. Reset with the conversation.
#[derive(Default)]
pub(in crate::features::session) struct Live {
    pub(super) turn: Option<Instant>,
    /// Tool and shell items by transcript index.
    pub(super) tools: HashMap<usize, Span>,
    /// Thinking blocks by (item, block).
    pub(super) thinking: HashMap<(usize, usize), Span>,
    /// Spans in `tools` and `thinking` still running (their labels show tenths).
    pub(super) open_spans: usize,
    pub(in crate::features::session) pending: Option<Pending>,
    /// Generation of the pending record: each [`Pending`] takes the next
    /// value when installed, so a completion settles only the record it
    /// owns, never a later send's.
    pub(super) pending_seq: u64,
    /// Live skill invocations the app confirmed against the command it sent,
    /// by transcript index. Only these collapse; see [`ConfirmedSkill`].
    pub(in crate::features::session) skills: HashMap<usize, ConfirmedSkill>,
    /// Keyboard highlight of the front dialog, by dialog id.
    pub(super) dialog_cursor: Option<(String, usize)>,
    pub(in crate::features::session) model_picker: bool,
    /// Whether the composer's profile switch is open.
    pub(in crate::features::session) profile_picker: bool,
    pub(in crate::features::session) history_picker: bool,
    pub(in crate::features::session) history_cursor: usize,
    pub(in crate::features::session) history_scroll: ScrollHandle,
    pub(super) permission_picker: bool,
    pub(super) review_picker: bool,
    pub(super) model_cursor: usize,
    pub(super) model_query: String,
    pub(super) model_scroll: ScrollHandle,
    /// The `/` menu's keyboard highlight, for the composer text it was moved
    /// on (other text starts at the top), its scroll, and the text Esc
    /// dismissed it for.
    pub(super) slash_cursor: usize,
    pub(super) slash_query: String,
    pub(super) slash_scroll: ScrollHandle,
    pub(super) slash_dismissed: Option<String>,
    /// The menu a right-click on a link in an answer opened.
    pub(in crate::features::session) link_menu: Option<super::links::LinkMenu>,
    /// Whether the composer's reasoning effort popover is open.
    pub(in crate::features::session) effort_picker: bool,
    /// Where the effort knob springs from (0..=1 along the slider), when the
    /// level last changed, and a counter that restarts its animation on
    /// every change.
    pub(super) effort_from: f32,
    pub(super) effort_moved_at: Option<Instant>,
    pub(super) effort_moves: u64,
    /// Re-renders running timers while something is live.
    pub(super) ticker: Option<Task<()>>,
    /// The ticker's loop is still going (it also ends by itself once idle).
    pub(super) ticking: bool,
    /// Ticks so far, and the timer text they last painted.
    pub(super) ticks: u64,
    pub(super) stamp: Option<LabelStamp>,
    /// A click on the rail (or the jump-down button) gliding the list.
    pub(super) glide: Option<super::rail::Glide>,
    /// The rail's last `(offset, thumb top)`, so the thumb only moves the
    /// way the pane did.
    pub(super) rail_thumb: Option<(f32, f32)>,
    /// The content height the rail is scaled to while a turn runs.
    pub(super) rail_content: Option<f32>,
    /// Scrolled just now: the rail shows its thumb.
    pub(super) rail_scrolling: bool,
    /// Hides the thumb a moment after the last scroll.
    pub(super) rail_hide: Option<Task<()>>,
    /// The thumb is being dragged.
    pub(super) rail_drag: Option<super::rail::RailDrag>,
    /// The rail mark under the mouse, by its position among your messages.
    pub(super) rail_hover: Option<usize>,
    /// When each answer finished streaming: its petal line and dot draw
    /// back and fade out over `ANSWER_FADE` from then (dropped once faded).
    pub(in crate::features::session) answer_done: HashMap<usize, Instant>,
    /// The run of steps the turn is working on, whose line says what goes on.
    pub(in crate::features::session) relay: Option<Relay>,
    /// When the turn (or prompt in flight) a stop was asked for began: the
    /// activity line reads "stopping…" while that turn lasts.
    pub(in crate::features::session) stopping: Option<Instant>,
    /// When Esc last closed something (a panel, a dialog, a surface), so a
    /// quick run of Esc presses closing things doesn't go on to stop the turn.
    pub(in crate::features::session) escape_closed: Option<Instant>,
    /// A first Ctrl+C on the idle agent, waiting for the second that closes
    /// the pane (as at a terminal's idle prompt).
    pub(in crate::features::session) double_interrupt:
        gentle_core::double_interrupt::DoubleInterrupt,
    /// Ctrl+C went down and hasn't come up: a key repeat, never a second press.
    pub(in crate::features::session) interrupt_held: bool,
    /// A first Esc while a turn or `!command` runs, waiting for the second
    /// that stops it.
    pub(in crate::features::session) escape_stop: gentle_core::double_interrupt::DoubleInterrupt,
    /// Esc went down and hasn't come up: a key repeat, never a second press.
    pub(in crate::features::session) escape_down: bool,
    /// Counts the close and stop hints shown, so each one runs its own fade.
    pub(in crate::features::session) close_hints: u64,
}

/// The live line of the run being worked on.
pub(in crate::features::session) struct Relay {
    /// The run's first item: where the line shows.
    pub(in crate::features::session) start: usize,
    pub(in crate::features::session) title: SharedString,
    /// The title this one replaced, and when: the change plays from then.
    /// None for a line's first title and with reduced motion.
    pub(in crate::features::session) before: Option<(SharedString, Instant)>,
}

/// How often live timers are re-checked.
pub(super) const TICK: Duration = Duration::from_millis(200);

/// What the live timer labels read: a repaint is due only when it changes.
/// `fine` is set while a tenths-of-a-second label (running tool or
/// thinking block) shows, and changes every tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LabelStamp {
    fine: Option<u64>,
    turn_secs: Option<u64>,
    pending_secs: Option<u64>,
}

pub(super) fn label_stamp(
    fine_tick: Option<u64>,
    turn: Option<Duration>,
    pending: Option<Duration>,
) -> LabelStamp {
    LabelStamp {
        fine: fine_tick,
        turn_secs: turn.map(|d| d.as_secs()),
        pending_secs: pending.map(|d| d.as_secs()),
    }
}

/// Whether live timers need ticking: a turn, a `!command` or a prompt in flight.
pub(super) fn ticker_needed(running: bool, shells: bool, pending: bool) -> bool {
    running || shells || pending
}

#[derive(Clone, Copy)]
pub(super) struct Span {
    start: Instant,
    pub(super) took: Option<Duration>,
}

impl Span {
    pub(super) fn elapsed(&self) -> Duration {
        self.took.unwrap_or_else(|| self.start.elapsed())
    }
}

/// A user message confirmed as the live echo of a skill command the app sent.
/// It is keyed by transcript index but only ever used for an item whose text
/// is still `echo` (see [`Live::confirmed`]), so a different message at that
/// index never renders or copies as the skill row.
pub(in crate::features::session) struct ConfirmedSkill {
    /// The user item's text when it was confirmed.
    pub(in crate::features::session) echo: String,
    /// The pending text as sent (`/skill:name args`, with any `Attached files:`
    /// block): the one source for weighing, re-confirming and copying.
    pub(in crate::features::session) original: String,
    /// The echo as its bubble shows it, with the skill row.
    pub(in crate::features::session) bubble: BubbleText,
}

/// A prompt the app sent and expects a reply to, shown right away until Pi's
/// own events arrive. A queued follow-up sent while a turn runs is pending
/// too; `idle` says whether it was sent with no turn running, which is the
/// only case a skill echo can be confirmed for.
pub(in crate::features::session) struct Pending {
    /// Generation from `Live::pending_seq` when installed.
    pub(in crate::features::session) id: u64,
    pub(in crate::features::session) text: String,
    /// `text` as its bubble shows it, made when it first shows.
    pub(super) bubble: OnceCell<BubbleText>,
    /// The attachments it carries, shown until Pi echoes them.
    pub(super) images: Vec<Arc<Image>>,
    /// Transcript length when it was sent: Pi's user message lands here.
    pub(super) base: usize,
    /// Nothing was in flight when it was sent: only then can its echo be
    /// told apart as a skill invocation.
    pub(in crate::features::session) idle: bool,
    pub(super) since: Instant,
    /// Pi answered the `prompt` request.
    pub(super) acked: Option<Instant>,
    /// Pi reported the agent running.
    pub(super) started: bool,
}

impl Live {
    pub(in crate::features::session) fn expect_reply(
        &mut self,
        text: &str,
        images: Vec<Arc<Image>>,
        base: usize,
        idle: bool,
    ) -> u64 {
        self.pending_seq = self.pending_seq.wrapping_add(1);
        let id = self.pending_seq;
        self.pending = Some(Pending {
            id,
            text: text.trim().to_string(),
            bubble: OnceCell::new(),
            images,
            base,
            idle,
            since: Instant::now(),
            acked: None,
            started: false,
        });
        id
    }

    /// The confirmation for item `ix`, if it still holds the confirmed echo.
    pub(in crate::features::session) fn confirmed(
        &self,
        ix: usize,
        item: &gentle_core::transcript::Item,
    ) -> Option<&ConfirmedSkill> {
        let gentle_core::transcript::Item::User { text, .. } = item else {
            return None;
        };
        self.skills.get(&ix).filter(|skill| skill.echo == *text)
    }

    /// `owned` is the pending generation the answering send installed
    /// ([`Self::expect_reply`]'s return; a steer resend carries its plain
    /// send's). Only that record is acknowledged: a later send's record,
    /// installed while this answer was in flight, is untouched, and a send
    /// that owns no record (`None`) settles nothing.
    pub(in crate::features::session) fn reply_acknowledged(&mut self, owned: Option<u64>) {
        if let Some(pending) = self.pending.as_mut().filter(|p| owned == Some(p.id)) {
            pending.acked.get_or_insert_with(Instant::now);
        }
    }

    /// The failure counterpart of [`Self::reply_acknowledged`]: only the
    /// owned record is cleared.
    pub(in crate::features::session) fn reply_failed(&mut self, owned: Option<u64>) {
        if self.pending.as_ref().is_some_and(|p| owned == Some(p.id)) {
            self.pending = None;
        }
    }
}

/// Rate-limit usage an extension reported (`51% used (seven_day)`).
pub(in crate::features::session) struct RateLimit {
    pub(in crate::features::session) percent: u32,
    pub(in crate::features::session) text: String,
}

/// Open or close `key`'s span; returns the change in open spans.
pub(super) fn track<K: Eq + Hash>(
    map: &mut HashMap<K, Span>,
    key: K,
    live: bool,
    now: Instant,
) -> isize {
    match map.get_mut(&key) {
        Some(span) if live && span.took.is_some() => {
            *span = Span {
                start: now,
                took: None,
            };
            1
        }
        Some(span) if !live && span.took.is_none() => {
            span.took = Some(now - span.start);
            -1
        }
        Some(_) => 0,
        None if live => {
            map.insert(
                key,
                Span {
                    start: now,
                    took: None,
                },
            );
            1
        }
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use super::{Live, label_stamp, ticker_needed, track};

    /// A completion settles only the pending record it owns: the steer
    /// resend of an earlier plain send (which owns that send's record)
    /// must not clear or acknowledge a later send's record installed while
    /// the steer was in flight, and a completion owning no record settles
    /// nothing. The owner's own failure still clears, its own success
    /// still acknowledges.
    #[test]
    fn a_completion_settles_only_the_pending_record_it_owns() {
        let mut live = Live::default();
        let first = live.expect_reply("first", Vec::new(), 0, true);
        // A later plain send installs its record before the first send's
        // steer response arrives.
        let second = live.expect_reply("second", Vec::new(), 0, true);
        assert_ne!(first, second, "each send owns a distinct record");

        live.reply_failed(Some(first));
        let pending = live.pending.as_ref().expect("later record intact");
        assert_eq!(pending.text, "second");
        assert!(pending.acked.is_none(), "not settled by the first send");

        live.reply_acknowledged(Some(first));
        let pending = live.pending.as_ref().expect("later record intact");
        assert!(
            pending.acked.is_none(),
            "not acknowledged by the first send"
        );

        // A steered send owns no record: its answer settles nothing.
        live.reply_failed(None);
        assert!(live.pending.is_some(), "later record survives a non-owner");
        live.reply_acknowledged(None);
        assert!(
            live.pending
                .as_ref()
                .expect("later record intact")
                .acked
                .is_none(),
            "a non-owner acknowledges nothing"
        );

        // The owner's own success acknowledges only its record.
        live.reply_acknowledged(Some(second));
        assert!(
            live.pending
                .as_ref()
                .expect("later record intact")
                .acked
                .is_some(),
            "its own answer acknowledges it"
        );

        // The owner's own failure clears only its record.
        let third = live.expect_reply("third", Vec::new(), 0, true);
        live.reply_failed(Some(second));
        assert_eq!(
            live.pending.as_ref().expect("third record intact").text,
            "third"
        );
        live.reply_failed(Some(third));
        assert!(live.pending.is_none(), "its own failure clears it");
    }

    #[test]
    fn timers_stop_once_nothing_is_live() {
        assert!(!ticker_needed(false, false, false));
        assert!(ticker_needed(true, false, false));
        assert!(ticker_needed(false, true, false));
        assert!(ticker_needed(false, false, true));
    }

    #[test]
    fn timer_repaints_only_when_labels_change() {
        let at = |ms| Some(Duration::from_millis(ms));
        assert_eq!(
            label_stamp(None, at(1_100), None),
            label_stamp(None, at(1_900), None)
        );
        assert_ne!(
            label_stamp(None, at(1_900), None),
            label_stamp(None, at(2_100), None)
        );
        assert_ne!(
            label_stamp(None, None, at(900)),
            label_stamp(None, None, at(1_000))
        );
        assert_ne!(
            label_stamp(Some(1), at(1_100), None),
            label_stamp(Some(2), at(1_300), None)
        );
    }

    #[test]
    fn live_spans_open_close_and_restart_without_double_counting() {
        let now = Instant::now();
        let mut spans = HashMap::new();

        assert_eq!(track(&mut spans, 7, true, now), 1);
        assert_eq!(track(&mut spans, 7, true, now), 0);
        assert_eq!(
            track(&mut spans, 7, false, now + Duration::from_millis(40)),
            -1
        );
        assert_eq!(
            track(&mut spans, 7, false, now + Duration::from_millis(50)),
            0
        );
        let restarted = now + Duration::from_millis(60);
        assert_eq!(track(&mut spans, 7, true, restarted), 1);
        assert_eq!(spans[&7].start, restarted);
        assert_eq!(spans[&7].took, None);
    }
}
