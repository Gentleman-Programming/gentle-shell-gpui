//! The Command center: the window's first screen, drawn in the place of the
//! shown tab. A field to talk to a new session or to any of the open ones,
//! the numbered list of the sessions that need the user, and what the chosen
//! one is at, with its question to answer from here.
//!
//! The workspace owns when it shows, the sessions it lists
//! ([`CommandCenter::sync`]) and what opens from it
//! (`workspace/command_center.rs`). Showing, choosing and reading start and
//! ask nothing: only sending does.

mod map;
mod view;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gentle_core::command_center::{ForYou, OWN_WORDS, SessionEntry, SessionState};
use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use pi_rpc::UiAnswer;

use crate::features::remote::{self, MachineState};
use crate::features::session::SessionView;
use crate::features::session::command_center::{NotTaken, QuestionKind, SessionQuestion, Taken};
use crate::features::workspace::SessionKey;
use crate::shared::language;
use map::Map;

pub use view::needs_you_text;

/// How long it says that something was sent.
const SENT_SHOWS: Duration = Duration::from_secs(6);

/// How often it counts again how long the questions wait.
const COUNTS_EVERY: Duration = Duration::from_secs(60);

/// What it asks of the window.
pub enum CommandCenterEvent {
    /// Send this to a new session of the shown workspace, which answers with
    /// [`CommandCenter::sent_to_new`] or [`CommandCenter::not_started`].
    NewSession(String),
    /// Show a session in its tab.
    Open(SessionKey),
    /// Give a session with no tab open its own, behind this screen, and this
    /// message, which [`CommandCenter::send_opened`] sends.
    OpenBehind(SessionKey, String),
}

pub struct CommandCenter {
    /// Every session the app knows, as last listed.
    sessions: Vec<SessionEntry<SessionKey>>,
    /// The agents of those whose tab is built. Weak: a closed tab's agent
    /// must stop.
    agents: HashMap<SessionKey, WeakEntity<SessionView>>,
    /// The workspace a new session opens in; none while there is no
    /// workspace.
    workspace: Option<String>,
    for_you: ForYou<SessionKey>,
    /// The session being read, which is also the one talked to; none is a
    /// new session, with the list in the panel.
    chosen: Option<Chosen>,
    /// What is being written to each one (`None`: a new session).
    messages: Vec<(Option<Talk>, Field)>,
    /// What is being answered to each question.
    answers: Vec<Draft>,
    /// The name of each one written to, kept for when its session closes.
    titles: HashMap<Talk, String>,
    /// One for each session at most.
    own_words: Vec<OwnWords>,
    /// A first message, while the user chooses the folder it goes to.
    first: Option<String>,
    /// The messages taken by sessions whose agent isn't up yet.
    on_the_way: Vec<OnTheWay>,
    /// What came of the last message, under the field.
    sent: Option<Note>,
    /// What came of the last answer: under the field, or under the answers
    /// when it wasn't taken.
    answered: Option<Note>,
    /// Takes away what says that something was sent.
    fading: Option<Task<()>>,
    /// Draws again how long the questions wait.
    counting: Option<Task<()>>,
    /// What the chosen session said, as Markdown.
    said: Option<Said>,
    /// Whether all of it shows, not only its first lines.
    all_said: bool,
    /// The lists of news whose every session shows, not only the first ones.
    all_news: Vec<SessionState>,
    panel_focus: FocusHandle,
    /// The field that had the keyboard when it last was here, or the panel.
    had_keyboard: Option<FocusHandle>,
    /// The key or the click under way, until something is sent with it.
    press: Option<Press>,
    /// What was read on the last frame.
    drawn: OnScreen,
    /// The screen's measured size, px at 100 %.
    size: Rc<Cell<Size<f32>>>,
    map: Map,
    /// The scroll of the only column, when there is no room for two.
    page: ScrollHandle,
    /// Where the map was in that column on the last frame, until the user
    /// goes to another session.
    map_at: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// A conversation to write to: the one the session `key` showed when it was
/// chosen ([`SessionView::conversation_shown`]; 0, a tab's first one, when
/// its tab isn't built). What is written for it goes to no other.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Talk {
    key: SessionKey,
    conversation: u64,
}

/// Where a conversation written to is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Here,
    /// Its tab shows another one.
    Moved,
    /// Its machine is out of reach.
    Away,
    Closed,
}

/// The conversation and the question being read.
type OnScreen = (Option<Talk>, Option<String>);

/// A key or a mouse button that went down, once: neither a key that repeats
/// nor the second click of a double one is another press.
struct Press {
    /// What was on screen then: the press answers nothing else.
    on: OnScreen,
    /// The key; none for the mouse.
    key: Option<String>,
}

struct Chosen {
    talk: Talk,
    /// The question being read: another one takes its place only when the
    /// user asks for it.
    reading: Option<SessionQuestion>,
}

struct Said {
    talk: Talk,
    text: String,
    drawn: Entity<TextViewState>,
}

struct Field {
    input: Entity<TextareaState>,
    _submit: Subscription,
}

struct Draft {
    talk: Talk,
    question: SessionQuestion,
    field: Field,
}

/// Words for a list that offers to type something: that option is chosen,
/// and they answer the question it asks next.
struct OwnWords {
    talk: Talk,
    /// The list, already answered.
    list: SessionQuestion,
    text: String,
    /// Its run was seen going on: once it ends, that question won't come.
    ran: bool,
    /// The sessions behind it when the list was answered: the next one to
    /// open is one of them.
    behind: Vec<SessionKey>,
    _agent: Subscription,
}

/// A message that waits for the agent of its session. Until it has it, it is
/// the user's: it goes back to its field when it can't arrive.
struct OnTheWay {
    /// Whose field it was written in.
    from: Option<Talk>,
    key: SessionKey,
    text: String,
    agent: WeakEntity<SessionView>,
    _agent: Subscription,
}

/// Something to say about what was just sent.
struct Note {
    text: String,
    refused: bool,
    /// The session it went to, to open it.
    open: Option<SessionKey>,
    /// The session whose question the message didn't answer, if it has one.
    to: Option<SessionKey>,
}

impl Note {
    fn said(text: String) -> Self {
        Self {
            text,
            refused: false,
            open: None,
            to: None,
        }
    }

    fn refused(text: String) -> Self {
        Self {
            text,
            refused: true,
            open: None,
            to: None,
        }
    }
}

/// The question being read, against what its session asks now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// Nothing is asked, or it is what is being read.
    Current,
    /// The words written for it are on their way.
    Passing,
    /// What is being read waits for no answer any more.
    Gone,
    /// It asks something the user hasn't gone to yet.
    New,
}

impl EventEmitter<CommandCenterEvent> for CommandCenter {}

impl CommandCenter {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            sessions: Vec::new(),
            agents: HashMap::new(),
            workspace: None,
            for_you: ForYou::default(),
            chosen: None,
            messages: Vec::new(),
            answers: Vec::new(),
            titles: HashMap::new(),
            own_words: Vec::new(),
            first: None,
            on_the_way: Vec::new(),
            sent: None,
            answered: None,
            fading: None,
            counting: None,
            said: None,
            all_said: false,
            all_news: Vec::new(),
            panel_focus: cx.focus_handle(),
            had_keyboard: None,
            press: None,
            drawn: (None, None),
            size: Rc::default(),
            map: Map::new(window, cx),
            page: ScrollHandle::new(),
            map_at: Rc::default(),
        }
    }

    /// Take the open `sessions`, the `agents` of those with a built tab, and
    /// the `workspace` a new one opens in. The choice and the drafts stay.
    pub fn sync(
        &mut self,
        sessions: Vec<SessionEntry<SessionKey>>,
        agents: HashMap<SessionKey, WeakEntity<SessionView>>,
        workspace: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.sessions = sessions;
        self.agents = agents;
        self.workspace = workspace;
        self.follow_opened(cx);
        let put_off = self.for_you.put_off().map(|key| self.talk(key, cx));
        let closed: Vec<_> = put_off
            .filter(|talk| self.place(talk, cx) == Place::Closed)
            .collect();
        for talk in closed {
            self.for_you.forget(&talk.key);
        }
        self.for_you.update(&self.sessions);
        self.follow_tab(cx);
        for talk in self.talks() {
            self.name(&talk, cx);
        }
        let mut own_words = std::mem::take(&mut self.own_words);
        own_words.retain(|words| self.place(&words.talk, cx) == Place::Here);
        self.own_words = own_words;
    }

    /// The conversations chosen or written to.
    fn talks(&self) -> Vec<Talk> {
        let chosen = self.chosen.iter().map(|chosen| &chosen.talk);
        let messages = self.messages.iter().filter_map(|(talk, _)| talk.as_ref());
        let answers = self.answers.iter().map(|draft| &draft.talk);
        let mut talks: Vec<Talk> = Vec::new();
        for talk in chosen.chain(messages).chain(answers) {
            if !talks.contains(talk) {
                talks.push(talk.clone());
            }
        }
        talks
    }

    /// Keep the name `talk` goes by, while it is there to have one.
    fn name(&mut self, talk: &Talk, cx: &App) {
        if self.place(talk, cx) == Place::Here
            && let Some(title) = self.entry(&talk.key).map(|entry| entry.title.clone())
        {
            self.titles.insert(talk.clone(), title);
        }
    }

    fn title(&self, talk: &Talk) -> String {
        self.titles.get(talk).cloned().unwrap_or_default()
    }

    /// The conversation the session `key` shows.
    fn talk(&self, key: &SessionKey, cx: &App) -> Talk {
        let agent = self.agent(key);
        Talk {
            key: key.clone(),
            conversation: agent.map_or(0, |agent| agent.read(cx).conversation_shown()),
        }
    }

    fn place(&self, talk: &Talk, cx: &App) -> Place {
        if self.entry(&talk.key).is_some() {
            return match self.talk(&talk.key, cx) == *talk {
                true => Place::Here,
                false => Place::Moved,
            };
        }
        // Out of reach, a machine lists nothing.
        if let SessionKey::Detached { machine, .. } = &talk.key
            && let Some(state) = remote::get(cx)
        {
            let mut machines = state.machines().iter();
            let machine = machines.find(|found| found.saved.fingerprint == *machine);
            if machine.is_some_and(|machine| machine.state != MachineState::Connected) {
                return Place::Away;
            }
        }
        Place::Closed
    }

    /// Whether something is written for `talk`, in its field or to answer it.
    fn written(&self, talk: &Talk, cx: &App) -> bool {
        self.wrote_answer(talk, cx)
            || self
                .messages
                .iter()
                .any(|(to, field)| to.as_ref() == Some(talk) && !blank(field, cx))
    }

    fn wrote_answer(&self, talk: &Talk, cx: &App) -> bool {
        let mut drafts = self.answers.iter();
        drafts.any(|draft| draft.talk == *talk && !blank(&draft.field, cx))
    }

    /// What is written for conversations no session shows any more.
    fn left(&self, cx: &App) -> Vec<(Talk, Place)> {
        let talks = self.talks().into_iter().map(|talk| {
            let place = self.place(&talk, cx);
            (talk, place)
        });
        talks
            .filter(|(talk, place)| *place != Place::Here && self.written(talk, cx))
            .collect()
    }

    /// The tab of the chosen session shows another conversation: with nothing
    /// written for the one it left, go on with it.
    fn follow_tab(&mut self, cx: &App) {
        let Some(from) = self.target() else {
            return;
        };
        if self.place(&from, cx) != Place::Moved || self.written(&from, cx) {
            return;
        }
        let to = self.talk(&from.key, cx);
        self.move_talk(&from, &to, cx);
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = None;
        }
    }

    /// The screen is shown again, from its top: the panel reads what is asked
    /// now, unless the user was answering something else.
    pub fn shown(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.had_keyboard = None;
        self.map.back_to_top(window);
        self.page.set_offset(Point::default());
        self.map_at.set(None);
        if let Some(talk) = self.target() {
            let reading = self.to_read(&talk, cx);
            if let Some(chosen) = &mut self.chosen {
                chosen.reading = reading;
            }
        }
        cx.notify();
    }

    /// The session `from` goes by `to` now: its tab was built.
    pub fn rekey(&mut self, from: &SessionKey, to: SessionKey, cx: &App) {
        let first = |key| Talk {
            key,
            conversation: 0,
        };
        self.move_talk(&first(from.clone()), &first(to), cx);
    }

    /// What was chosen, written and put off of `from` is of `to`. Each has one
    /// message at most: an empty one gives way to the other's.
    fn move_talk(&mut self, from: &Talk, to: &Talk, cx: &App) {
        self.for_you.rekey(&from.key, &to.key);
        if let Some(chosen) = &mut self.chosen
            && chosen.talk == *from
        {
            chosen.talk = to.clone();
        }
        let at = |of: &Talk, messages: &[(Option<Talk>, Field)]| {
            let mut messages = messages.iter();
            messages.position(|(talk, _)| talk.as_ref() == Some(of))
        };
        if let Some(ix) = at(from, &self.messages) {
            match at(to, &self.messages) {
                Some(_) if blank(&self.messages[ix].1, cx) => {
                    self.messages.remove(ix);
                }
                Some(old) if blank(&self.messages[old].1, cx) => {
                    self.messages[ix].0 = Some(to.clone());
                    self.messages.remove(old);
                }
                // Both written: what was for `from` stays in the menu.
                Some(_) => {}
                None => self.messages[ix].0 = Some(to.clone()),
            }
        }
        if at(from, &self.messages).is_none()
            && let Some(title) = self.titles.remove(from)
        {
            self.titles.insert(to.clone(), title);
        }
    }

    /// A session no tab had is in one now: what was chosen, written and put
    /// off of it follows it there.
    fn follow_opened(&mut self, cx: &App) {
        let put_off = self.for_you.put_off().map(|key| self.talk(key, cx));
        let mut talks: Vec<_> = put_off.collect();
        talks.extend(self.talks());
        for talk in talks {
            let SessionKey::Detached { machine, session } = &talk.key else {
                continue;
            };
            if self.entry(&talk.key).is_some() {
                continue;
            }
            let tab = self.agents.iter().find(|(_, agent)| {
                agent.upgrade().is_some_and(|agent| {
                    let agent = agent.read(cx);
                    let served = agent.served().map(|id| (THIS_MACHINE, id));
                    let at = agent.remote_session();
                    let at = at.map(|at| (at.machine.as_str(), at.session.as_str()));
                    served.or(at) == Some((machine, session))
                })
            });
            if let Some(tab) = tab.map(|(tab, _)| tab.clone()) {
                let to = self.talk(&tab, cx);
                self.move_talk(&talk, &to, cx);
            }
        }
    }

    /// The keyboard goes to the message being written.
    fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.message(window, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The keyboard comes to the screen: to what had it here, if it is still
    /// shown, else to the message.
    pub fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = self.read().and_then(|(talk, question)| {
            let draft = self.draft(&talk, &question)?;
            let shown = self.answer_shown(&talk, &question, cx);
            shown.then(|| draft.field.input.read(cx).focus_handle(cx))
        });
        match self.had_keyboard.clone() {
            Some(had) if Some(&had) == answer.as_ref() => had.focus(window, cx),
            Some(had) if had == self.panel_focus && !self.bare() => had.focus(window, cx),
            Some(had) if self.in_map(&had, cx) && !self.sessions.is_empty() => {
                had.focus(window, cx)
            }
            _ => self.focus_message(window, cx),
        }
    }

    /// Remember who has the keyboard, for [`Self::take_keyboard`].
    fn note_keyboard(&mut self, window: &Window, cx: &App) {
        let on_map = window.focused(cx).filter(|on| self.in_map(on, cx));
        if on_map.is_some() {
            self.had_keyboard = on_map;
        } else if self.writing(window, cx) {
            self.had_keyboard = window.focused(cx);
        } else if self.panel_focus.contains_focused(window, cx) {
            self.had_keyboard = Some(self.panel_focus.clone());
        }
    }

    /// Whether `on` is the map's own: its search or its rows.
    fn in_map(&self, on: &FocusHandle, cx: &App) -> bool {
        *on == self.map.focus || *on == self.map.search.read(cx).focus_handle(cx)
    }

    /// Whether there is no session to show a panel for.
    fn bare(&self) -> bool {
        self.sessions.is_empty() && self.chosen.is_none()
    }

    /// The session whose panel is being read, unless its tab went on to
    /// another conversation.
    pub fn reading(&self, cx: &App) -> Option<SessionKey> {
        let talk = self.target()?;
        (self.place(&talk, cx) == Place::Here).then_some(talk.key)
    }

    /// Whether `note` only says that something was sent, and it got there.
    fn passes(&self, note: &Note) -> bool {
        let to = note.to.as_ref().or(note.open.as_ref());
        !note.refused && !self.on_the_way.iter().any(|way| Some(&way.key) == to)
    }

    /// What time changes on screen: what was sent isn't news for long, and the
    /// questions go on waiting. Nothing is set once it is off screen.
    fn follow_time(&mut self, cx: &mut Context<Self>) {
        let mut notes = [&self.sent, &self.answered].into_iter().flatten();
        if self.fading.is_none() && notes.any(|note| self.passes(note)) {
            self.fading = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SENT_SHOWS).await;
                let _ = this.update(cx, |this, cx| {
                    this.fading = None;
                    this.sent = this.sent.take().filter(|note| !this.passes(note));
                    this.answered = this.answered.take().filter(|note| !this.passes(note));
                    cx.notify();
                });
            }));
        }
        let waits = self.sessions.iter().any(|entry| entry.since.is_some());
        if self.counting.is_none() && waits {
            self.counting = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COUNTS_EVERY).await;
                let _ = this.update(cx, |this, cx| {
                    this.counting = None;
                    cx.notify();
                });
            }));
        }
    }

    /// `text`, said in `talk`, as Markdown to draw.
    fn drawn_said(
        &mut self,
        talk: &Talk,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextViewState> {
        match &mut self.said {
            Some(said) if said.talk == *talk => {
                if said.text != text {
                    said.text = text.to_string();
                    said.drawn.update(cx, |drawn, cx| drawn.set_text(text, cx));
                }
                said.drawn.clone()
            }
            _ => {
                let drawn = cx.new(|cx| TextViewState::markdown(text, cx));
                self.said = Some(Said {
                    talk: talk.clone(),
                    text: text.to_string(),
                    drawn: drawn.clone(),
                });
                drawn
            }
        }
    }

    fn target(&self) -> Option<Talk> {
        self.chosen.as_ref().map(|chosen| chosen.talk.clone())
    }

    fn agent(&self, key: &SessionKey) -> Option<Entity<SessionView>> {
        self.agents.get(key)?.upgrade()
    }

    fn entry(&self, key: &SessionKey) -> Option<&SessionEntry<SessionKey>> {
        self.sessions.iter().find(|entry| entry.key == *key)
    }

    /// What the session `key` asks now, read from its tab.
    fn asks(&self, key: &SessionKey, cx: &App) -> Option<SessionQuestion> {
        self.agent(key)?.read(cx).question()
    }

    /// What is asked now in the conversation `talk`.
    fn asks_in(&self, talk: &Talk, cx: &App) -> Option<SessionQuestion> {
        let here = self.place(talk, cx) == Place::Here;
        here.then(|| self.asks(&talk.key, cx)).flatten()
    }

    /// The question to show of `talk`: one with an answer half written, else
    /// the one it asks now.
    fn to_read(&self, talk: &Talk, cx: &App) -> Option<SessionQuestion> {
        let mut drafts = self.answers.iter().filter(|draft| draft.talk == *talk);
        drafts
            .find(|draft| !blank(&draft.field, cx))
            .map(|draft| draft.question.clone())
            .or_else(|| self.asks_in(talk, cx))
    }

    fn standing(&self, cx: &App) -> Standing {
        let Some(chosen) = &self.chosen else {
            return Standing::Current;
        };
        let asks = self.asks_in(&chosen.talk, cx);
        match (&chosen.reading, asks) {
            (Some(reading), _) if self.passing(&chosen.talk, &reading.id) => Standing::Passing,
            (Some(reading), Some(asks)) if reading.id == asks.id => Standing::Current,
            (Some(_), _) => Standing::Gone,
            (None, Some(_)) => Standing::New,
            (None, None) => Standing::Current,
        }
    }

    /// Whether the user's words for the list `id` of `talk` are on their way.
    fn passing(&self, talk: &Talk, id: &str) -> bool {
        let mut own_words = self.own_words.iter();
        own_words.any(|words| words.talk == *talk && words.list.id == id)
    }

    // ── Pressing ────────────────────────────────────────────────────────────

    fn on_screen(&self) -> OnScreen {
        let reading = self.chosen.as_ref().and_then(|c| c.reading.as_ref());
        (self.target(), reading.map(|question| question.id.clone()))
    }

    fn on_mouse_press(&mut self, event: &MouseDownEvent) {
        self.press = (event.click_count <= 1).then(|| Press {
            on: self.drawn.clone(),
            key: None,
        });
    }

    fn on_key_press(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        let key = Some(event.keystroke.key.clone());
        if !event.is_held {
            let on = self.drawn.clone();
            self.press = Some(Press { on, key });
        } else if self.press.as_ref().is_some_and(|press| press.key != key) {
            self.press = None;
        }
        // It submits: the text that stays gets no new line from it.
        if event.keystroke.key == "enter" && self.writing(window, cx) {
            cx.stop_propagation();
        }
    }

    /// Whether the press under way may send, answer or discard: once, and
    /// only for what was on screen when it began. Everything that does so
    /// asks first.
    fn may_act(&mut self) -> bool {
        let press = self.press.take();
        press.is_some_and(|press| press.on == self.on_screen())
    }

    /// Whether there is a press under way, to choose or show something with:
    /// the second click of a double one does nothing to what it finds.
    fn pressed(&mut self) -> bool {
        self.press.take().is_some()
    }

    // ── Choosing ────────────────────────────────────────────────────────────

    /// Read the session `key`, and talk to it; `None` is the list, and a new
    /// session. The keyboard goes to the panel.
    fn choose(&mut self, key: Option<SessionKey>, window: &mut Window, cx: &mut Context<Self>) {
        let talk = key.map(|key| self.talk(&key, cx));
        self.read_talk(talk, window, cx);
    }

    fn read_talk(&mut self, talk: Option<Talk>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(talk) = &talk {
            self.name(talk, cx);
        }
        self.chosen = talk.map(|talk| Chosen {
            reading: self.to_read(&talk, cx),
            talk,
        });
        self.sent = None;
        self.answered = None;
        self.all_said = false;
        if let Some(chosen) = &self.chosen {
            self.map.reveal(&chosen.talk.key);
            // The panel is over the map there.
            self.page.set_offset(Point::default());
            self.map_at.set(None);
        }
        self.panel_focus.focus(window, cx);
        cx.notify();
    }

    /// Chosen as who to talk to: the keyboard goes to the message for it.
    fn talk_to(&mut self, talk: Option<Talk>, window: &mut Window, cx: &mut Context<Self>) {
        self.read_talk(talk, window, cx);
        self.focus_message(window, cx);
    }

    /// Leave the question being read for what the session asks now, with
    /// whatever was written for it. Own words go on to the question that
    /// asks for them.
    fn read_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target().filter(|_| self.may_act()) else {
            return;
        };
        if let Some((_, read)) = self.read() {
            let asks = self.asks_in(&talk, cx);
            let takes = asks.filter(|asks| asks_for_words(&read, asks));
            let mut drafts = self.answers.iter_mut();
            let draft = drafts.find(|draft| draft.is(&talk, &read));
            match (draft, takes) {
                (Some(draft), Some(asks)) => draft.question = asks,
                _ => self.answers.retain(|draft| !draft.is(&talk, &read)),
            }
        }
        let reading = self.to_read(&talk, cx);
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = reading;
        }
        self.answered = None;
        self.panel_focus.focus(window, cx);
        cx.notify();
    }

    /// Discard all that is written for the conversation being read, which no
    /// session shows any more.
    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target().filter(|_| self.may_act()) else {
            return;
        };
        self.messages.retain(|(to, _)| to.as_ref() != Some(&talk));
        self.answers.retain(|draft| draft.talk != talk);
        self.titles.remove(&talk);
        self.choose(None, window, cx);
    }

    pub(crate) fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(talk) = self.target() {
            self.for_you.later(&talk.key);
        }
        self.choose(None, window, cx);
    }

    /// Whether the keyboard is on one of its fields.
    pub fn writing(&self, window: &Window, cx: &App) -> bool {
        let answers = self.answers.iter().map(|draft| &draft.field);
        let messages = self.messages.iter().map(|(_, field)| field);
        let mut fields = messages.chain(answers);
        let search = self.map.search.read(cx).focus_handle(cx);
        fields.any(|field| field.input.read(cx).focus_handle(cx).is_focused(window))
            || search.is_focused(window)
    }

    /// 1 to 9 open that session of the list, unless the user is writing.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if self.writing(window, cx) || keystroke.modifiers.modified() {
            return;
        }
        let Some(number @ 1..) = keystroke.key.parse::<usize>().ok() else {
            return;
        };
        let key = self.for_you.keys().nth(number - 1).cloned();
        if key.is_some() {
            cx.stop_propagation();
            self.choose(key, window, cx);
        }
    }

    // ── Talking ─────────────────────────────────────────────────────────────

    /// The field for the session talked to.
    fn message(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        self.message_for(self.target(), window, cx)
    }

    fn message_for(
        &mut self,
        target: Option<Talk>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        if let Some((_, field)) = self.messages.iter().find(|(to, _)| *to == target) {
            return field.input.clone();
        }
        let hint = language::text(cx, "command_center.placeholder");
        let field = field(hint, Self::send, window, cx);
        let input = field.input.clone();
        self.messages.push((target, field));
        input
    }

    /// Send the message to the session talked to. Its field empties only
    /// once it is taken.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target();
        let input = self.message(window, cx);
        let text = input.read(cx).value().trim().to_string();
        if !self.may_act() || text.is_empty() {
            return;
        }
        self.sent = None;
        cx.notify();
        let Some(talk) = target else {
            cx.emit(CommandCenterEvent::NewSession(text));
            return;
        };
        let agent = match self.place(&talk, cx) {
            Place::Here => match self.agent(&talk.key) {
                Some(agent) => Ok(agent),
                None => {
                    cx.emit(CommandCenterEvent::OpenBehind(talk.key, text));
                    return;
                }
            },
            Place::Moved => Err("command_center.moved"),
            Place::Away => Err("command_center.refused.away"),
            Place::Closed => Err("command_center.closed"),
        };
        let agent = match agent {
            Ok(agent) => agent,
            Err(why) => {
                self.sent = Some(Note::refused(language::text(cx, why)));
                return;
            }
        };
        self.give(talk, &agent, &text, window, cx);
    }

    /// The session talked to has its tab now: send it `text`.
    pub fn send_opened(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let talk = self.target();
        let agent = talk.as_ref().and_then(|talk| self.agent(&talk.key));
        if let (Some(talk), Some(agent)) = (talk, agent) {
            self.give(talk, &agent, text, window, cx);
        } else {
            let why = language::text(cx, "command_center.refused.no_tab");
            self.sent = Some(Note::refused(why));
        }
        cx.notify();
    }

    /// Send `text`, written for `talk`, to its `agent`.
    fn give(
        &mut self,
        talk: Talk,
        agent: &Entity<SessionView>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let taken = agent.update(cx, |agent, cx| agent.send_message(text, window, cx));
        self.fading = None;
        self.sent = Some(match taken {
            Ok(when) => {
                let input = self.message_for(Some(talk.clone()), window, cx);
                input.update(cx, |input, cx| input.set_value("", window, cx));
                if when == Taken::OnceUp {
                    self.follow_message(Some(talk.clone()), talk.key.clone(), agent, text, cx);
                }
                let said = match when {
                    Taken::Now => "command_center.sent",
                    Taken::OnceUp => "command_center.sent_once_up",
                };
                let said = language::text(cx, said).replace("{}", &self.title(&talk));
                Note {
                    to: Some(talk.key),
                    ..Note::said(said)
                }
            }
            Err(why) => Note::refused(refusal(why, cx)),
        });
    }

    /// Wait for `agent`, of the session `key`, to get `text`.
    fn follow_message(
        &mut self,
        from: Option<Talk>,
        key: SessionKey,
        agent: &Entity<SessionView>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let to = key.clone();
        let got = cx.observe(agent, move |this, agent, cx| {
            if !agent.read(cx).holds_message() {
                this.on_the_way.retain(|message| message.agent != agent);
                this.arrived(&to, cx);
            }
            cx.notify();
        });
        self.on_the_way.push(OnTheWay {
            from,
            key,
            text: text.to_string(),
            agent: agent.downgrade(),
            _agent: got,
        });
    }

    /// The agent of `key` got the message: the note no longer says that it
    /// waits.
    fn arrived(&mut self, key: &SessionKey, cx: &App) {
        let Some(talk) = self.target().filter(|talk| talk.key == *key) else {
            return;
        };
        let said = language::text(cx, "command_center.sent").replace("{}", &self.title(&talk));
        if let Some(note) = &mut self.sent
            && note.to.as_ref() == Some(key)
        {
            note.text = said;
        }
    }

    /// Take back the messages whose session closed, or whose agent stopped,
    /// before it got them.
    fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for message in std::mem::take(&mut self.on_the_way) {
            let open = self.entry(&message.key).is_some();
            let text = match message.agent.upgrade() {
                Some(agent) if open && agent.read(cx).message_waits() => {
                    self.on_the_way.push(message);
                    continue;
                }
                Some(agent) => agent.update(cx, |agent, _| agent.take_waiting_message()),
                None => Some(message.text),
            };
            let Some(mut text) = text else {
                continue;
            };
            let input = self.message_for(message.from.clone(), window, cx);
            input.update(cx, |input, cx| {
                if !input.value().trim().is_empty() {
                    text = format!("{text}\n{}", input.value());
                }
                input.set_value(text, window, cx)
            });
            let mut why = language::text(
                cx,
                match open {
                    true => "command_center.refused.not_up",
                    false => "command_center.refused.closed",
                },
            );
            if message.from != self.target() {
                let whose = match &message.from {
                    Some(talk) => self.title(talk),
                    None => language::text(cx, "command_center.new_session"),
                };
                why = format!("{whose}: {why}");
            }
            self.sent = Some(Note::refused(why));
        }
    }

    /// The first message waits for the folder the user is to choose.
    pub fn wait_for_folder(&mut self, text: &str) {
        self.first = Some(text.to_string());
    }

    /// The message that waits for a folder, which was chosen.
    pub fn take_first_message(&mut self) -> Option<String> {
        self.first.take()
    }

    /// No folder was chosen: a message that waited for one stays.
    pub fn no_folder(&mut self, cx: &mut Context<Self>) {
        if self.first.take().is_some() {
            let why = language::text(cx, "command_center.refused.no_folder");
            self.sent = Some(Note::refused(why));
            cx.notify();
        }
    }

    /// `text`, for a new session, went to `key`, in the shown workspace.
    pub fn sent_to_new(
        &mut self,
        key: SessionKey,
        agent: &Entity<SessionView>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_message(None, key.clone(), agent, text, cx);
        if let Some((_, field)) = self.messages.iter().find(|(to, _)| to.is_none()) {
            field
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        let workspace = self.workspace.as_deref().unwrap_or_default();
        let said = language::text(cx, "command_center.sent_new").replace("{}", workspace);
        self.fading = None;
        self.sent = Some(Note {
            open: Some(key),
            ..Note::said(said)
        });
        cx.notify();
    }

    /// No session could start for the message, which stays.
    pub fn not_started(&mut self, why: NotTaken, cx: &mut Context<Self>) {
        let why = match why {
            NotTaken::Empty => refusal(why, cx),
            _ => language::text(cx, "command_center.refused.new"),
        };
        self.sent = Some(Note::refused(why));
        cx.notify();
    }

    /// Go to the question of the session talked to, to answer it.
    fn go_to_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target().filter(|_| self.pressed()) else {
            return;
        };
        let reading = self.to_read(&talk, cx);
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = reading;
        }
        match self.read() {
            Some((_, question)) if self.answer_shown(&talk, &question, cx) => {
                let input = self.answer_field(&talk, &question, window, cx);
                input.update(cx, |input, cx| input.focus(window, cx));
            }
            _ => self.panel_focus.focus(window, cx),
        }
        cx.notify();
    }

    // ── Answering ───────────────────────────────────────────────────────────

    fn draft(&self, talk: &Talk, question: &SessionQuestion) -> Option<&Draft> {
        self.answers.iter().find(|draft| draft.is(talk, question))
    }

    /// Whether the field that answers `question`, the one being read of
    /// `talk`, is on screen: once it is gone, only with something in it.
    fn answer_shown(&self, talk: &Talk, question: &SessionQuestion, cx: &App) -> bool {
        let writes = match &question.kind {
            QuestionKind::Write { .. } => true,
            QuestionKind::Choose(options) => takes_own_words(options),
            _ => false,
        };
        let draft = self.draft(talk, question);
        let wrote = draft.is_some_and(|draft| !blank(&draft.field, cx));
        writes && (self.standing(cx) != Standing::Gone || wrote)
    }

    /// The field that answers `question` of `talk`.
    fn answer_field(
        &mut self,
        talk: &Talk,
        question: &SessionQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        if let Some(draft) = self.draft(talk, question) {
            return draft.field.input.clone();
        }
        let hint = match &question.kind {
            QuestionKind::Write {
                placeholder: Some(hint),
            } => hint.clone(),
            _ => language::text(cx, "command_center.own_words"),
        };
        let field = field(hint, Self::answer_written, window, cx);
        let input = field.input.clone();
        // The empty ones of questions already left are of no use.
        let mut drafts = std::mem::take(&mut self.answers);
        drafts.retain(|draft| !blank(&draft.field, cx));
        drafts.push(Draft {
            talk: talk.clone(),
            question: question.clone(),
            field,
        });
        self.answers = drafts;
        input
    }

    /// The session and the question being read, when it can be answered.
    fn read(&self) -> Option<(Talk, SessionQuestion)> {
        let chosen = self.chosen.as_ref()?;
        Some((chosen.talk.clone(), chosen.reading.clone()?))
    }

    /// Answer the question being read, said as `words`, and go on to the
    /// next session. When it is no longer the one asked, nothing is sent.
    fn answer(
        &mut self,
        answer: UiAnswer,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((talk, question)) = self.read().filter(|_| self.may_act()) else {
            return;
        };
        if self.deliver(&talk, &question, answer, window, cx) {
            self.went(&talk, &question, words, cx);
            let next = self.for_you.next_after(&talk.key).cloned();
            self.go_to_next(next, window, cx);
        }
    }

    /// Give `answer` to `question` of `talk`; when it isn't taken, the panel
    /// says why.
    fn deliver(
        &mut self,
        talk: &Talk,
        question: &SessionQuestion,
        answer: UiAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.answered = None;
        cx.notify();
        let here = self.place(talk, cx) == Place::Here;
        let agent = self.agent(&talk.key).filter(|_| here);
        let delivered = agent.is_some_and(|agent| {
            agent.update(cx, |agent, cx| {
                agent.answer_question(&question.id, answer, window, cx)
            })
        });
        if !delivered {
            let still = self
                .asks_in(talk, cx)
                .is_some_and(|asks| asks.id == question.id);
            let why = if still {
                "command_center.not_delivered"
            } else {
                "command_center.not_sent"
            };
            self.answered = Some(Note::refused(language::text(cx, why)));
        }
        delivered
    }

    /// `question` of `talk` was answered with `words`: its draft goes, and the
    /// panel says so.
    fn went(
        &mut self,
        talk: &Talk,
        question: &SessionQuestion,
        words: &str,
        cx: &mut Context<Self>,
    ) {
        self.answers.retain(|draft| !draft.is(talk, question));
        let said = language::text(cx, "command_center.sent_answer")
            .replacen("{}", &self.title(talk), 1)
            .replacen("{}", words, 1);
        self.fading = None;
        self.answered = Some(Note::said(said));
        cx.notify();
    }

    /// Open the `next` session, or the list, still saying what went.
    fn go_to_next(
        &mut self,
        next: Option<SessionKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let went = self.answered.take();
        self.choose(next, window, cx);
        self.answered = went;
    }

    /// Answer with what is written. A list takes none of it: the words wait
    /// for the question that choosing [`OWN_WORDS`] asks.
    fn answer_written(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((talk, question)) = self.read() else {
            return;
        };
        let input = self.answer_field(&talk, &question, window, cx);
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() || self.passing(&talk, &question.id) {
            return;
        }
        match &question.kind {
            QuestionKind::Write { .. } => {
                self.answer(UiAnswer::Value(text.clone()), &text, window, cx)
            }
            QuestionKind::Choose(options) if takes_own_words(options) => {
                if !self.may_act() {
                    return;
                }
                let Some(agent) = self.agent(&talk.key) else {
                    let gone = language::text(cx, "command_center.not_sent");
                    self.answered = Some(Note::refused(gone));
                    cx.notify();
                    return;
                };
                let choice = UiAnswer::Value(OWN_WORDS.into());
                if !self.deliver(&talk, &question, choice, window, cx) {
                    return;
                }
                let of = talk.clone();
                self.own_words.retain(|words| words.talk != talk);
                self.own_words.push(OwnWords {
                    ran: agent.read(cx).is_running(),
                    behind: self.for_you.after(&talk.key).cloned().collect(),
                    _agent: cx.observe_in(&agent, window, move |this, _, window, cx| {
                        this.pass_own_words(&of, window, cx)
                    }),
                    talk: talk.clone(),
                    list: question,
                    text,
                });
                self.pass_own_words(&talk, window, cx);
            }
            _ => {}
        }
    }

    /// Give the user's words to the question of `talk` that asks for them.
    /// Once something else is asked, the list is back, the run is over or the
    /// agent stopped, it won't come: the words stay in their field.
    fn pass_own_words(&mut self, talk: &Talk, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.own_words.iter().position(|w| w.talk == *talk) else {
            return;
        };
        let agent = self.agents.get(&talk.key).and_then(WeakEntity::upgrade);
        let (asks, running, gone) = agent.map_or((None, false, true), |agent| {
            let agent = agent.read(cx);
            let gone = agent.stopped() || agent.conversation_shown() != talk.conversation;
            (agent.question(), agent.is_running(), gone)
        });
        let words = &mut self.own_words[at];
        let over = gone || (words.ran && !running);
        words.ran |= running;
        let why = match &asks {
            None if !over => return,
            Some(asks) if !gone && asks_for_words(&words.list, asks) => {
                let words = self.own_words.remove(at);
                let answer = UiAnswer::Value(words.text.clone());
                if self.deliver(talk, asks, answer, window, cx) {
                    self.words_went(words, window, cx);
                } else if let Some(why) = self.answered.take() {
                    self.words_failed(talk, &words.list, why.text, cx);
                }
                return;
            }
            // A reconnection brought it back: the choice never got there.
            Some(asks) if asks.id == words.list.id => "command_center.own_words_again",
            _ => "command_center.own_words_lost",
        };
        let list = self.own_words.remove(at).list;
        self.words_failed(talk, &list, language::text(cx, why), cx);
    }

    /// The panel says `why` the words for `list` of `talk` weren't passed on,
    /// and whose they were when it shows something else.
    fn words_failed(
        &mut self,
        talk: &Talk,
        list: &SessionQuestion,
        mut why: String,
        cx: &mut Context<Self>,
    ) {
        if !self.reads(talk, list) {
            why = format!("{}: {why}", self.title(talk));
        }
        self.answered = Some(Note::refused(why));
        cx.notify();
    }

    fn reads(&self, talk: &Talk, question: &SessionQuestion) -> bool {
        let read = self.read();
        read.is_some_and(|(read, asked)| read == *talk && asked.id == question.id)
    }

    /// The user's `words` reached their question. The next session opens only
    /// while the keyboard waits in the panel they were sent from: it comes on
    /// its own, and the user may be writing somewhere else by now.
    fn words_went(&mut self, words: OwnWords, window: &mut Window, cx: &mut Context<Self>) {
        let reading = self.reads(&words.talk, &words.list);
        let waiting = self.panel_focus.contains_focused(window, cx);
        self.went(&words.talk, &words.list, &words.text, cx);
        if !reading {
            return;
        }
        if waiting {
            let mut behind = words.behind.iter();
            let next = behind.find(|key| self.for_you.number(key).is_some());
            let next = next.or_else(|| self.for_you.next_after(&words.talk.key));
            let next = next.cloned();
            self.go_to_next(next, window, cx);
        } else if let Some(chosen) = &mut self.chosen {
            chosen.reading = None;
        }
    }

    /// Stop waiting to pass on the words for the list being read, which stay
    /// to be edited.
    fn keep_own_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((talk, list)) = self.read() else {
            return;
        };
        self.own_words.retain(|words| words.talk != talk);
        let input = self.answer_field(&talk, &list, window, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }
}

impl Draft {
    /// Whether it answers `question` of `talk`.
    fn is(&self, talk: &Talk, question: &SessionQuestion) -> bool {
        self.talk == *talk && self.question.id == question.id
    }
}

/// Whether `asks` is what choosing [`OWN_WORDS`] of `list` asks: the same
/// again, as a line to write.
fn asks_for_words(list: &SessionQuestion, asks: &SessionQuestion) -> bool {
    matches!(&list.kind, QuestionKind::Choose(options) if takes_own_words(options))
        && asks.title == list.title
        && matches!(asks.kind, QuestionKind::Write { .. })
}

/// Whether a list of `options` offers to answer in the user's own words.
fn takes_own_words(options: &[String]) -> bool {
    options.iter().any(|option| option == OWN_WORDS)
}

fn blank(field: &Field, cx: &App) -> bool {
    field.input.read(cx).value().trim().is_empty()
}

/// A field like the composer: its new line key adds a line, and Enter runs
/// `submit`.
fn field(
    hint: String,
    submit: impl Fn(&mut CommandCenter, &mut Window, &mut Context<CommandCenter>) + 'static,
    window: &mut Window,
    cx: &mut Context<CommandCenter>,
) -> Field {
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(1, 6)
            .submit_on_enter(true)
            .placeholder(hint)
    });
    let submitted = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
        if let InputEvent::PressEnter { shift: false, .. } = event {
            submit(this, window, cx);
        }
    });
    Field {
        input,
        _submit: submitted,
    }
}

/// Why a session didn't take a message.
fn refusal(why: NotTaken, cx: &App) -> String {
    language::text(
        cx,
        match why {
            NotTaken::Empty => "command_center.refused.empty",
            NotTaken::Busy => "command_center.refused.busy",
            NotTaken::OneWaits => "command_center.refused.one_waits",
            NotTaken::Away => "command_center.refused.away",
            NotTaken::Stopped => "command_center.refused.stopped",
        },
    )
}
