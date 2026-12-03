//! A native pane backed by the external runtime's transcript and explicit prompt control.
//! This view never constructs a SessionView or a PiProcess.
use std::{cell::Cell, collections::HashSet, rc::Rc, time::{Duration, Instant}};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{ExternalDiscovery, WorkspaceKey, attachment::Key, advanced::{self, Action}, chat_stream, prompt, transcript_view};
use crate::shared::{overlay::{LiveLayer, LiveSlots}, ui};
use crate::features::workspaces::LayoutTool;
use crate::features::files::{ChangesEvent, ChangesView, RefsEvent, RefsView, RemoteDiff};
use crate::features::git::RepositoryTarget;
use crate::features::history::HistoryView;
use crate::features::session::{ChatFoldAction, ComposerLayout, RemoteChatList, chat_is_narrow, chat_is_tiny, external_composer_controls, shared_effort_button, shared_model_button, shared_model_picker_content, shared_effort_content, effort_motion_fraction, effort_motion_duration, effort_picker_width, shared_plan_limits, PlanChip, PlanRow, ModelInfo, shared_context_rows, shared_external_context_popover, external_stat_chip, input_style, shared_action_ring, shared_attach_button, shared_composer_dock, shared_composer_layout, shared_composer_shell, shared_jump_down, shared_run_line, shared_style_action};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalAgentRequest {
    pub workspace: WorkspaceKey,
    pub instance: String,
}

impl ExternalAgentRequest {
    fn key(&self) -> Key {
        Key { source: self.workspace.source.clone(), instance: self.instance.clone() }
    }
}

#[derive(Clone, Debug)]
pub struct ExternalAgentDescriptor {
    pub request: ExternalAgentRequest,
    pub title: String,
    pub machine: String,
}

impl ExternalDiscovery {
    /// All configured sources now use the versioned desktop-watch contract.
    pub fn describe_agent(&self, request: &ExternalAgentRequest) -> Option<ExternalAgentDescriptor> {
        let key = request.key();
        if !self.target(&key)?.automatic { return None; }
        let snapshot = self.sources.get(&key.source)?;
        let row = snapshot.sessions.iter().find(|row| {
            row.instance_id == key.instance && row.cwd == request.workspace.cwd
        })?;
        Some(ExternalAgentDescriptor {
            request: request.clone(),
            title: row.model.clone().unwrap_or_else(|| "External agent".into()),
            machine: snapshot.label.clone(),
        })
    }

    pub fn can_open_agent(&self, request: &ExternalAgentRequest) -> bool {
        self.describe_agent(request).is_some()
            && (self.chats.contains_key(&request.key()) || self.chats.len() < chat_stream::MAX_STREAMS)
    }

    /// Catalog entries do not reserve a reader. Keep last-known rows during
    /// outages, but exclude removed sources and disabled discovery.
    pub fn navigation_agents(&self) -> Vec<ExternalAgentDescriptor> {
        if !self.enabled() { return Vec::new(); }
        self.sources.iter().filter(|(source, _)| self.supports_agent_tabs(source))
            .flat_map(|(source, snapshot)| snapshot.sessions.iter().map(move |row| {
                ExternalAgentDescriptor {
                    request: ExternalAgentRequest {
                        workspace: WorkspaceKey { source: source.clone(), cwd: row.cwd.clone() },
                        instance: row.instance_id.clone(),
                    },
                    title: row.model.clone().unwrap_or_else(|| "External agent".into()),
                    machine: snapshot.label.clone(),
                }
            }))
            .collect()
    }

    fn navigation_working(&self, request: &ExternalAgentRequest) -> bool {
        self.enabled() && self.supports_agent_tabs(&request.workspace.source)
            && self.sources.get(&request.workspace.source).is_some_and(|snapshot| {
                snapshot.state == super::State::Ready && snapshot.sessions.iter().any(|row| {
                    row.instance_id == request.instance && row.status == super::AgentStatus::Working
                        && row.process_state == super::ProcessState::Running
                })
            })
    }

    /// Display label for grouping workspaces. The stable source ID is
    /// intentionally separate from the human-readable SSH host.
    pub fn machine_label(&self, source: &str) -> Option<&str> {
        if source == "local" { return Some("This computer"); }
        self.config.remotes.iter().find(|remote| remote.id == source)
            .map(|remote| remote.host.as_str())
            .or_else(|| self.sources.get(source).map(|snapshot| snapshot.label.as_str()))
    }

    pub fn supports_agent_tabs(&self, source: &str) -> bool {
        self.enabled() && (source == "local"
            || self.config.remotes.iter().any(|remote| remote.id == source))
    }
}

#[derive(Clone, Debug, Default, serde::Serialize)]
struct FormPick {
    options: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}
impl FormPick {
    fn valid(&self, q: &advanced::FormQuestion) -> bool {
        self.options.iter().all(|&i| i < q.options.len())
            && self.text.as_ref().is_none_or(|s| q.custom && !s.trim().is_empty() && s.encode_utf16().count() <= 1500 && !s.contains('\0'))
            && (q.multi || self.options.len() + usize::from(self.text.is_some()) == 1)
    }
    fn toggle(&mut self, q: &advanced::FormQuestion, index: usize) {
        if index >= q.options.len() { return; }
        if q.multi {
            if let Some(pos) = self.options.iter().position(|&i| i == index) { self.options.remove(pos); }
            else { self.options.push(index); self.options.sort_unstable(); }
        } else {
            self.options = vec![index];
            self.text = None;
        }
    }
}
#[derive(Debug)]
struct FormDraft {
    id: String,
    step: usize,
    answers: Vec<FormPick>,
}
impl FormDraft {
    fn new(id: String, count: usize) -> Self {
        Self { id, step: 0, answers: vec![FormPick::default(); count] }
    }
}

pub struct ExternalAgentView {
    descriptor: ExternalAgentDescriptor,
    focus: FocusHandle,
    _subscription: Subscription,
    _composer_subscription: Subscription,
    _style_subscription: Subscription,
    _search_subscription: Subscription,
    search: Entity<InputState>,
    search_open: bool,
    search_key: String,
    search_hits: Vec<usize>,
    search_cursor: Option<usize>,
    composer: Entity<TextareaState>,
    sending_enabled: bool,
    composer_focused: bool,
    selected: bool,
    list: RemoteChatList,
    live_slots: LiveSlots,
    live_layer: Entity<LiveLayer>,
    tool_index: transcript_view::ToolIndex,
    tool_runs: Vec<transcript_view::ToolRun>,
    pane_width: Rc<Cell<f32>>,
    toggled: HashSet<String>,
    list_rows: Vec<(bool, String, u64)>,
    list_epoch: Option<(u64, u64)>,
    list_seq: Option<u64>,
    list_live: bool,
    model_search: Entity<InputState>,
    model_picker_open: bool,
    model_cursor: usize,
    model_scroll: ScrollHandle,
    _model_search_subscription: Subscription,
    _model_keys: Subscription,
    effort_picker_open: bool,
    effort_from: f32,
    effort_moved_at: Option<Instant>,
    effort_moves: u64,
    context_expanded: bool,
    compacting: bool,
    advanced: Option<advanced::State>,
    advanced_busy: bool,
    advanced_loading: bool,
    advanced_checked: Option<Instant>,
    advanced_notice: Option<String>,
    advanced_error: Option<String>,
    native_memory: Option<Entity<crate::features::memory::MemoryView>>,
    native_agents: Option<Entity<crate::features::agents_dock::AgentsDock>>,
    native_agents_visible: bool,
    advanced_panel: bool,
    session_history: Option<advanced::SessionPage<advanced::HistoricalSession>>,
    session_tree: Option<advanced::SessionPage<advanced::TreeEntry>>,
    session_confirm: Option<(Action, String, String)>,
    advanced_name: Entity<InputState>,
    _advanced_name_subscription: Subscription,
    project_directory: Option<advanced::Directory>,
    project_file: Option<advanced::FileText>,
    project_editor: Entity<TextareaState>,
    _project_editor_subscription: Subscription,
    project_text: Option<String>,
    confirm_launch: bool,
    confirm_compact: bool,
    slash_inflight: Option<String>,
    dialog_input: Entity<InputState>,
    _dialog_input_subscription: Subscription,
    dialog_responding: bool,
    dialog_input_id: Option<String>,
    dialog_cursor: usize,
    dialog_epoch: u64,
    form_draft: Option<FormDraft>,
    project_section: LayoutTool,
    project_dock: Option<Entity<RemoteProjectDock>>,
    native_files: Option<Entity<crate::features::files::RemoteFilesView>>,
    native_changes: Option<Entity<ChangesView>>,
    native_refs: Option<Entity<RefsView>>,
    native_history: Option<Entity<HistoryView>>,
    native_branches_selected: bool,
    native_changes_visible: bool,
    native_refs_visible: bool,
    project_query: Entity<InputState>,
    _project_query_subscription: Subscription,
}

pub(crate) struct OpenRemoteProject(pub LayoutTool);
impl EventEmitter<OpenRemoteProject> for ExternalAgentView {}
pub(crate) struct OpenRemoteProviders;
impl EventEmitter<OpenRemoteProviders> for ExternalAgentView {}
pub(crate) struct OpenRemoteUsage;
impl EventEmitter<OpenRemoteUsage> for ExternalAgentView {}
pub(crate) struct CloseRemoteProject;
impl EventEmitter<CloseRemoteProject> for ExternalAgentView {}
impl EventEmitter<RemoteDiff> for ExternalAgentView {}
impl EventEmitter<crate::features::files::OpenRemoteFile> for ExternalAgentView {}
impl EventEmitter<crate::features::history::OpenTargetHistory> for ExternalAgentView {}
impl EventEmitter<ChangesEvent> for ExternalAgentView {}

/// The right workspace dock is a second view over the selected remote agent's
/// project state. It does not own a local filesystem root or a second reader.
struct RemoteProjectDock {
    agent: WeakEntity<ExternalAgentView>,
    _subscription: Subscription,
}

impl RemoteProjectDock {
    fn new(agent: Entity<ExternalAgentView>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&agent, |_, _, cx| cx.notify());
        Self { agent: agent.downgrade(), _subscription: subscription }
    }
}

impl Render for RemoteProjectDock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.agent.update(cx, |agent, cx| {
            if agent.project_section == LayoutTool::Files && !agent.project_dirty(cx) { agent.ensure_native_files(window, cx); }
            agent.project_panel(cx)
        }).ok();
        div().size_full().min_w_0().min_h_0().children(panel)
    }
}

impl ExternalAgentView {
    pub(crate) fn init_project_dock(&mut self, cx: &mut Context<Self>) {
        if self.project_dock.is_none() {
            let agent = cx.entity();
            self.project_dock = Some(cx.new(|cx| RemoteProjectDock::new(agent, cx)));
        }
    }

    pub(crate) fn project_dock(&self) -> Option<AnyView> {
        self.project_dock.clone().map(Into::into)
    }

    pub(crate) fn project_section(&self) -> LayoutTool { self.project_section }

    /// All native Git panels use the same explicit target. Unsupported
    /// targets keep the existing Bridge project controls.
    fn native_git_target(&self, cx: &App) -> Option<RepositoryTarget> {
        let key = &self.descriptor.request.workspace;
        if let Some(path) = key.local_project_path() {
            return matches!(crate::features::backend::for_tab(&path), gentle_core::backend::Backend::Local)
                .then_some(RepositoryTarget::Local(path));
        }
        cx.try_global::<ExternalDiscovery>()?.remote_git_target(key).ok().map(RepositoryTarget::Remote)
    }

    fn ensure_native_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.native_files.is_some() { return; }
        let Some(RepositoryTarget::Remote(target)) = self.native_git_target(cx) else { return; };
        let view = cx.new(|cx| crate::features::files::RemoteFilesView::new(target, window, cx));
        cx.subscribe_in(&view, window, |_, _, event: &crate::features::files::OpenRemoteFile, _, cx| cx.emit(event.clone())).detach();
        self.native_files = Some(view);
    }

    fn ensure_native_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.native_changes.is_some() { return; }
        let Some(target) = self.native_git_target(cx) else { return; };
        let view = cx.new(|cx| ChangesView::new_target(target, window, cx));
        view.update(cx, |view, cx| { view.offer_stashes(); view.set_visible(false, cx); });
        cx.subscribe_in(&view, window, |_, _, event: &RemoteDiff, _, cx| cx.emit(event.clone())).detach();
        cx.subscribe_in(&view, window, |this, _, event: &ChangesEvent, window, cx| {
            match event {
                ChangesEvent::ShowStashes => {
                    this.select_native_branches(window, cx);
                    if let Some(view) = &this.native_refs {
                        view.update(cx, |view, cx| view.show_stashes(window, cx));
                    }
                }
                ChangesEvent::Changed => {
                    if let Some(view) = &this.native_refs { view.update(cx, |view, cx| view.refresh(cx)); }
                }
                _ => cx.emit(event.clone()),
            }
        }).detach();
        self.native_changes = Some(view);
    }

    fn select_native_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_native_changes(window, cx);
        if self.native_changes.is_none() { return; }
        if self.native_refs.is_none() {
            let Some(target) = self.native_git_target(cx) else { return; };
            let view = cx.new(|cx| RefsView::new_target(target, window, cx));
            view.update(cx, |view, cx| view.set_visible(false, cx));
            cx.subscribe_in(&view, window, |this, _, event: &RefsEvent, window, cx| {
                match event {
                    RefsEvent::Changed => {
                        if let Some(changes) = &this.native_changes { changes.update(cx, |view, cx| view.refresh(cx)); }
                    }
                    RefsEvent::OpenHistory(_) => {
                        this.select_project_tool(LayoutTool::History, window, cx);
                        cx.emit(OpenRemoteProject(LayoutTool::History));
                    }
                    RefsEvent::OpenAgent(_) => {}
                }
            }).detach();
            self.native_refs = Some(view);
        }
        self.project_section = LayoutTool::Git;
        self.native_branches_selected = true;
        cx.notify();
    }

    fn ensure_native_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = &self.native_history {
            view.update(cx, |view, cx| view.reload(cx));
            return;
        }
        let Some(target) = self.native_git_target(cx) else { return; };
        let view = cx.new(|cx| HistoryView::new_target(target, window, cx));
        cx.subscribe_in(&view, window, |_, _, event: &RemoteDiff, _, cx| cx.emit(event.clone())).detach();
        cx.subscribe_in(&view, window, |_, _, event: &crate::features::history::OpenTargetHistory, _, cx| cx.emit(event.clone())).detach();
        self.native_history = Some(view);
    }

    pub(crate) fn native_changes_visibility_needs_update(&self, dock_visible: bool) -> bool {
        let git = dock_visible && self.project_section == LayoutTool::Git;
        let changes = git && !self.native_branches_selected && self.native_changes.is_some();
        let refs = git && self.native_branches_selected && self.native_refs.is_some();
        let agents = dock_visible && self.project_section == LayoutTool::Agents && self.native_agents.is_some();
        changes != self.native_changes_visible || refs != self.native_refs_visible || agents != self.native_agents_visible
    }

    pub(crate) fn set_native_changes_visibility(&mut self, dock_visible: bool, cx: &mut Context<Self>) {
        let git = dock_visible && self.project_section == LayoutTool::Git;
        let changes = git && !self.native_branches_selected && self.native_changes.is_some();
        let refs = git && self.native_branches_selected && self.native_refs.is_some();
        let agents = dock_visible && self.project_section == LayoutTool::Agents && self.native_agents.is_some();
        if agents != self.native_agents_visible {
            self.native_agents_visible = agents;
            if let Some(view) = &self.native_agents { view.update(cx, |view,cx| view.set_external_visible(agents,cx)); }
        }
        if changes != self.native_changes_visible {
            self.native_changes_visible = changes;
            if let Some(view) = &self.native_changes { view.update(cx, |view, cx| view.set_visible(changes, cx)); }
        }
        if refs != self.native_refs_visible {
            self.native_refs_visible = refs;
            if let Some(view) = &self.native_refs { view.update(cx, |view, cx| view.set_visible(refs, cx)); }
        }
    }

    pub(crate) fn select_project_tool(&mut self, tool: LayoutTool, window: &mut Window, cx: &mut Context<Self>) {
        self.project_section = tool;
        if tool == LayoutTool::Git {
            self.native_branches_selected = false;
            self.ensure_native_changes(window, cx);
            if self.native_changes.is_some() { self.project_text = None; }
        } else if tool == LayoutTool::History {
            self.ensure_native_history(window, cx);
        } else if tool == LayoutTool::Files {
            self.ensure_native_files(window, cx);
        }
        if tool == LayoutTool::Engram && self.native_memory.is_none()
            && let Some(target) = self.remote_session(cx) {
            let view = cx.new(|cx| crate::features::memory::MemoryView::new_remote(target, true, Default::default(), window, cx));
            cx.subscribe(&view, |_, _, _: &crate::features::memory::MemoryEvent, cx| cx.emit(CloseRemoteProject)).detach();
            self.native_memory = Some(view);
        }
        if tool == LayoutTool::Agents && self.native_agents.is_none()
            && let Some(target) = self.remote_session(cx) {
            let view = cx.new(|_| crate::features::agents_dock::AgentsDock::new_external(target));
            cx.subscribe(&view, |_, _, _: &crate::features::agents_dock::Close, cx| cx.emit(CloseRemoteProject)).detach();
            self.native_agents = Some(view);
        }
        match tool {
            LayoutTool::Files if self.native_files.is_none() && self.project_directory.is_none() => self.run_advanced(Action::Files, Some(String::new()), window, cx),
            LayoutTool::Git if self.native_changes.is_none() => self.run_advanced(Action::GitStatus, None, window, cx),
            LayoutTool::History if self.native_history.is_none() => self.run_advanced(Action::GitLog, None, window, cx),
            _ => {}
        }
        self.refresh_advanced(false, cx);
        cx.notify();
    }

    pub fn new(descriptor: ExternalAgentDescriptor, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 10)
            .submit_on_enter(true).placeholder("Message the agent"));
        let composer_subscription = cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
                InputEvent::Change => cx.notify(),
                InputEvent::Focus | InputEvent::Blur => {
                    this.composer_focused = matches!(event, InputEvent::Focus);
                    cx.notify();
                }
                _ => {}
            }
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search conversation…"));
        let search_subscription = cx.subscribe_in(&search, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        let model_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models…"));
        let model_search_subscription = cx.subscribe(&model_search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) { this.model_cursor = 0; this.model_scroll.scroll_to_item(0); cx.notify(); }
        });
        let weak = cx.entity().downgrade();
        let model_keys = cx.intercept_keystrokes(move |event, window, cx| {
            let consumed = weak.update(cx, |this,cx| this.remote_question_key(&event.keystroke, window,cx) || this.model_picker_key(&event.keystroke, window,cx)).unwrap_or(false);
            if consumed { cx.stop_propagation(); }
        });
        let advanced_name = cx.new(|cx| InputState::new(window, cx).placeholder("Conversation name"));
        let advanced_name_subscription = cx.subscribe_in(&advanced_name, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        let project_editor = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 10).placeholder("File contents"));
        let project_editor_subscription = cx.subscribe_in(&project_editor, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        let dialog_input = cx.new(|cx| InputState::new(window, cx).placeholder("Response"));
        let dialog_input_subscription = cx.subscribe_in(&dialog_input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.submit_question_text(window,cx);
            }
            cx.notify();
        });
        let project_query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
        let project_query_subscription = cx.subscribe_in(&project_query, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        let live_slots = LiveSlots::default();
        let live_layer = cx.new(|_| LiveLayer::new(live_slots.clone()));
        Self {
            descriptor,
            focus: cx.focus_handle(),
            _subscription: cx.observe_global::<ExternalDiscovery>(|this, cx| { this.refresh_advanced(false, cx); cx.notify(); }),
            _composer_subscription: composer_subscription,
            _style_subscription: input_style::follow(cx),
            _search_subscription: search_subscription,
            search,
            search_open: false,
            search_key: String::new(),
            search_hits: Vec::new(),
            search_cursor: None,
            composer,
            sending_enabled: true,
            composer_focused: false,
            selected: false,
            list: RemoteChatList::new(),
            live_slots,
            live_layer,
            tool_index: transcript_view::ToolIndex::default(),
            tool_runs: Vec::new(),
            pane_width: Rc::new(Cell::new(10_000.)),
            toggled: HashSet::new(),
            list_rows: Vec::new(),
            list_epoch: None,
            list_seq: None,
            list_live: false,
            model_search,
            model_picker_open: false,
            model_cursor: 0,
            model_scroll: ScrollHandle::new(),
            _model_search_subscription: model_search_subscription,
            _model_keys: model_keys,
            effort_picker_open: false,
            effort_from: 0.,
            effort_moved_at: None,
            effort_moves: 0,
            context_expanded: false,
            compacting: false,
            advanced: None,
            advanced_busy: false,
            advanced_loading: false,
            advanced_checked: None,
            advanced_notice: None,
            advanced_error: None,
            native_memory: None,
            native_agents: None,
            native_agents_visible: false,
            advanced_panel: false,
            session_history: None,
            session_tree: None,
            session_confirm: None,
            advanced_name,
            _advanced_name_subscription: advanced_name_subscription,
            project_directory: None,
            project_file: None,
            project_editor,
            _project_editor_subscription: project_editor_subscription,
            project_text: None,
            confirm_launch: false,
            confirm_compact: false,
            slash_inflight: None,
            dialog_input,
            _dialog_input_subscription: dialog_input_subscription,
            dialog_responding: false,
            dialog_input_id: None,
            dialog_cursor: 0,
            dialog_epoch: 0,
            form_draft: None,
            project_section: LayoutTool::Files,
            project_dock: None,
            native_files: None,
            native_changes: None,
            native_refs: None,
            native_history: None,
            native_branches_selected: false,
            native_changes_visible: false,
            native_refs_visible: false,
            project_query,
            _project_query_subscription: project_query_subscription,
        }
    }

    pub(crate) fn live_layer(&self) -> Entity<LiveLayer> { self.live_layer.clone() }

    fn can_send(&self, cx: &App) -> bool {
        if !self.sending_enabled || self.advanced_busy || self.advanced.as_ref().is_some_and(|state| !state.enabled || state.dialog.is_some() || state.host_prompt.is_some() || state.session_operation.as_ref().is_some_and(|op| matches!(op.status.as_str(), "accepted" | "running"))) { return false; }
        let key = self.descriptor.request.key();
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return false; };
        catalog.target(&key).is_some()
            && catalog.chats.get(&key).is_some_and(|entry| {
                entry.phase == chat_stream::Phase::Live
                    && entry.transcript.as_ref().is_some_and(|t| t.status == chat_stream::Status::Idle)
            })
            && !catalog.prompt_requests.get(&key).is_some_and(prompt::Submission::blocks_send)
            && !catalog.stop_requests.get(&key).is_some_and(prompt::StopState::blocks)
    }

    fn stoppable_turn(&self, cx: &App) -> Option<u64> {
        if !self.sending_enabled || self.advanced_busy || self.advanced.as_ref().is_some_and(|state| !state.enabled) { return None; }
        let key = self.descriptor.request.key();
        let catalog = cx.try_global::<ExternalDiscovery>()?;
        catalog.target(&key)?;
        if catalog.stop_requests.len() >= 256 && !catalog.stop_requests.contains_key(&key) { return None; }
        if catalog.stop_requests.get(&key).is_some_and(prompt::StopState::blocks)
            || matches!(catalog.prompt_requests.get(&key), Some(prompt::Submission::Pending(_))) {
            return None;
        }
        let entry = catalog.chats.get(&key)?;
        if entry.phase != chat_stream::Phase::Live { return None; }
        let transcript = entry.transcript.as_ref()?;
        if transcript.status != chat_stream::Status::Working { return None; }
        transcript.turn
    }

    fn stop_turn(&mut self, turn: u64, cx: &mut Context<Self>) {
        if self.stoppable_turn(cx) != Some(turn) { return; }
        let key = self.descriptor.request.key();
        let Some(source) = cx.global::<ExternalDiscovery>().target(&key) else { return; };
        let Ok(id) = prompt::request_id() else { return; };
        cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            catalog.stop_requests.insert(key.clone(), prompt::StopState::Pending { id: id.clone(), turn });
        });
        let worker_id = id.clone();
        let instance = key.instance.clone();
        let task = cx.background_executor().spawn(async move {
            prompt::abort(source, instance, worker_id, turn).await
        });
        cx.spawn(async move |_, cx| {
            let result = task.await;
            let expected = prompt::StopState::Pending { id: id.clone(), turn };
            let finished = prompt::StopState::finish(id, turn, result);
            cx.update(|cx| cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
                if catalog.stop_requests.get(&key) == Some(&expected) {
                    let completed = catalog.chats.get(&key).is_some_and(|entry| {
                        entry.phase == chat_stream::Phase::Live && entry.transcript.as_ref().is_some_and(|t| finished.completed(t.status, t.turn))
                    });
                    if completed { catalog.stop_requests.remove(&key); }
                    else { catalog.stop_requests.insert(key, finished); }
                }
            }));
        }).detach();
        cx.notify();
    }

    fn acknowledge_stop(&mut self, cx: &mut Context<Self>) {
        let key = self.descriptor.request.key();
        cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            if matches!(catalog.stop_requests.get(&key), Some(prompt::StopState::Uncertain { .. })) {
                catalog.stop_requests.remove(&key);
            }
        });
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) { return; }
        let text = self.composer.read(cx).value().to_string();
        if let Some(command) = advanced::slash(&text) {
            match command {
                Ok((Action::State, _)) => {
                    self.advanced_panel = true;
                    self.refresh_advanced(true, cx);
                    self.composer.update(cx, |editor, cx| editor.set_value("", window, cx));
                    self.advanced_notice = Some("Remote commands: /model provider/model · /thinking level · /name title · /compact · /files [folder] · /git · /git-history · /git-diff · /git-branches · /session · /resume · /tree · /fork · /new · /export · /quit".into());
                }
                Ok((action @ (Action::SessionNew | Action::SessionExport | Action::SessionClose), _)) if self.advanced_allowed(action, cx) => {
                    if let Some(id) = self.current_remote_session_id(cx) {
                        self.advanced_panel = true;
                        let label = match action {
                            Action::SessionNew => "Start a new conversation in the original runtime?",
                            Action::SessionExport => "Write a new Markdown export to the original project directory?",
                            _ => "Gracefully close the original agent, not just this tab?",
                        };
                        self.prepare_session_action(action,id,None,label.to_owned(),cx);
                        self.composer.update(cx, |editor, cx| editor.set_value("", window, cx));
                    }
                }
                Ok((action, value)) if self.advanced_allowed(action, cx) => {
                    self.slash_inflight = Some(text);
                    if matches!(action, Action::SessionHistory | Action::SessionTree) { self.advanced_panel = true; }
                    let project_tool = match action {
                        Action::Files => Some(LayoutTool::Files),
                        Action::GitLog => Some(LayoutTool::History),
                        Action::GitStatus | Action::GitDiff | Action::GitBranches => Some(LayoutTool::Git),
                        _ => None,
                    };
                    if let Some(tool) = project_tool {
                        self.project_section = tool;
                        if action == Action::GitBranches { self.select_native_branches(window, cx); }
                        else if action == Action::GitStatus { self.ensure_native_changes(window, cx); self.native_branches_selected = false; }
                        else if action == Action::GitLog { self.ensure_native_history(window, cx); }
                        cx.emit(OpenRemoteProject(tool));
                    }
                    self.run_advanced(action, value, window, cx);
                }
                Ok(_) => self.advanced_notice = Some("Command unavailable for this agent right now".into()),
                Err(error) => self.advanced_notice = Some(error.into()),
            }
            cx.notify();
            return;
        }
        if !prompt::valid_prompt(&text) { return; }
        let key = self.descriptor.request.key();
        let Some(source) = cx.global::<ExternalDiscovery>().target(&key) else { return; };
        let Ok(id) = prompt::request_id() else { return; };
        let full = cx.global::<ExternalDiscovery>().prompt_requests.len() >= 256
            && !cx.global::<ExternalDiscovery>().prompt_requests.contains_key(&key);
        if full { return; }
        cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            catalog.prompt_requests.insert(key.clone(), prompt::Submission::Pending(id.clone()));
        });
        cx.notify();
        let sent = text.clone();
        let worker_id = id.clone();
        let instance = key.instance.clone();
        let task = cx.background_executor().spawn(async move {
            prompt::submit(source, instance, worker_id, text).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let dispatched = result == Ok(prompt::Code::Dispatched);
            let expected = prompt::Submission::Pending(id.clone());
            let finished = prompt::Submission::finish(id, result);
            let _ = cx.update(|_, cx| cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
                if catalog.prompt_requests.get(&key) == Some(&expected) {
                    catalog.prompt_requests.insert(key, finished);
                }
            }));
            let _ = this.update_in(cx, |this, window, cx| {
                if dispatched && AsRef::<str>::as_ref(&this.composer.read(cx).value()) == sent.as_str() {
                    this.composer.update(cx, |state, cx| state.set_value("", window, cx));
                }
                cx.notify();
            });
        }).detach();
    }

    fn acknowledge(&mut self, cx: &mut Context<Self>) {
        let key = self.descriptor.request.key();
        cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            if matches!(catalog.prompt_requests.get(&key), Some(prompt::Submission::Uncertain(_))) {
                catalog.prompt_requests.remove(&key);
            }
        });
        cx.notify();
    }

    pub(crate) fn remote_session(&self, cx: &App) -> Option<advanced::RemoteSession> {
        let catalog = cx.try_global::<ExternalDiscovery>()?;
        let key = self.descriptor.request.key();
        let source = catalog.target(&key)?;
        Some(advanced::RemoteSession::new(source, key.instance, self.descriptor.machine.clone()))
    }

    pub fn request(&self) -> &ExternalAgentRequest {
        &self.descriptor.request
    }

    pub fn title(&self) -> SharedString {
        let instance = &self.descriptor.request.instance;
        let short = instance.chars().take(8).collect::<String>();
        SharedString::from(format!("{} · {short}", self.descriptor.title))
    }

    /// Sidebar and horizontal tabs use the same title and source state.
    /// A failed stream must not masquerade as a connected idle agent.
    pub fn navigation_title(&self, cx: &App) -> SharedString {
        let request = &self.descriptor.request;
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return self.title(); };
        let snapshot = catalog.sources.get(&request.workspace.source);
        let row = snapshot.and_then(|snapshot| snapshot.sessions.iter().find(|row| {
            row.instance_id == request.instance
        }));
        let model = row.and_then(|row| row.model.as_deref()).unwrap_or(&self.descriptor.title);
        let short = request.instance.chars().take(8).collect::<String>();
        let available = catalog.enabled() && catalog.supports_agent_tabs(&request.workspace.source)
            && snapshot.is_some_and(|snapshot| snapshot.state == super::State::Ready)
            && row.is_some_and(|row| row.process_state == super::ProcessState::Running);
        let failed = catalog.chats.get(&request.key()).is_some_and(|entry| matches!(entry.phase, chat_stream::Phase::Failed(_)));
        let suffix = if !available { " · Offline" } else if failed { " · Disconnected" } else { "" };
        SharedString::from(format!("{model} · {short}{suffix}"))
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn connect(&self, cx: &mut App) {
        if cx.try_global::<ExternalDiscovery>().is_some() {
            chat_stream::open(self.descriptor.request.key(), cx);
        }
    }

    /// Called on tab activation, never from discovery. Existing failed
    /// readers retain explicit reconnect semantics and their last transcript.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        self.selected = true;
        let key = self.descriptor.request.key();
        if cx.try_global::<ExternalDiscovery>().is_some_and(|catalog| {
            !catalog.chats.contains_key(&key) && catalog.can_open_agent(&self.descriptor.request)
        }) {
            self.connect(cx);
        }
        self.refresh_advanced(false, cx);
    }

    pub fn was_selected(&self) -> bool { self.selected }

    pub fn navigation_working(&self, cx: &App) -> bool {
        cx.try_global::<ExternalDiscovery>().is_some_and(|catalog| {
            if let Some(entry) = catalog.chats.get(&self.descriptor.request.key())
                && entry.phase == chat_stream::Phase::Live
            {
                return self.working(cx);
            }
            catalog.navigation_working(&self.descriptor.request)
        })
    }

    pub fn disconnect(&self, cx: &mut App) {
        let key = self.descriptor.request.key();
        if cx.try_global::<ExternalDiscovery>().is_none() { return; }
        chat_stream::close(&key, cx);
        // Closing a viewer does not cancel a prompt already submitted.
        // Retain pending and uncertain requests across closing/reopening.
        cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            if matches!(catalog.prompt_requests.get(&key), Some(prompt::Submission::Received(_))) {
                catalog.prompt_requests.remove(&key);
            }
            if matches!(catalog.stop_requests.get(&key), Some(prompt::StopState::Refused(_))) {
                catalog.stop_requests.remove(&key);
            }
        });
    }

    pub fn working(&self, cx: &App) -> bool {
        cx.try_global::<ExternalDiscovery>()
            .and_then(|catalog| catalog.chats.get(&self.descriptor.request.key()))
            .is_some_and(|entry| {
                entry.phase == chat_stream::Phase::Live
                    && entry.transcript.as_ref().is_some_and(|history| history.status == chat_stream::Status::Working)
            })
    }
}

impl ExternalAgentView {
    fn project_dirty(&self, cx: &App) -> bool {
        self.project_file.as_ref().is_some_and(|file| AsRef::<str>::as_ref(&self.project_editor.read(cx).value()) != file.text.as_str())
    }

    pub(crate) fn request_new_agent(&mut self, cx: &mut Context<Self>) {
        self.advanced_panel = true;
        self.confirm_launch = self.advanced_allowed(Action::Launch, cx);
        self.refresh_advanced(false, cx);
        cx.notify();
    }

    fn advanced_allowed(&self, action: Action, cx: &App) -> bool {
        if self.advanced_busy || self.advanced_loading || self.advanced_error.is_some() || !self.sending_enabled
            || (matches!(action, Action::Files | Action::ReadFile) && self.project_dirty(cx)) { return false; }
        let key = self.descriptor.request.key();
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return false; };
        let live = catalog.chats.get(&key).is_some_and(|entry| entry.phase == chat_stream::Phase::Live);
        live && catalog.target(&key).is_some()
            && self.advanced.as_ref().is_some_and(|state| state.permits(action))
            && (!action.mutates() || self.can_send(cx))
    }

    /// Refresh only selected readers during the existing discovery poll.
    fn refresh_advanced(&mut self, force: bool, cx: &mut Context<Self>) {
        let interval = if self.working(cx) || self.advanced_busy || self.advanced.as_ref().is_some_and(|s| s.dialog.is_some() || s.host_prompt.is_some() || s.session_operation.as_ref().is_some_and(|op| matches!(op.status.as_str(), "accepted" | "running"))) { 3 } else { 15 };
        if !self.selected || self.advanced_loading || self.advanced_busy || self.dialog_responding || (!force && self.advanced_checked.is_some_and(|at| at.elapsed() < Duration::from_secs(interval))) {
            return;
        }
        let key = self.descriptor.request.key();
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return; };
        if !catalog.chats.get(&key).is_some_and(|entry| entry.phase == chat_stream::Phase::Live) { return; }
        let Some(source) = catalog.target(&key) else { return; };
        self.advanced_checked = Some(Instant::now());
        self.advanced_loading = true;
        let dialog_epoch = self.dialog_epoch;
        let task = cx.background_executor().spawn(async move { advanced::request(source, key.instance, Action::State, None).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.advanced_loading = false;
                if this.dialog_epoch != dialog_epoch {
                    this.refresh_advanced(true,cx);
                    cx.notify();
                    return;
                }
                match result.and_then(|value| serde_json::from_value(value).map_err(|error| format!("Invalid remote state: {error}"))) {
                    Ok(state) => { this.adopt_advanced(state); }
                    Err(error) => this.advanced_error = Some(error),
                }
                cx.notify();
            });
        }).detach();
    }

    fn run_advanced(&mut self, action: Action, value: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.advanced_allowed(action, cx) { return; }
        let key = self.descriptor.request.key();
        let Some(source) = cx.global::<ExternalDiscovery>().target(&key) else { return; };
        self.advanced_busy = true;
        self.compacting = action == Action::Compact;
        self.advanced_notice = Some("Requesting operation on original host…".into());
        self.confirm_launch = false;
        self.confirm_compact = false;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = advanced::request(source.clone(), key.instance.clone(), action, value).await;
            let state = if action.mutates() && !action.replaces_session() {
                advanced::request(source, key.instance, Action::State, None).await.ok().and_then(|data| serde_json::from_value::<advanced::State>(data).ok())
            } else { None };
            (result, state)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (result, state) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.advanced_busy = false;
                this.compacting = false;
                if action.mutates() && !action.replaces_session() {
                    if let Some(state) = state { this.adopt_advanced(state); }
                    else { this.advanced_error = Some("Could not refresh original agent state".into()); }
                    this.advanced_checked = Some(Instant::now());
                }
                let slash = this.slash_inflight.take();
                match result {
                    Ok(data) => {
                        if slash.as_ref().is_some_and(|sent| AsRef::<str>::as_ref(&this.composer.read(cx).value()) == sent.as_str()) {
                            this.composer.update(cx, |editor, cx| editor.set_value("", window, cx));
                        }
                        if action.session_lifecycle() && let Some(state) = &mut this.advanced {
                            // A lifecycle receipt confirms admission only; block another mutation until the host reports completion or retires the instance.
                            if data.get("pending").and_then(serde_json::Value::as_bool) == Some(true) && (action.replaces_session() || state.session_operation.is_none()) {
                                state.session_operation = Some(advanced::SessionOperation { action: format!("{action:?}"), status: "accepted".into(), message: None });
                            }
                        }
                        this.advanced_notice = Some(match action {
                            Action::Launch => if data.get("platform").and_then(serde_json::Value::as_str) == Some("win32") { "New Windows console requested. The agent will appear when its bridge registers.".into() } else { format!("Persistent agent requested. It will appear when its bridge registers. Terminal: tmux attach -t {}", data.get("session").and_then(serde_json::Value::as_str).unwrap_or("unknown")) },
                            Action::SessionNew | Action::SessionResume | Action::SessionFork => "Session change accepted. Select the replacement agent when it appears; the old tab keeps its transcript.".into(),
                            Action::SessionClose => "Shutdown requested. The original runtime will close if its owner accepts.".into(),
                            Action::SessionNavigate => "Tree navigation requested. Check the host operation status below.".into(),
                            Action::SessionExport => format!("Conversation exported on the original host: {}", data.get("file").and_then(serde_json::Value::as_str).unwrap_or("unknown")),
                            Action::SessionHistory | Action::SessionTree => "Session information received from the original host.".into(),
                            Action::Compact => "Compaction completed on the original agent.".into(),
                            _ => "Operation completed on the original host.".into(),
                        });
                        match action {
                            Action::SessionHistory => {
                                match serde_json::from_value(data) {
                                    Ok(page) => { this.session_history = Some(page); this.session_tree = None; }
                                    Err(error) => this.advanced_notice = Some(format!("Invalid session history: {error}")),
                                }
                            }
                            Action::SessionTree => {
                                match serde_json::from_value(data) {
                                    Ok(page) => { this.session_tree = Some(page); this.session_history = None; }
                                    Err(error) => this.advanced_notice = Some(format!("Invalid session tree: {error}")),
                                }
                            }
                            Action::SessionNavigate => { this.session_tree = None; }
                            Action::Files => {
                                this.project_directory = serde_json::from_value(data).ok();
                                this.project_text = None;
                                this.project_file = None;
                            }
                            Action::ReadFile | Action::WriteFile => {
                                this.project_file = serde_json::from_value::<advanced::FileText>(data).ok();
                                if let Some(file) = &this.project_file {
                                    let text = file.text.clone();
                                    this.project_editor.update(cx, |editor, cx| editor.set_value(text.as_str(), window, cx));
                                }
                                this.project_text = None;
                            }
                            Action::GitStatus | Action::GitLog | Action::GitDiff | Action::GitBranches | Action::GitStage | Action::GitUnstage => {
                                this.project_text = serde_json::from_value::<advanced::TextResult>(data).ok().map(|result| result.text);
                            }
                            _ => {}
                        }
                    }
                    Err(error) => {
                        this.advanced_notice = Some(if action.mutates() {
                            format!("{error}. Inspect the original agent before repeating a mutation.")
                        } else { error });
                    }
                }
                if action.session_lifecycle() {
                    this.refresh_advanced(true, cx);
                }
                cx.notify();
            });
        }).detach();
    }

    fn reply_dialog(&mut self, id: String, value: Option<serde_json::Value>, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_responding || self.advanced_error.is_some() || !self.sending_enabled || !self.advanced.as_ref().is_some_and(|state|
            state.enabled && state.dialog.as_ref().is_some_and(|dialog| dialog.id == id)) { return; }
        let key = self.descriptor.request.key();
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return; };
        if !catalog.chats.get(&key).is_some_and(|entry| entry.phase == chat_stream::Phase::Live) { return; }
        let Some(source) = catalog.target(&key) else { return; };
        let payload = match value {
            Some(value) => serde_json::json!({"id":id,"value":value}),
            None => serde_json::json!({"id":id,"cancel":true}),
        }.to_string();
        self.dialog_responding = true;
        self.dialog_epoch = self.dialog_epoch.wrapping_add(1);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            advanced::request(source, key.instance, Action::DialogAnswer, Some(payload)).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.dialog_responding = false;
                this.dialog_epoch = this.dialog_epoch.wrapping_add(1);
                match result {
                    Ok(_) => {
                        if let Some(state) = &mut this.advanced { state.dialog = None; }
                        this.dialog_input_id = None;
                        this.dialog_cursor = 0;
                        this.form_draft = None;
                        this.dialog_input.update(cx, |input, cx| input.set_value("", window, cx));
                        this.advanced_notice = Some("Response accepted by the requesting extension".into());
                    }
                    Err(error) => this.advanced_notice = Some(error),
                }
                this.refresh_advanced(true, cx);
                cx.notify();
            });
        }).detach();
    }

    fn submit_question_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.advanced.as_ref().and_then(|s| s.dialog.as_ref()) else { return; };
        if dialog.kind == "form" {
            let id = dialog.id.clone();
            self.form_save_text(&id,window,cx);
            return;
        }
        if dialog.kind != "ask" || !dialog.custom || self.dialog_input_id.as_deref() != Some(dialog.id.as_str()) { return; }
        let id = dialog.id.clone();
        let text = self.dialog_input.read(cx).value().to_string();
        if !text.trim().is_empty() { self.reply_dialog(id,Some(serde_json::json!({"text":text})),window,cx); }
    }

    fn open_question_text(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog_input_id = Some(id);
        self.dialog_input.update(cx, |input,cx| { input.set_value("",window,cx); input.focus(window,cx); });
        cx.notify();
    }

    fn remote_question_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.selected || self.dialog_responding || !self.sending_enabled || self.advanced_error.is_some() ||
            !self.focus.contains_focused(window,cx) || key.modifiers.platform || key.modifiers.control || key.modifiers.alt { return false; }
        let Some(dialog) = self.advanced.as_ref().filter(|s| s.enabled).and_then(|s| s.dialog.as_ref()).filter(|d| d.kind == "ask" || d.kind == "form") else { return false; };
        let id = dialog.id.clone();
        if dialog.kind == "form" { return self.form_key(&id,key,window,cx); }
        if self.dialog_input_id.as_deref() == Some(id.as_str()) {
            if key.key == "escape" { self.dialog_input_id = None; self.focus.focus(window,cx); cx.notify(); return true; }
            return false;
        }
        let count = dialog.options.len();
        let n = count + usize::from(dialog.custom);
        if n == 0 { return false; }
        let pick = match key.key.as_str() {
            "up" => { self.dialog_cursor = (self.dialog_cursor.min(n-1)+n-1)%n; cx.notify(); return true; }
            "down" => { self.dialog_cursor = (self.dialog_cursor.min(n-1)+1)%n; cx.notify(); return true; }
            "enter" => self.dialog_cursor.min(n-1),
            "1" | "2" | "3" | "4" | "5" => key.key.parse::<usize>().unwrap_or(1)-1,
            _ => return false,
        };
        if pick < count { self.reply_dialog(id,Some(serde_json::json!({"option":pick})),window,cx); }
        else if pick == count && dialog.custom { self.open_question_text(id,window,cx); }
        else { return false; }
        true
    }

    fn native_question_card(&self, dialog: &advanced::PendingDialog, enabled: bool, cx: &Context<Self>) -> Div {
        let id = dialog.id.clone();
        let editing = self.dialog_input_id.as_deref() == Some(id.as_str());
        let mut body = v_flex().gap_1();
        if editing {
            body = body.child(div().w_full().px_3().py_2().rounded_lg().bg(ui::well()).border_1().border_color(ui::border_strong())
                .child(Input::new(&self.dialog_input).appearance(false)))
                .child(h_flex().justify_end().gap_2()
                    .child(Button::new("remote-question-back").ghost().small().label("Back").on_click(cx.listener(|this,_,window,cx| {
                        this.dialog_input_id = None; this.focus.focus(window,cx); cx.notify();
                    })))
                    .child(Button::new("remote-question-submit").primary().small().label("Submit")
                        .disabled(!enabled || self.dialog_input.read(cx).value().trim().is_empty())
                        .on_click(cx.listener(|this,_,window,cx| this.submit_question_text(window,cx)))));
        } else {
            let count = dialog.options.len();
            for (index, label) in dialog.options.iter().enumerate().map(|(i,label)|(i,label.clone()))
                .chain(dialog.custom.then_some((count,"Type your answer".to_owned()))) {
                let custom = index == count;
                let description = if custom { "Answer in your own words".to_owned() } else { dialog.descriptions.get(index).cloned().unwrap_or_default() };
                let selected = self.dialog_cursor == index;
                let id = id.clone();
                body = body.child(h_flex().id(("remote-question-option",index)).relative().w_full().gap_3().px_3().py_2().rounded_lg()
                    .text_size(rems(13. / 16.)).text_color(ui::fg())
                    .when(selected, |row| row.bg(ui::surface_hover()).child(div().absolute().left_0().top_1().bottom_1().w(px(2.)).rounded_full().bg(ui::accent())))
                    .child(v_flex().flex_1().min_w_0().gap_0p5().child(div().child(label))
                        .when(!description.is_empty(), |d| d.child(div().text_xs().text_color(ui::muted()).whitespace_normal().child(description))))
                    .child(ui::kbd(format!("{}",index+1)))
                    .when(enabled, |row| row.cursor_pointer().hover(|s| s.bg(ui::surface_hover())).on_click(cx.listener(move |this,_,window,cx| {
                        if custom { this.open_question_text(id.clone(),window,cx); }
                        else { this.reply_dialog(id.clone(),Some(serde_json::json!({"option":index})),window,cx); }
                    })))
                    .when(!enabled, |row| row.opacity(0.5)));
            }
        }
        let card = v_flex().w_full().gap_3().p_4().rounded_2xl().border_1().border_color(ui::accent().opacity(0.45)).bg(ui::surface()).shadow_lg()
            .child(h_flex().gap_2p5()
                .child(div().size(rems(28. / 16.)).flex_shrink_0().flex().items_center().justify_center().rounded_lg().bg(ui::accent().opacity(0.12)).child(Icon::new(IconName::ListTodo).small().text_color(ui::accent())))
                .child(div().flex_1().min_w_0().text_size(rems(14. / 16.)).font_weight(FontWeight::SEMIBOLD).text_color(ui::fg()).whitespace_normal().child(dialog.title.clone())))
            .child(body)
            .child(h_flex().gap_3().pt_2().border_t_1().border_color(ui::border()).text_size(rems(11. / 16.)).text_color(ui::muted())
                .child(if self.dialog_responding { "Sending answer…" } else if editing { "Enter to submit · Esc to go back" } else { "↑↓ navigate · Enter choose" })
                .child(div().flex_1()).child(ui::chip("Needs you",ui::warning())));
        div().mx_3().child(ui::pop_in(ElementId::Name(format!("remote-question-{}",dialog.id).into()),card))
    }

    fn active_form(&self, id: &str) -> Option<&advanced::PendingDialog> {
        if !self.selected || !self.list_live || !self.sending_enabled || self.dialog_responding || self.advanced_error.is_some() { return None; }
        self.advanced.as_ref().filter(|s| s.enabled)?.dialog.as_ref()
            .filter(|d| d.kind == "form" && d.id == id && self.form_draft.as_ref().is_some_and(|f| f.id == id && f.answers.len() == d.questions.len()))
    }

    fn form_choose(&mut self, id: &str, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.form_draft.as_ref().map(|f| f.step) else { return; };
        let Some(question) = self.active_form(id).and_then(|d| d.questions.get(step)).cloned() else { return; };
        if index == question.options.len() && question.custom {
            let previous = self.form_draft.as_ref().and_then(|f| f.answers.get(step)).and_then(|a| a.text.clone()).unwrap_or_default();
            self.dialog_input_id = Some(id.to_owned());
            self.dialog_input.update(cx, |input,cx| { input.set_value(previous.as_str(),window,cx); input.focus(window,cx); });
        } else if index < question.options.len() {
            if let Some(pick) = self.form_draft.as_mut().and_then(|f| f.answers.get_mut(step)) { pick.toggle(&question,index); }
            self.dialog_cursor = index;
            self.focus.focus(window,cx);
        }
        cx.notify();
    }

    fn form_save_text(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.form_draft.as_ref().map(|f| f.step) else { return; };
        let Some(question) = self.active_form(id).and_then(|d| d.questions.get(step)).cloned() else { return; };
        if !question.custom || self.dialog_input_id.as_deref() != Some(id) { return; }
        let text = self.dialog_input.read(cx).value().to_string();
        if text.trim().is_empty() || text.encode_utf16().count() > 1500 || text.contains('\0') { return; }
        if let Some(pick) = self.form_draft.as_mut().and_then(|f| f.answers.get_mut(step)) {
            if !question.multi { pick.options.clear(); }
            pick.text = Some(text);
        }
        self.dialog_input_id = None;
        self.focus.focus(window,cx);
        cx.notify();
    }

    fn form_remove_text(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.active_form(id).is_none() { return; }
        if let Some(form) = &mut self.form_draft { form.answers[form.step].text = None; }
        cx.notify();
    }

    fn form_move(&mut self, id: &str, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.active_form(id) else { return; };
        let Some(form) = self.form_draft.as_ref() else { return; };
        let step = form.step;
        let count = dialog.questions.len();
        if self.dialog_input_id.is_some() { return; }
        if forward {
            if !form.answers[step].valid(&dialog.questions[step]) { return; }
            if step + 1 == count {
                if form.answers.iter().zip(&dialog.questions).all(|(a,q)| a.valid(q)) {
                    let payload = serde_json::json!({"answers":form.answers});
                    if payload.to_string().len() > 24000 {
                        self.advanced_notice = Some("Response exceeds the form size limit".into());
                        cx.notify();
                        return;
                    }
                    self.reply_dialog(id.to_owned(),Some(payload),window,cx);
                }
                return;
            }
        } else if step == 0 { return; }
        if let Some(form) = &mut self.form_draft { form.step = if forward {step + 1} else {step - 1}; }
        self.dialog_cursor = 0;
        self.focus.focus(window,cx);
        cx.notify();
    }

    fn form_key(&mut self, id: &str, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(form) = self.form_draft.as_ref() else { return false; };
        let Some(q) = self.active_form(id).and_then(|d| d.questions.get(form.step)) else { return false; };
        if self.dialog_input_id.as_deref() == Some(id) {
            if key.key == "escape" { self.dialog_input_id = None; self.focus.focus(window,cx); cx.notify(); return true; }
            return false;
        }
        let n = q.options.len() + usize::from(q.custom);
        if n == 0 { return false; }
        let pick = match key.key.as_str() {
            "up" => { self.dialog_cursor = (self.dialog_cursor.min(n-1)+n-1)%n; cx.notify(); return true; }
            "down" => { self.dialog_cursor = (self.dialog_cursor.min(n-1)+1)%n; cx.notify(); return true; }
            "left" => { self.form_move(id,false,window,cx); return true; }
            "right" => { self.form_move(id,true,window,cx); return true; }
            "enter" | "space" => self.dialog_cursor.min(n-1),
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => key.key.parse::<usize>().unwrap_or(1)-1,
            _ => return false,
        };
        if pick >= n { return false; }
        self.form_choose(id,pick,window,cx);
        true
    }

    fn native_form_card(&self, dialog: &advanced::PendingDialog, enabled: bool, cx: &Context<Self>) -> Div {
        let Some(form) = self.form_draft.as_ref().filter(|f| f.id == dialog.id) else { return div(); };
        let Some(q) = dialog.questions.get(form.step) else { return div(); };
        let Some(answer) = form.answers.get(form.step) else { return div(); };
        let id = dialog.id.clone();
        let editing = self.dialog_input_id.as_deref() == Some(id.as_str());
        let mut body = v_flex().gap_1();
        if editing {
            let save_id = id.clone();
            body = body.child(div().w_full().px_3().py_2().rounded_lg().bg(ui::well()).border_1().border_color(ui::border_strong())
                .child(Input::new(&self.dialog_input).appearance(false)))
                .child(h_flex().justify_end().gap_2()
                    .child(Button::new("remote-form-text-back").ghost().small().label("Back").on_click(cx.listener(|this,_,window,cx| {
                        this.dialog_input_id = None; this.focus.focus(window,cx); cx.notify();
                    })))
                    .child(Button::new("remote-form-text-save").primary().small().label("Save answer")
                        .disabled(!enabled || self.dialog_input.read(cx).value().trim().is_empty())
                        .on_click(cx.listener(move |this,_,window,cx| this.form_save_text(&save_id,window,cx)))));
        } else {
            for (index,label) in q.options.iter().enumerate().map(|(i,l)|(i,l.clone()))
                .chain(q.custom.then_some((q.options.len(), "Type your answer".to_owned()))) {
                let custom = index == q.options.len();
                let checked = if custom { answer.text.is_some() } else { answer.options.contains(&index) };
                let description = if custom { answer.text.clone().unwrap_or_else(||"Answer in your own words".to_owned()) } else { q.descriptions.get(index).cloned().unwrap_or_default() };
                let marker = if q.multi { if checked {"☑"} else {"☐"} } else if checked {"◉"} else {"○"};
                let row_id = id.clone();
                body = body.child(h_flex().id(("remote-form-option",index)).relative().w_full().gap_3().px_3().py_2().rounded_lg()
                    .text_size(rems(13. / 16.)).text_color(ui::fg())
                    .when(self.dialog_cursor == index, |row| row.bg(ui::surface_hover()).child(div().absolute().left_0().top_1().bottom_1().w(px(2.)).rounded_full().bg(ui::accent())))
                    .child(div().text_color(if checked {ui::accent()} else {ui::muted()}).child(marker))
                    .child(v_flex().flex_1().min_w_0().gap_0p5().child(div().whitespace_normal().child(label))
                        .when(!description.is_empty(), |d| d.child(div().text_xs().text_color(ui::muted()).whitespace_normal().child(description))))
                    .when(index < 9, |row| row.child(ui::kbd(format!("{}",index+1))))
                    .when(enabled, |row| row.cursor_pointer().hover(|s| s.bg(ui::surface_hover())).on_click(cx.listener(move |this,_,window,cx| this.form_choose(&row_id,index,window,cx))))
                    .when(!enabled, |row| row.opacity(0.5)));
            }
            if answer.text.is_some() {
                let remove_id = id.clone();
                body = body.child(Button::new("remote-form-remove-text").ghost().small().label("Remove custom answer").disabled(!enabled)
                    .on_click(cx.listener(move |this,_,_,cx| this.form_remove_text(&remove_id,cx))));
            }
        }
        let prev_id = id.clone();
        let next_id = id.clone();
        let cancel_id = id.clone();
        let last = form.step + 1 == dialog.questions.len();
        let buttons = h_flex().gap_2().justify_end()
            .when(dialog.cancellable, |row| row.child(Button::new("remote-form-cancel").ghost().small().label("Cancel").disabled(!enabled)
                .on_click(cx.listener(move |this,_,window,cx| this.reply_dialog(cancel_id.clone(),None,window,cx)))))
            .child(div().flex_1())
            .child(Button::new("remote-form-prev").ghost().small().label("Back").disabled(!enabled || editing || form.step == 0)
                .on_click(cx.listener(move |this,_,window,cx| this.form_move(&prev_id,false,window,cx))))
            .child(Button::new("remote-form-next").primary().small().label(if last {"Submit"} else {"Next"}).disabled(!enabled || editing || !answer.valid(q))
                .on_click(cx.listener(move |this,_,window,cx| this.form_move(&next_id,true,window,cx))));
        let card = v_flex().w_full().gap_3().p_4().rounded_2xl().border_1().border_color(ui::accent().opacity(0.45)).bg(ui::surface()).shadow_lg()
            .child(h_flex().gap_2p5()
                .child(div().size(rems(28. / 16.)).flex_shrink_0().flex().items_center().justify_center().rounded_lg().bg(ui::accent().opacity(0.12)).child(Icon::new(IconName::ListTodo).small().text_color(ui::accent())))
                .child(v_flex().flex_1().min_w_0().gap_1()
                    .child(div().text_xs().text_color(ui::muted()).child(format!("{} · {} of {}",dialog.title,form.step+1,dialog.questions.len())))
                    .child(div().text_size(rems(14. / 16.)).font_weight(FontWeight::SEMIBOLD).text_color(ui::fg()).whitespace_normal().child(q.title.clone()))))
            .when(!dialog.message.is_empty(), |d| d.child(div().text_sm().text_color(ui::muted()).whitespace_normal().child(dialog.message.clone())))
            .when(q.multi, |d| d.child(div().text_xs().text_color(ui::muted()).child("Select any number of options")))
            .child(body).child(buttons)
            .child(h_flex().gap_3().pt_2().border_t_1().border_color(ui::border()).text_size(rems(11. / 16.)).text_color(ui::muted())
                .child(if self.dialog_responding {"Sending answer…"} else if editing {"Enter save · Esc back"} else {"↑↓ navigate · Enter select · ←→ questions"})
                .child(div().flex_1()).child(ui::chip("Needs you",ui::warning())));
        div().mx_3().child(ui::pop_in(ElementId::Name(format!("remote-question-{}",dialog.id).into()),card))
    }

    fn dialog_panel(&self, live: bool, cx: &Context<Self>) -> Option<Div> {
        let state = self.advanced.as_ref()?;
        let mut panel = v_flex().gap_1().mx_3().p_3().rounded_lg().border_1().border_color(ui::border()).bg(ui::surface());
        if let Some(dialog) = &state.dialog {
            let enabled = live && self.sending_enabled && state.enabled && !self.dialog_responding && self.advanced_error.is_none();
            if dialog.kind == "ask" { return Some(self.native_question_card(dialog,enabled,cx)); }
            if dialog.kind == "form" { return Some(self.native_form_card(dialog,enabled,cx)); }
            panel = panel.child(div().font_weight(FontWeight::MEDIUM).child(dialog.title.clone()))
                .child(div().text_sm().child(dialog.message.clone()))
                .child(div().text_xs().text_color(ui::muted()).child("Remote extension request · review before responding"));
            let id = dialog.id.clone();
            let mut buttons = h_flex().gap_1().flex_wrap();
            match dialog.kind.as_str() {
                "confirm" => {
                    for (label, answer) in [("Allow", true), ("Deny", false)] {
                        let id = id.clone();
                        buttons = buttons.child(Button::new(SharedString::from(format!("dialog-{label}"))).small().ghost()
                            .label(label).disabled(!enabled).on_click(cx.listener(move |this, _, window, cx| {
                                this.reply_dialog(id.clone(), Some(answer.into()), window, cx);
                            })));
                    }
                }
                "select" => {
                    for (index, option) in dialog.options.iter().enumerate() {
                        let id = id.clone();
                        let option = option.clone();
                        buttons = buttons.child(Button::new(SharedString::from(format!("dialog-option-{index}"))).small().ghost()
                            .label(option.clone()).disabled(!enabled).on_click(cx.listener(move |this, _, window, cx| {
                                this.reply_dialog(id.clone(), Some(option.clone().into()), window, cx);
                            })));
                    }
                }
                "input" => {
                    let started = self.dialog_input_id.as_deref() == Some(dialog.id.as_str());
                    if started {
                        panel = panel.child(Input::new(&self.dialog_input).small());
                        let id = id.clone();
                        buttons = buttons.child(Button::new("dialog-respond").small().ghost().label("Respond").disabled(!enabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let value = this.dialog_input.read(cx).value().to_string();
                                this.reply_dialog(id.clone(), Some(value.into()), window, cx);
                            })));
                    } else {
                        let id = id.clone();
                        buttons = buttons.child(Button::new("dialog-start-input").small().ghost().label("Enter response").disabled(!enabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dialog_input.update(cx, |input, cx| input.set_value("", window, cx));
                                this.dialog_input_id = Some(id.clone());
                                cx.notify();
                            })));
                    }
                }
                _ => {}
            }
            panel = panel.child(buttons.child(Button::new("dialog-cancel").small().ghost().label("Cancel").disabled(!enabled)
                .on_click(cx.listener(move |this, _, window, cx| this.reply_dialog(id.clone(), None, window, cx)))));
        } else if let Some(prompt) = &state.host_prompt {
            panel = panel.child(div().text_sm().text_color(ui::warning()).child(format!("Original terminal is awaiting {}: {}", prompt.kind, prompt.title.as_deref().unwrap_or("User input"))))
                .child(div().text_xs().text_color(ui::muted()).child("Respond in the original terminal. This host dialog does not expose remote replies."));
        } else { return None; }
        Some(div().child(panel))
    }

    fn adopt_advanced(&mut self, state: advanced::State) {
        if let Some(previous) = &self.advanced
            && previous.model == state.model && previous.effort != state.effort {
            self.effort_from = effort_motion_fraction(&previous.levels, previous.effort.as_deref().unwrap_or("off"));
            self.effort_moved_at = Some(Instant::now());
            self.effort_moves += 1;
        }
        if self.advanced.as_ref().and_then(|s| s.dialog.as_ref()).map(|d| &d.id) != state.dialog.as_ref().map(|d| &d.id) {
            self.dialog_cursor = 0;
            self.dialog_input_id = None;
            self.form_draft = state.dialog.as_ref().filter(|d| d.kind == "form" && !d.questions.is_empty() && d.questions.len() <= 8)
                .map(|d| FormDraft::new(d.id.clone(),d.questions.len()));
        }
        self.advanced = Some(state);
        self.advanced_error = None;
    }

    fn ordered_remote_models(&self) -> Vec<ModelInfo> {
        let Some(state) = &self.advanced else { return Vec::new(); };
        let mut models = state.models.iter().map(|m| ModelInfo {
            provider: m.provider.clone(), id: m.id.clone(), name: m.name.clone(), reasoning: m.reasoning,
            context_window: m.context_window.unwrap_or_else(|| if state.model.as_deref() == Some(m.key().as_str()) {
                state.context.as_ref().and_then(|c| c.context_window).unwrap_or(0)
            } else { 0 }), images: false,
        }).collect::<Vec<_>>();
        gentle_core::profiles::sort_like_shell(&mut models, |m| (m.provider.clone(),m.id.clone()), state.model.as_deref(), None);
        models
    }

    fn filtered_remote_models(&self, cx: &App) -> Vec<ModelInfo> {
        let query = self.model_search.read(cx).value().trim().to_lowercase();
        self.ordered_remote_models().into_iter().filter(|m| query.is_empty() || m.name.to_lowercase().contains(&query)
            || m.id.to_lowercase().contains(&query) || m.provider.to_lowercase().contains(&query)).collect()
    }

    fn set_model_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.model_picker_open == open { return; }
        self.model_picker_open = open;
        if open {
            self.effort_picker_open = false;
            self.context_expanded = false;
            self.model_cursor = 0;
            self.model_scroll.scroll_to_item(0);
            self.model_search.update(cx, |state,cx| { state.set_value("",window,cx); state.focus(window,cx); });
        } else {
            self.composer.update(cx, |state,cx| state.focus(window,cx));
        }
        cx.notify();
    }

    fn pick_remote_model(&mut self, model: ModelInfo, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_picker(false,window,cx);
        let key = format!("{}/{}", model.provider, model.id);
        if self.advanced.as_ref().and_then(|s| s.model.as_deref()) != Some(key.as_str()) {
            self.run_advanced(Action::SetModel,Some(key),window,cx);
        }
    }

    fn model_picker_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.model_picker_open || key.modifiers.platform || key.modifiers.control || key.modifiers.alt { return false; }
        let models = self.filtered_remote_models(cx);
        let n = models.len();
        let cursor = self.model_cursor.min(n.saturating_sub(1));
        match key.key.as_str() {
            "up" | "down" if n > 0 => {
                let next = if key.key == "up" { (cursor + n - 1) % n } else { (cursor + 1) % n };
                self.model_cursor = next;
                let headers = 1 + models[1..=next].iter().zip(&models[..next]).filter(|(a,b)| a.provider != b.provider).count();
                self.model_scroll.scroll_to_item(next + headers);
            }
            "enter" => { if let Some(model) = models.get(cursor) { self.pick_remote_model(model.clone(),window,cx); } }
            "escape" => self.set_model_picker(false,window,cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    fn model_control(&self, narrow: bool, cx: &Context<Self>) -> AnyElement {
        let state = self.advanced.as_ref();
        let selected = state.and_then(|s| s.model.as_deref()).unwrap_or(&self.descriptor.title);
        let all = self.ordered_remote_models();
        let current = all.iter().find(|m| format!("{}/{}",m.provider,m.id) == selected).cloned();
        let label = current.as_ref().map_or_else(|| selected.to_owned(), |m| m.name.clone());
        let dot = current.as_ref().map_or(ui::faint(), |m| ui::provider_color(&m.provider));
        let enabled = self.advanced_allowed(Action::SetModel, cx) || (self.model_picker_open && self.advanced_loading && !self.advanced_busy);
        let button = shared_model_button(label,dot,narrow,enabled);
        if !enabled { return button.into_any_element(); }
        let models = self.filtered_remote_models(cx);
        let cursor = self.model_cursor.min(models.len().saturating_sub(1));
        let search = self.model_search.clone();
        let scroll = self.model_scroll.clone();
        let weak = cx.entity().downgrade();
        let toggle = weak.clone();
        let has_any = !all.is_empty();
        Popover::new("model-picker").anchor(Anchor::BottomLeft).trigger(button)
            .open(self.model_picker_open).track_focus(&self.model_search.focus_handle(cx))
            .on_open_change(move |open,window,cx| { let _ = toggle.update(cx, |this,cx| this.set_model_picker(*open,window,cx)); })
            .w(rems(380. / 16.)).appearance(false)
            .content(move |_,_,cx| {
                let choose = weak.clone(); let sign_in = weak.clone();
                shared_model_picker_content(&models,current.as_ref(),cursor,&search,&scroll,if has_any {"No models match."} else {"No models reported by the original agent."},has_any,true,
                    Rc::new(move |pick,window,cx| { let _ = choose.update(cx, |this,cx| this.pick_remote_model(pick,window,cx)); }),
                    Rc::new(move |window,cx| { let _ = sign_in.update(cx, |this,cx| { this.set_model_picker(false,window,cx); cx.emit(OpenRemoteProviders); }); }),cx)
            }).into_any_element()
    }

    fn effort_control(&self, tiny: bool, cx: &Context<Self>) -> AnyElement {
        let current = self.advanced.as_ref().and_then(|s| s.effort.clone()).unwrap_or_else(|| "off".into());
        let levels = self.advanced.as_ref().map(|s| s.levels.clone()).unwrap_or_default();
        let enabled = self.advanced_allowed(Action::SetEffort,cx) && levels.len() > 1;
        // Keep the card mounted through the request so the confirmed change can glide.
        let button = shared_effort_button(&current,tiny,enabled || self.effort_picker_open);
        if !enabled && !self.effort_picker_open { return button.into_any_element(); }
        let fraction = effort_motion_fraction(&levels,&current);
        let from = if self.effort_moved_at.is_some_and(|at| at.elapsed() < effort_motion_duration()) { self.effort_from } else { fraction };
        let moves = self.effort_moves;
        let weak = cx.entity().downgrade(); let toggle = weak.clone();
        Popover::new("effort-popover").anchor(Anchor::BottomLeft).trigger(button)
            .open(self.effort_picker_open)
            .on_open_change(move |open,window,cx| { let _ = toggle.update(cx, |this,cx| {
                this.effort_picker_open = *open;
                if *open { this.set_model_picker(false,window,cx); this.context_expanded = false; }
                cx.notify();
            }); })
            .w(rems(effort_picker_width() / 16.)).appearance(false)
            .content(move |_,window,cx| {
                let weak = weak.clone();
                shared_effort_content(&levels,&current,from,moves,Rc::new(move |level,window,cx| {
                    let _ = weak.update(cx, |this,cx| {
                        if this.advanced.as_ref().and_then(|s| s.effort.as_deref()) != Some(level.as_str()) {
                            this.run_advanced(Action::SetEffort,Some(level),window,cx);
                        }
                    });
                }),window,cx)
            }).into_any_element()
    }

    fn plan_control(&self, cx: &Context<Self>) -> Option<AnyElement> {
        use gentle_core::usage::subscription::{provider_alias, reset_clock_label, window_display_label};
        let state = self.advanced.as_ref()?;
        let provider = state.model.as_deref()?.split('/').next()?;
        let mut limits = state.plan_limits.iter().filter(|l| l.provider == provider ||
            provider_alias(provider).is_some_and(|alias| provider_alias(&l.provider) == Some(alias))).collect::<Vec<_>>();
        if limits.is_empty() { return None; }
        limits.sort_by_key(|l| l.window_seconds.map(|s| s as u64).unwrap_or_else(|| match l.label.as_str() {"5h"=>18000,"week"|"7d"=>604800,_=>u64::MAX}));
        let now = crate::features::usage::now_ms();
        let rows = limits.iter().map(|l| PlanRow {
            label: window_display_label(&l.window()),
            reset: reset_clock_label(l.reset_at.and_then(|at| i64::try_from(at).ok()),now,crate::features::usage::local_offset_secs()),
            percent: l.percent.round().clamp(0.,100.) as i64,
        }).collect::<Vec<_>>();
        let percent = rows.iter().map(|row| row.percent).max().unwrap_or(0);
        let plan = limits.iter().find_map(|l| l.plan.clone());
        let status_line = limits.iter().find_map(|l| l.status.as_deref().filter(|s| *s != "ok")).map(str::to_owned)
            .or_else(|| limits.iter().filter_map(|l| l.fetched_at).max().and_then(|at| i64::try_from(at).ok()).map(|at| crate::features::usage::updated_ago(at,now)));
        let weak = cx.entity().downgrade();
        let see_all = Box::new(move |_: &mut Window, cx: &mut Context<gpui_kit::component::popover::PopoverState>| {
            let weak = weak.clone();
            Button::new("plan-see-all").ghost().xsmall().label("See all →")
                .on_click(cx.listener(move |state,_,window,cx| { state.dismiss(window,cx); let _ = weak.update(cx, |_,cx| cx.emit(OpenRemoteUsage)); })).into_any_element()
        });
        Some(shared_plan_limits(PlanChip {percent,plan,rows,status_line,fallback_line:None},Some(see_all)).into_any_element())
    }

    fn context_control(&self, percent: Option<f32>, cx: &Context<Self>) -> AnyElement {
        use gentle_core::transcript::format_tokens;
        let metrics = self.advanced.as_ref().and_then(|state| state.context.as_ref());
        let ring_rows = [
            ("used-tokens","Used tokens",metrics.and_then(|c| c.tokens).map(format_tokens)),
            ("context-window","Context window",metrics.and_then(|c| c.context_window).map(format_tokens)),
            ("usage","Usage",percent.map(|p| format!("{p:.0}%"))),
        ];
        let value = f64::from(percent.unwrap_or(0.));
        let color = if value >= 90. { ui::danger() } else if value >= 70. { ui::warning() } else if percent.is_some() { ui::success() } else { ui::muted() };
        let expanded = self.context_expanded;
        let compacting = self.compacting;
        let ready = self.advanced_allowed(Action::Compact,cx);
        let mut details = vec![("Conversation",self.descriptor.title.clone()),("Project",self.descriptor.request.workspace.cwd.clone()),("Backend",self.descriptor.machine.clone())];
        if let Some(state) = &self.advanced {
            if let Some(model) = &state.model { details.push(("Model",model.clone())); }
            if let Some(effort) = &state.effort { details.push(("Reasoning effort",effort.clone())); }
        }
        let stats = self.advanced.as_ref().and_then(|s| s.usage.as_ref()).map(|u| {
            let mut rows = vec![("Input tokens",format_tokens(u.input)),("Output tokens",format_tokens(u.output)),("Cache read",format_tokens(u.cache_read)),("Cache write",format_tokens(u.cache_write))];
            if let Some(cost) = u.cost { rows.push(("Reported cost (USD)",format!("${cost:.4}"))); } rows
        });
        let weak = cx.entity().downgrade(); let close = weak.clone();
        shared_external_context_popover(percent,color,compacting,cx,move || {
            let compact = weak.clone(); let toggle = weak.clone();
            shared_context_rows(&ring_rows,value,color,compacting,ready,None,expanded,&details,stats.as_deref(),stats.is_none(),
                Rc::new(move |window,cx| { let _ = compact.update(cx, |this,cx| this.run_advanced(Action::Compact,None,window,cx)); }),
                Rc::new(|_,_,_| {}),
                Rc::new(move |_,cx| { let _ = toggle.update(cx, |this,cx| { this.context_expanded = !this.context_expanded; cx.notify(); }); }))
        }).on_open_change(move |open,_,cx| { if !*open { let _ = close.update(cx, |this,cx| { this.context_expanded = false; cx.notify(); }); } }).into_any_element()
    }

    fn current_remote_session_id(&self, cx: &App) -> Option<String> {
        let key = self.descriptor.request.key();
        let catalog = cx.try_global::<ExternalDiscovery>()?;
        catalog.sources.get(&key.source)?.sessions.iter()
            .find(|row| row.instance_id == key.instance)
            .map(|row| row.session_id.clone())
    }

    fn prepare_session_action(&mut self, action: Action, session_id: String, target: Option<String>, label: String, cx: &mut Context<Self>) {
        if !self.advanced_allowed(action,cx) || self.current_remote_session_id(cx).as_deref() != Some(session_id.as_str()) { return; }
        let value = match target {
            Some(target) => serde_json::json!({"sessionId": session_id, "target": target}),
            None => serde_json::json!({"sessionId": session_id}),
        };
        self.session_confirm = Some((action,value.to_string(),label));
        cx.notify();
    }

    fn session_management_panel(&self, cx: &Context<Self>) -> Div {
        let can = |action| self.advanced_allowed(action,cx);
        let current = self.current_remote_session_id(cx);
        let mut panel = v_flex().gap_2().pt_2().border_t_1().border_color(ui::border())
            .child(div().font_weight(FontWeight::MEDIUM).text_sm().child("Session management"))
            .child(h_flex().flex_wrap().gap_1()
                .child(Button::new("remote-session-history").small().ghost().label("History / Resume")
                    .disabled(!can(Action::SessionHistory)).on_click(cx.listener(|this,_,window,cx| this.run_advanced(Action::SessionHistory,None,window,cx))))
                .child(Button::new("remote-session-tree").small().ghost().label("Tree / Fork")
                    .disabled(!can(Action::SessionTree)).on_click(cx.listener(|this,_,window,cx| this.run_advanced(Action::SessionTree,None,window,cx)))));
        let mut actions = h_flex().flex_wrap().gap_1();
        for (action,label,question) in [
            (Action::SessionNew,"New conversation","Start a new conversation in the original runtime?"),
            (Action::SessionExport,"Export Markdown","Write a new Markdown export to the original project's directory?"),
            (Action::SessionClose,"Close agent","Gracefully close the original agent, not just this tab?"),
        ] {
            let id = current.clone();
            actions = actions.child(Button::new(SharedString::from(format!("session-action-{action:?}"))).small().ghost().label(label)
                .disabled(!can(action) || id.is_none()).on_click(cx.listener(move |this,_,_,cx| {
                    if let Some(id)=&id { this.prepare_session_action(action,id.clone(),None,question.to_owned(),cx); }
                })));
        }
        panel = panel.child(actions);
        if let Some(page) = &self.session_history {
            let current_page = current.as_deref() == Some(page.session_id.as_str());
            let mut rows = v_flex().gap_1();
            for (index,row) in page.rows.iter().enumerate() {
                let id = page.session_id.clone(); let target = row.id.clone();
                let label = format!("Resume '{}' in the original runtime?",row.name);
                rows = rows.child(h_flex().gap_2().items_center().px_2().py_1().rounded_md().bg(ui::well())
                    .child(v_flex().flex_1().min_w_0().gap_0p5()
                        .child(div().text_sm().truncate().child(row.name.clone()))
                        .child(div().text_xs().text_color(ui::muted()).truncate().child(format!("{} · {} messages",row.modified,row.message_count))))
                    .child(Button::new(("remote-resume-row",index)).ghost().small()
                        .label(if row.current {"Current"} else if row.active {"Active"} else {"Resume"})
                        .disabled(!current_page || !can(Action::SessionResume) || row.active || row.current)
                        .on_click(cx.listener(move |this,_,_,cx| this.prepare_session_action(Action::SessionResume,id.clone(),Some(target.clone()),label.clone(),cx)))));
            }
            if page.rows.is_empty() { rows=rows.child(div().text_xs().text_color(ui::muted()).child("No saved sessions in this project")); }
            panel=panel.child(rows).child(self.session_pagination(Action::SessionHistory,page.offset,page.rows.len(),page.total,cx));
        }
        if let Some(page) = &self.session_tree {
            let current_page = current.as_deref() == Some(page.session_id.as_str());
            let mut rows = v_flex().gap_1();
            for (index,row) in page.rows.iter().enumerate() {
                let id = page.session_id.clone(); let target = row.id.clone();
                let fork_id = id.clone(); let fork_target = target.clone();
                let label = if row.role.is_empty() { row.kind.clone() } else { row.role.clone() };
                rows=rows.child(h_flex().gap_1().items_center().px_2().py_1().rounded_md()
                    .when(row.active, |d| d.bg(ui::well()))
                    .child(div().w(px((row.depth.min(6) * 6) as f32)).flex_shrink_0())
                    .child(v_flex().flex_1().min_w_0().gap_0p5()
                        .child(div().text_xs().text_color(if row.active {ui::accent()} else {ui::muted()}).child(if row.leaf {format!("{label} · Current")} else {label}))
                        .child(div().text_sm().truncate().child(if row.preview.is_empty() {row.id.clone()} else {row.preview.clone()})))
                    .child(Button::new(("remote-tree-row",index)).small().ghost().label("Go")
                        .disabled(!current_page || !can(Action::SessionNavigate) || row.leaf)
                        .on_click(cx.listener(move |this,_,_,cx| this.prepare_session_action(Action::SessionNavigate,id.clone(),Some(target.clone()),"Navigate to this conversation entry?".to_owned(),cx))))
                    .when(row.forkable, |d| d.child(Button::new(("remote-fork-row",index)).small().ghost().label("Fork")
                        .disabled(!current_page || !can(Action::SessionFork)).on_click(cx.listener(move |this,_,_,cx| this.prepare_session_action(Action::SessionFork,fork_id.clone(),Some(fork_target.clone()),"Fork a new conversation before this user message?".to_owned(),cx))))));
            }
            if page.rows.is_empty() { rows=rows.child(div().text_xs().text_color(ui::muted()).child("No conversation entries")); }
            panel=panel.child(rows).child(self.session_pagination(Action::SessionTree,page.offset,page.rows.len(),page.total,cx));
        }
        if let Some((action,value,label)) = &self.session_confirm {
            let action=*action; let value=value.clone();
            panel=panel.child(v_flex().gap_2().p_2().rounded_lg().border_1().border_color(ui::accent())
                .child(div().text_sm().whitespace_normal().child(label.clone()))
                .child(h_flex().gap_2().justify_end()
                    .child(Button::new("session-operation-cancel").small().ghost().label("Cancel")
                        .on_click(cx.listener(|this,_,_,cx| {this.session_confirm=None;cx.notify();})))
                    .child(Button::new("session-operation-confirm").small().primary().label("Confirm").disabled(!can(action))
                        .on_click(cx.listener(move |this,_,window,cx| {
                            this.session_confirm=None;
                            this.run_advanced(action,Some(value.clone()),window,cx);
                        })))));
        }
        if let Some(op)=self.advanced.as_ref().and_then(|state| state.session_operation.as_ref()) {
            panel=panel.child(div().text_xs().text_color(ui::muted()).child(format!("{}: {}{}",op.action,op.status,op.message.as_ref().map(|m|format!(" — {m}")).unwrap_or_default())));
        }
        panel
    }

    fn session_pagination(&self, action: Action, offset: usize, count: usize, total: usize, cx: &Context<Self>) -> Div {
        let previous=offset.saturating_sub(40); let next=offset.saturating_add(count);
        let enabled=self.advanced_allowed(action,cx);
        h_flex().gap_2().items_center()
            .child(Button::new("remote-session-prev").small().ghost().label("Previous").disabled(!enabled || offset==0)
                .on_click(cx.listener(move |this,_,window,cx| this.run_advanced(action,Some(serde_json::json!({"offset":previous}).to_string()),window,cx))))
            .child(div().flex_1().text_xs().text_color(ui::muted()).child(format!("{}–{} of {}",if count==0 {0} else {offset+1},next,total)))
            .child(Button::new("remote-session-next").small().ghost().label("Next").disabled(!enabled || next>=total || count==0)
                .on_click(cx.listener(move |this,_,window,cx| this.run_advanced(action,Some(serde_json::json!({"offset":next}).to_string()),window,cx))))
    }

    fn advanced_panel(&self, cx: &Context<Self>) -> Div {
        let can = |action| self.advanced_allowed(action, cx);
        let rename = can(Action::Rename);
        let compact = can(Action::Compact);
        let launch = can(Action::Launch);
        let command_summary = self.advanced.as_ref().map(|s| format!("Host commands: {}", s.commands.join(", "))).unwrap_or_else(|| "Advanced bridge unavailable · update the extension in Machines".into());
        let panel = v_flex().id("remote-actions-panel").max_h(rems(300. / 16.)).overflow_y_scroll().gap_2().px_3().py_2().border_t_1().border_color(ui::border())
            .child(h_flex().items_center().gap_2()
                .child(div().flex_1().text_sm().font_weight(FontWeight::MEDIUM).child("Remote actions"))
                .child(Button::new("advanced-refresh").ghost().xsmall().label("Refresh capabilities")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_advanced(true, cx)))))
            .child(h_flex().items_center().gap_2()
                .child(div().flex_1().text_xs().child("Read-only mode"))
                .child(Button::new("external-agent-enable-send").xsmall().ghost()
                    .label(if self.sending_enabled { "Off" } else { "On" })
                    .tooltip("Toggle read-only mode for this view")
                    .on_click(cx.listener(|this, _, _, cx| { this.sending_enabled = !this.sending_enabled; cx.notify(); }))))
            .child(h_flex().gap_1().items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&self.advanced_name).small()))
                .child(Button::new("remote-rename").ghost().small().label("Rename").disabled(!rename)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let name = this.advanced_name.read(cx).value().to_string();
                        this.run_advanced(Action::Rename, Some(name), window, cx);
                    }))))
            .child(h_flex().gap_1().flex_wrap().items_center()
                .child(Button::new("remote-compact").ghost().small().label(if self.confirm_compact { "Confirm compact" } else { "Compact" }).disabled(!compact)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.confirm_compact { this.run_advanced(Action::Compact, None, window, cx); }
                        else { this.confirm_compact = true; cx.notify(); }
                    })))
                .child(Button::new("remote-launch").ghost().small().label(if self.confirm_launch { "Confirm new agent" } else { "New agent" }).disabled(!launch)
                    .tooltip("Start a separate Gentle Shell TUI on the original host")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.confirm_launch { this.run_advanced(Action::Launch, None, window, cx); }
                        else { this.confirm_launch = true; cx.notify(); }
                    })))
                .child(Button::new("remote-refresh-usage").ghost().small().label("Refresh plan limits").disabled(!can(Action::RefreshUsage))
                    .on_click(cx.listener(|this, _, window, cx| this.run_advanced(Action::RefreshUsage, None, window, cx))))
                .child(Button::new("remote-open-files").ghost().small().label("Files")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_project_tool(LayoutTool::Files, window, cx);
                        cx.emit(OpenRemoteProject(LayoutTool::Files));
                    })))
                .child(Button::new("remote-open-git").ghost().small().label("Git")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_project_tool(LayoutTool::Git, window, cx);
                        cx.emit(OpenRemoteProject(LayoutTool::Git));
                    }))))
            .child(self.session_management_panel(cx))
            .child(div().text_xs().text_color(ui::muted()).child("Compatible remote dialogs appear in the chat. Other host prompts require the original terminal."))
            .child(div().text_xs().text_color(ui::faint()).truncate().child(command_summary));
        div().child(panel)
    }

    fn project_panel(&self, cx: &Context<Self>) -> Div {
        if self.project_section == LayoutTool::Agents {
            return div().size_full().min_h_0().children(self.native_agents.clone()).when(self.native_agents.is_none(), |d| d.child("Connect the original agent to access Agents"));
        }
        if self.project_section == LayoutTool::Engram {
            return div().size_full().min_h_0().children(self.native_memory.clone()).when(self.native_memory.is_none(), |d| d.child("Connect the original agent to access Engram"));
        }
        let files = self.advanced_allowed(Action::Files, cx);
        let git = self.advanced_allowed(Action::GitStatus, cx);
        let tool = self.project_section;
        let show_files = tool == LayoutTool::Files;
        let native_changes = self.native_changes.clone().filter(|_| tool == LayoutTool::Git);
        let native_refs = self.native_refs.clone().filter(|_| tool == LayoutTool::Git && self.native_branches_selected);
        let native_history = self.native_history.clone().filter(|_| tool == LayoutTool::History);
        let native_git = native_changes.is_some() || native_refs.is_some() || native_history.is_some();
        let dir = self.project_directory.as_ref();
        let title = self.descriptor.request.workspace.cwd.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("Project").to_owned();
        let mut panel = v_flex().id("remote-project-dock").size_full().min_h_0().min_w_0().gap_2()
            .child(h_flex().h(rems(40. / 16.)).px_3().gap_1()
                .child(Icon::new(IconName::Folder).small().text_color(ui::muted()))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(Button::new("remote-dock-refresh").ghost().xsmall().icon(Icon::new(IconName::RefreshCw))
                    .tooltip("Refresh remote project")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.project_section == LayoutTool::Files {
                            if let Some(view) = &this.native_files { view.update(cx, |view, cx| view.refresh(cx)); }
                            else { let path = this.project_directory.as_ref().map(|dir| dir.path.clone()).unwrap_or_default(); this.run_advanced(Action::Files, Some(path), window, cx); }
                        } else if this.project_section == LayoutTool::History {
                            if let Some(view) = &this.native_history { view.update(cx, |view, cx| view.reload(cx)); }
                            else { this.run_advanced(Action::GitLog, None, window, cx); }
                        } else if this.native_branches_selected {
                            if let Some(view) = &this.native_refs { view.update(cx, |view, cx| view.refresh(cx)); }
                        } else if this.native_changes.is_none() { this.run_advanced(Action::GitStatus, None, window, cx); }
                        else if let Some(view) = &this.native_changes { view.update(cx, |view, cx| view.refresh(cx)); }
                        this.refresh_advanced(true, cx);
                    }))))
            .child(h_flex().px_2().gap_1().children([
                (LayoutTool::Files, IconName::Folder, "Files"),
                (LayoutTool::Git, IconName::GitBranch, "Changes"),
                (LayoutTool::History, IconName::GitCommitHorizontal, "History"),
            ].into_iter().map(|(section, icon, label)| ui::sidebar_section_tab(icon, label, 0, tool == section)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_project_tool(section, window, cx);
                    cx.emit(OpenRemoteProject(section));
                })))))
            .when(show_files && self.native_files.is_none(), |d| d.child(h_flex().px_2().gap_1()
                .child(div().flex_1().min_w_0().child(Input::new(&self.project_query).small()))
                .child(Button::new("remote-new-file").ghost().xsmall().icon(Icon::new(IconName::FilePlus)).disabled(true).tooltip("New file unavailable"))
                .child(Button::new("remote-new-folder").ghost().xsmall().icon(Icon::new(IconName::FolderPlus)).disabled(true).tooltip("New folder unavailable"))))
            .when(!show_files && !native_git, |d| d.child(h_flex().px_2().gap_1().flex_wrap()
                .children([(Action::GitStatus, "Status"), (Action::GitLog, "History"), (Action::GitDiff, "Diff")].into_iter().map(|(action,label)| {
                    Button::new(SharedString::from(format!("remote-git-{label}"))).ghost().small().label(label).disabled(!git)
                        .on_click(cx.listener(move |this, _, window, cx| this.run_advanced(action, None, window, cx)))
                }))
                .child(Button::new("remote-commit").ghost().small().label("Commit").disabled(true))
                .child(Button::new("remote-branches").ghost().small().label("Branches").disabled(!git)
                    .on_click(cx.listener(|this, _, window, cx| this.run_advanced(Action::GitBranches, None, window, cx))))))
            .when(self.advanced.is_none() && !native_git && !(show_files && self.native_files.is_some()), |d| d.child(div().px_3().text_xs().text_color(ui::muted()).child("Connect and update the bridge to load remote project data.")));
        if show_files && let Some(files) = &self.native_files {
            return div().size_full().min_h_0().child(panel.child(div().flex_1().min_h_0().child(files.clone())));
        }
        if let Some(history) = native_history {
            return div().size_full().min_h_0().child(panel.child(div().flex_1().min_h_0().child(history)));
        }
        if let Some(changes) = native_changes {
            let branches = self.native_branches_selected;
            panel = panel.child(h_flex().px_2().gap_1().items_center()
                .child(ui::sidebar_section_tab(IconName::GitBranch, "Changes", 0, !branches)
                    .on_click(cx.listener(|this, _, window, cx| this.select_project_tool(LayoutTool::Git, window, cx))))
                .child(ui::sidebar_section_tab(IconName::GitGraph, "Branches", 0, branches)
                    .on_click(cx.listener(|this, _, window, cx| this.select_native_branches(window, cx)))));
            let view: AnyView = match native_refs { Some(refs) => refs.into(), None => changes.into() };
            return div().size_full().min_h_0().child(panel.child(div().flex_1().min_h_0().child(view)));
        }
        if show_files && let Some(dir) = dir {
            let parent = dir.path.rsplit_once('/').map_or("", |(p, _)| p).to_owned();
            let mut entries = v_flex().id("remote-file-list").max_h(rems(180. / 16.)).overflow_y_scroll().gap_1()
                .child(div().text_xs().text_color(ui::muted()).child(format!("/{}", dir.path)))
                .when(!dir.path.is_empty(), |d| d.child(Button::new("remote-parent").ghost().small().label("..").disabled(!files)
                    .on_click(cx.listener(move |this, _, window, cx| this.run_advanced(Action::Files, Some(parent.clone()), window, cx)))));
            let query = self.project_query.read(cx).value().to_string().to_lowercase();
            for item in &dir.entries {
                if !item.name.to_lowercase().contains(&query) { continue; }
                let path = if dir.path.is_empty() { item.name.clone() } else { format!("{}/{}", dir.path, item.name) };
                let action = if item.directory { Action::Files } else { Action::ReadFile };
                let (icon, tint) = if item.directory { (IconName::Folder, ui::muted()) } else { crate::features::files::file_icon(&item.name) };
                let selected = self.project_file.as_ref().is_some_and(|file| file.path == path);
                entries = entries.child(crate::features::files::project_row_shell(SharedString::from(format!("remote-file-{path}")), 0, selected)
                    .child(Icon::new(icon).small().text_color(tint))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(if files { ui::fg() } else { ui::faint() }).child(item.name.clone()))
                    .when(files, |d| d.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| this.run_advanced(action, Some(path.clone()), window, cx)))));
            }
            panel = panel.child(entries).when(dir.truncated, |d| d.child(div().text_xs().text_color(ui::muted()).child("Directory listing truncated.")));
        }
        if let Some(file) = &self.project_file {
            let edited = self.project_editor.read(cx).value().to_string();
            let save = self.advanced_allowed(Action::WriteFile, cx) && file.revision.is_some()
                && edited != file.text && edited.len() <= 12000;
            let git_write = self.advanced_allowed(Action::GitStage, cx);
            let stage_path = file.path.clone();
            let unstage_path = file.path.clone();
            panel = panel.child(v_flex().gap_1()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(file.path.clone()))
                .child(Textarea::new(&self.project_editor).disabled(self.advanced_busy || file.truncated || !self.advanced_allowed(Action::WriteFile, cx)))
                .when(file.truncated, |d| d.child(div().text_xs().text_color(ui::muted()).child("Preview only · file exceeds editing limit")))
                .child(h_flex().gap_1().flex_wrap()
                    .child(Button::new("remote-save-file").small().primary().label("Save remote file").disabled(!save)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(file) = &this.project_file
                                && let Some(revision) = &file.revision
                            {
                                let text = this.project_editor.read(cx).value().to_string();
                                let payload = serde_json::json!({"path":file.path,"revision":revision,"text":text}).to_string();
                                this.run_advanced(Action::WriteFile, Some(payload), window, cx);
                            }
                        })))
                    .child(Button::new("remote-discard-file").small().ghost().label("Discard edits").disabled(!self.project_dirty(cx) || self.advanced_busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(file) = &this.project_file {
                                let text = file.text.clone();
                                this.project_editor.update(cx, |editor, cx| editor.set_value(text.as_str(), window, cx));
                                cx.notify();
                            }
                        })))
                    .child(Button::new("remote-stage-file").small().ghost().label("Stage saved file").disabled(!git_write || edited != file.text)
                        .on_click(cx.listener(move |this, _, window, cx| this.run_advanced(Action::GitStage, Some(stage_path.clone()), window, cx))))
                    .child(Button::new("remote-unstage-file").small().ghost().label("Unstage file").disabled(!git_write)
                        .on_click(cx.listener(move |this, _, window, cx| this.run_advanced(Action::GitUnstage, Some(unstage_path.clone()), window, cx))))));
        }
        if !show_files && let Some(text) = &self.project_text {
            panel = panel.child(div().id("remote-project-output").max_h(rems(220. / 16.)).overflow_y_scroll()
                .font_family(ui::mono()).text_xs().whitespace_normal().bg(ui::well()).rounded_md().p_2().child(text.clone()));
        }
        div().size_full().min_h_0().child(panel.overflow_y_scroll())
    }

    fn jump_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.search_hits.len();
        if count == 0 { return; }
        let index = match self.search_cursor {
            Some(ix) if forward => (ix + 1) % count,
            Some(ix) => (ix + count - 1) % count,
            None if forward => 0,
            None => count - 1,
        };
        self.search_cursor = Some(index);
        self.navigate_to(self.search_hits[index]);
        cx.notify();
    }

    fn navigate_to(&mut self, index: usize) {
        if let Some(run) = self.tool_runs.iter().find(|run| run.range.contains(&index))
            && self.toggled.insert(run.key.clone())
        {
            self.list.remeasure_range(run.range.clone());
        }
        self.list.scroll_to_row(index);
    }

    fn render_history_row(&self, ix: usize, window: &Window, cx: &mut Context<Self>) -> Div {
        if ix == 0 { return div().h(rems(4. / 16.)); }
        let key = self.descriptor.request.key();
        let Some(entry) = cx.try_global::<ExternalDiscovery>().and_then(|catalog| catalog.chats.get(&key)) else {
            return div();
        };
        let Some(transcript) = &entry.transcript else { return div(); };
        if ix == transcript.rows.len() + 1 { return div().h(rems(32. / 16.)); }
        let Some(row) = transcript.rows.get(ix - 1) else { return div(); };
        let run = self.tool_runs.iter().find(|run| run.range.contains(&(ix - 1)));
        let narrow = chat_is_narrow(self.pane_width.get(), window.rem_size());
        let mut summary = None;
        if let Some(run) = run {
            let open = self.toggled.contains(&run.key);
            if ix - 1 == run.range.start {
                let run_key = run.key.clone();
                let weak = cx.entity().downgrade();
                summary = Some(crate::features::session::remote_chat_row(
                    div().child(shared_run_line(SharedString::from(run_key.clone()),
                        run.summary.clone(), run.took, open, move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if !this.toggled.remove(&run_key) { this.toggled.insert(run_key.clone()); }
                                if let Some(run) = this.tool_runs.iter().find(|run| run.key == run_key) {
                                    this.list.remeasure_range(run.range.clone());
                                }
                                cx.notify();
                            });
                        })).debug_selector(move || format!("external-tool-run-{ix}")), narrow));
            }
            if !open {
                return summary.unwrap_or_else(div);
            }
        }
        let (tool, id) = row.key();
        let id = id.to_owned();
        let weak = cx.entity().downgrade();
        let toggle: ChatFoldAction = Rc::new(move |key, cx| {
            let _ = weak.update(cx, |this, cx| {
                if !this.toggled.remove(&key) {
                    if this.toggled.len() >= 8192 {
                        this.toggled.clear();
                        this.list.remeasure_range(0..this.list_rows.len());
                    }
                    this.toggled.insert(key);
                }
                if let Some(index) = this.list_rows.iter().position(|(kind, row_id, _)| *kind == tool && row_id == &id) {
                    this.list.remeasure(index);
                }
                cx.notify();
            });
        });
        v_flex().w_full().children(summary)
            .child(transcript_view::render_row(&transcript.rows, ix - 1, &self.tool_index,
                self.list_live, narrow, &self.toggled, &toggle, cx, &self.live_slots))
            .debug_selector(move || format!("external-history-row-{ix}"))
    }
}

fn first_changed_row<T: PartialEq>(old: &[T], new: &[T]) -> Option<usize> {
    let common = old.len().min(new.len());
    (0..common).find(|&ix| old[ix] != new[ix])
        .or_else(|| (old.len() != new.len()).then_some(common))
}

impl Render for ExternalAgentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.live_slots.clear(cx.entity_id());
        let key = self.descriptor.request.key();
        let catalog = cx.try_global::<ExternalDiscovery>();
        let entry = catalog.and_then(|catalog| catalog.chats.get(&key));
        let can_retry = catalog.is_some_and(|catalog| catalog.can_open_agent(&self.descriptor.request));
        let phase = entry.map(|entry| match &entry.phase {
            chat_stream::Phase::Connecting => "Connecting…".to_owned(),
            chat_stream::Phase::Refreshing => "Refreshing history…".to_owned(),
            chat_stream::Phase::Live => "Connected".to_owned(),
            chat_stream::Phase::Failed(error) => format!("Disconnected · {error}"),
        }).unwrap_or_else(|| {
            if catalog.is_some_and(|catalog| catalog.describe_agent(&self.descriptor.request).is_some()) {
                if can_retry { "Available · open chat".into() } else { "Reader limit reached · close another external chat".into() }
            } else { "Offline · runtime unavailable".into() }
        });
        let disconnected = entry.is_none_or(|entry| matches!(entry.phase, chat_stream::Phase::Failed(_)));
        let transcript = entry.and_then(|entry| entry.transcript.as_ref());
        let total = transcript.map_or(0, |t| t.rows.len());
        let epoch = entry.map(chat_stream::Entry::presentation_epoch);
        let live = entry.is_some_and(|entry| entry.phase == chat_stream::Phase::Live);
        let seq = transcript.map(|t| t.seq);
        let epoch_changed = self.list_epoch != epoch;
        let live_changed = self.list_live != live;
        let reset = self.list_epoch.is_none() && epoch.is_some();
        let mut dirty_from = if epoch_changed || self.list_seq != seq {
            let rows = transcript.map(|t| t.rows.iter().zip(&t.row_revisions).map(|(row, rev)| {
                let (tool, id) = row.key();
                (tool, id.to_owned(), *rev)
            }).collect::<Vec<_>>()).unwrap_or_default();
            let dirty = if epoch_changed || live_changed { Some(0) } else { first_changed_row(&self.list_rows, &rows) };
            self.list_rows = rows;
            dirty
        } else {
            live_changed.then_some(0)
        };
        let bridge_rows = transcript.map(|t| t.rows.as_slice()).unwrap_or_default();
        if dirty_from.is_some() {
            let index = transcript_view::ToolIndex::new(bridge_rows);
            let runs = transcript_view::tool_runs(bridge_rows, &index);
            if self.tool_index != index || self.tool_runs != runs { dirty_from = Some(0); }
            self.tool_index = index;
            self.tool_runs = runs;
        }
        if let Some(from) = dirty_from {
            self.list.prepare_navigation(from, (from..bridge_rows.len()).map(|ix|
                transcript_view::navigation_row(bridge_rows, ix, &self.tool_index)));
        }
        self.list.sync(total, dirty_from, reset, window.rem_size());
        for run in &self.tool_runs {
            let open = self.toggled.contains(&run.key);
            for index in run.range.clone() {
                self.list.set_run_row(index, index == run.range.start, open);
            }
        }
        let query = if self.search_open { self.search.read(cx).value().trim().to_lowercase() } else { String::new() };
        if self.search_key != query || dirty_from.is_some() {
            self.search_hits = if query.is_empty() { Vec::new() } else {
                (0..bridge_rows.len()).filter(|&ix|
                    transcript_view::matches_query(bridge_rows, ix, &self.tool_index, &query)).collect()
            };
            if self.search_key != query { self.search_cursor = None; }
            self.search_cursor = self.search_cursor.filter(|&ix| ix < self.search_hits.len());
            self.search_key = query;
        }
        self.list_epoch = epoch;
        self.list_seq = seq;
        self.list_live = live;
        let submission = catalog.and_then(|catalog| catalog.prompt_requests.get(&key)).cloned();
        let uncertain = matches!(submission, Some(prompt::Submission::Uncertain(_)));
        let pending = matches!(submission, Some(prompt::Submission::Pending(_)));
        let stop_state = catalog.and_then(|catalog| catalog.stop_requests.get(&key)).cloned();
        let uncertain_stop = matches!(stop_state, Some(prompt::StopState::Uncertain { .. }));
        let stopping = stop_state.as_ref().is_some_and(prompt::StopState::blocks);
        let stop_turn = self.stoppable_turn(cx);
        let can_stop = stop_turn.is_some();
        let working = self.working(cx);
        let ready = self.can_send(cx);
        let draft = self.composer.read(cx).value();
        let valid = prompt::valid_prompt(&draft) || advanced::slash(AsRef::<str>::as_ref(&draft)).is_some();
        let waiting_for_answer = self.advanced.as_ref().is_some_and(|s| s.dialog.is_some() || s.host_prompt.is_some());
        let status = if live && waiting_for_answer { "Needs you" } else if self.working(cx) { "Working" } else if entry.is_none() && can_retry { "Available" } else if disconnected { "Offline" } else { "External" };
        let style = input_style::style(cx);
        let stop = working || stopping;
        let action = div().relative().flex_shrink_0().child(shared_style_action(
            style, stop, if stop { !can_stop } else { !ready || !valid }, "Send", false,
            cx.listener(move |this, _, window, cx| {
                if stop {
                    if let Some(turn) = stop_turn { this.stop_turn(turn, cx); }
                } else {
                    this.submit(window, cx);
                }
            }),
        )).children(shared_action_ring(&self.live_slots, style, live && working));
        let text = div().min_w_0().text_size(rems(14. / 16.))
            .child(Textarea::new(&self.composer).appearance(false).disabled(pending || !self.sending_enabled || !live || waiting_for_answer));
        let narrow = chat_is_narrow(self.pane_width.get(), window.rem_size());
        let width = self.pane_width.clone();
        let view = cx.entity_id();
        let weak = cx.entity().downgrade();
        let rail = self.list.navigation(move |ix, cx| {
            let _ = weak.update(cx, |this, cx| {
                if ix < this.list_rows.len() { this.navigate_to(ix); cx.notify(); }
            });
        });
        let jump = self.list.show_jump().then(|| shared_jump_down(cx.listener(|this, _, _, cx| {
            this.list.scroll_to_end();
            cx.notify();
        })));
        let tiny = chat_is_tiny(self.pane_width.get(), window.rem_size());
        let model_control = self.model_control(narrow, cx);
        let effort_control = self.effort_control(tiny, cx);
        let context = self.advanced.as_ref().and_then(|s| s.context.as_ref()).and_then(|c| c.percent.or_else(|| Some(100. * c.tokens? as f32 / c.context_window?.max(1) as f32))).filter(|p| p.is_finite()).map(|p| p.clamp(0., 100.));
        let statistics = self.advanced.as_ref().and_then(|s| s.usage.as_ref()).map(|usage| {
            let mut rows = vec![
                ("Input".into(), gentle_core::transcript::format_tokens(usage.input)),
                ("Output".into(), gentle_core::transcript::format_tokens(usage.output)),
                ("Cache read".into(), gentle_core::transcript::format_tokens(usage.cache_read)),
                ("Cache write".into(), gentle_core::transcript::format_tokens(usage.cache_write)),
                ("Reported session cost".into(), usage.cost.map_or_else(|| "Unknown".into(), |cost| format!("${cost:.3}"))),
            ];
            if let Some(metrics) = self.advanced.as_ref().and_then(|s| s.context.as_ref()) {
                if let Some(tokens) = metrics.tokens { rows.push(("Context tokens".into(), gentle_core::transcript::format_tokens(tokens))); }
                if let Some(window) = metrics.context_window { rows.push(("Context window".into(), gentle_core::transcript::format_tokens(window))); }
            }
            external_stat_chip("remote-usage", IconName::ChartPie, "Session usage",
                usage.cost.map_or_else(|| format!("out {}", gentle_core::transcript::format_tokens(usage.output)), |cost| format!("${cost:.2}")), rows)
        });
        let plan = self.plan_control(cx);
        let context_control = self.context_control(context,cx);
        let (controls, ring, usage) = external_composer_controls(model_control, effort_control, narrow, context_control, plan, statistics);
        let (composer, prompt_strip) = shared_composer_layout(ComposerLayout {
            style, shell: shared_composer_shell(self.composer_focused, px(0.)),
            attachments: None, text, attach: shared_attach_button(style, false),
            controls, ring, usage, action, narrow, focused: self.composer_focused,
        });
        v_flex().size_full().min_h_0().min_w_0().relative().overflow_hidden().track_focus(&self.focus)
            .child(canvas(
                move |bounds, _, cx| {
                    let w = f32::from(bounds.size.width);
                    if (w - width.get()).abs() > 1. {
                        width.set(w);
                        cx.notify(view);
                    }
                },
                |_, _, _, _| {},
            ).absolute().size_full())
            // Only remote identity and connection/authorization need extra
            // chrome. The transcript and composer occupy their native slots.
            .child(h_flex().flex_shrink_0().min_w_0().gap_2().px_3().py_1()
                .child(Icon::new(IconName::Globe).xsmall().text_color(ui::muted()))
                .child(div().flex_1().min_w_0().truncate().text_xs().text_color(ui::muted())
                    .child(format!("{} · {} · {phase}", self.descriptor.machine, self.descriptor.request.workspace.cwd)))
                .child(ui::chip(status, ui::muted()))
                .when(disconnected && can_retry, |d| d.child(Button::new("external-agent-connect").small().ghost().label(if entry.is_none() { "Open chat" } else { "Reconnect" })
                    .on_click(cx.listener(|this, _, _, cx| { this.selected = true; this.connect(cx); }))))
                .child(Button::new("external-history-search").xsmall().ghost().icon(Icon::new(IconName::Search))
                    .tooltip(if self.search_open { "Close search" } else { "Search conversation" })
                    .on_click(cx.listener(|this, _, _, cx| { this.search_open = !this.search_open; cx.notify(); })))
                .child(Button::new("external-advanced").ghost().xsmall().label("Actions")
                    .on_click(cx.listener(|this, _, _, cx| { this.advanced_panel = !this.advanced_panel; this.refresh_advanced(true, cx); cx.notify(); }))))
            .when(self.search_open, |d| d.child(h_flex().gap_2().px_3().pb_2().items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&self.search).small()))
                .child(div().text_xs().text_color(ui::muted()).child(if self.search_hits.is_empty() { "0 matches".into() } else { format!("{} / {}", self.search_cursor.map_or(0, |ix| ix + 1), self.search_hits.len()) }))
                .child(Button::new("external-search-prev").small().ghost().icon(Icon::new(IconName::ChevronUp))
                    .disabled(self.search_hits.is_empty()).on_click(cx.listener(|this, _, _, cx| this.jump_search(false, cx))))
                .child(Button::new("external-search-next").small().ghost().icon(Icon::new(IconName::ChevronDown))
                    .disabled(self.search_hits.is_empty()).on_click(cx.listener(|this, _, _, cx| this.jump_search(true, cx))))))
            .child(div().id("external-agent-transcript").relative().flex_1().min_h_0()
                .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                .child(list(self.list.state(), cx.processor(|this, ix, window, cx| {
                    this.render_history_row(ix, window, cx).into_any_element()
                })).size_full())
                .children(rail)
                .children(jump))
            .child(v_flex().flex_shrink_0().gap_1().px_3().pb_1()
                .when(!self.sending_enabled, |d| d.child(div().text_xs().text_color(ui::warning()).child("Read-only mode · sending disabled")))
                .when_some(stop_state, |d, state| d.child(div().text_xs().text_color(if uncertain_stop { ui::warning() } else { ui::muted() }).child(state.message())))
                .when(uncertain_stop, |d| d.child(Button::new("external-stop-acknowledge").small().ghost()
                    .label("I checked the original turn")
                    .on_click(cx.listener(|this, _, _, cx| this.acknowledge_stop(cx)))))
                .when_some(submission, |d, state| d.child(div().text_xs().text_color(if uncertain { ui::warning() } else { ui::muted() }).child(state.message())))
                .when(uncertain, |d| d.child(Button::new("external-acknowledge").small().ghost()
                    .label("I checked the original conversation")
                    .on_click(cx.listener(|this, _, _, cx| this.acknowledge(cx))))))
            .children(self.dialog_panel(live, cx))
            .when(self.advanced_panel, |d| d.child(self.advanced_panel(cx)))
            .when_some(self.advanced_error.clone(), |d, error| d.child(div().px_3().text_xs().text_color(ui::muted()).child(format!("Remote status unavailable: {error}"))))
            .when_some(self.advanced_notice.clone(), |d, notice| d.child(div().px_3().text_xs().text_color(ui::muted()).child(notice)))
            .child(shared_composer_dock(style, narrow, composer))
            .children(prompt_strip)
    }
}

#[cfg(test)]
mod tests {
    #[::core::prelude::v1::test]
    fn virtual_history_invalidates_only_changed_suffix() {
        assert_eq!(super::first_changed_row(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(super::first_changed_row(&[1, 2, 3], &[1, 4, 3]), Some(1));
        assert_eq!(super::first_changed_row(&[1, 2], &[1, 2, 3]), Some(2));
        assert_eq!(super::first_changed_row(&[1, 2, 3], &[1, 3]), Some(1));
    }

    use gpui_kit::TestAppContext;
    use super::{ExternalAgentDescriptor, ExternalAgentRequest, ExternalAgentView, ExternalDiscovery, WorkspaceKey, chat_stream};

    /// Render populated rows in a real GPUI list: its layout holds a mutable
    /// RefCell borrow while invoking the row processor. No transport is started.
    #[gpui::test]
    fn external_chat_draws_populated_virtual_rows_without_reentrant_list_borrow(cx: &mut TestAppContext) {
        let request = ExternalAgentRequest {
            workspace: WorkspaceKey { source: "remote".into(), cwd: "/project".into() },
            instance: "agent".into(),
        };
        let key = request.key();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let mut catalog = ExternalDiscovery::default();
            catalog.chats.insert(key, chat_stream::test_entry(vec![
                chat_stream::Row::Message {
                    id: "user".into(), phase: chat_stream::RowPhase::Complete,
                    message: serde_json::json!({"role":"user","content":"Hello"}),
                },
                chat_stream::Row::Message {
                    id: "assistant".into(), phase: chat_stream::RowPhase::Complete,
                    message: serde_json::json!({"role":"assistant","content":"**Hello back**"}),
                },
            ]));
            cx.set_global(catalog);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            ExternalAgentView::new(ExternalAgentDescriptor {
                request, title: "test model".into(), machine: "remote".into(),
            }, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("external-history-row-1").is_some());
        assert!(cx.debug_bounds("external-history-row-2").is_some());
        // Sending defaults to enabled, but only a deliberate submission to
        // a live eligible runtime can send. The read-only switch still works.
        view.update(cx, |this, cx| {
            assert!(this.sending_enabled);
            this.sending_enabled = false;
            assert!(!this.can_send(cx));
            assert!(this.stoppable_turn(cx).is_none());
            cx.notify();
        });
        cx.run_until_parked();
        // Read-only still reserves the native composer control slots.
        assert!(cx.debug_bounds("external-disabled-controls").is_some());
        assert!(cx.debug_bounds("composer-attach").is_some());
    }


    #[gpui::test]
    fn external_tool_group_expands_for_search_navigation(cx: &mut TestAppContext) {
        let request = ExternalAgentRequest {
            workspace: WorkspaceKey { source: "remote".into(), cwd: "/project".into() },
            instance: "agent".into(),
        };
        let key = request.key();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let mut catalog = ExternalDiscovery::default();
            catalog.chats.insert(key, chat_stream::test_entry(vec![
                chat_stream::Row::Message {
                    id: "first".into(), phase: chat_stream::RowPhase::Complete,
                    message: serde_json::json!({"role":"toolResult","toolCallId":"one","toolName":"read","isError":false,"content":"first"}),
                },
                chat_stream::Row::Message {
                    id: "second".into(), phase: chat_stream::RowPhase::Complete,
                    message: serde_json::json!({"role":"toolResult","toolCallId":"two","toolName":"bash","isError":false,"content":"second"}),
                },
            ]));
            cx.set_global(catalog);
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            ExternalAgentView::new(ExternalAgentDescriptor {
                request, title: "test model".into(), machine: "remote".into(),
            }, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("external-tool-run-1").is_some());
        assert!(cx.debug_bounds("external-history-row-2").is_none());
        view.update(cx, |this, cx| {
            assert_eq!(this.tool_runs.len(), 1);
            this.navigate_to(1);
            assert!(this.toggled.contains(&this.tool_runs[0].key));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("external-history-row-2").is_some());
    }

    #[test]
    fn descriptor_requires_matching_workspace_runtime_and_automatic_source() {
        use super::super::{Config, Session, Snapshot, State};
        let row: Session = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "protocolVersion": 1, "instanceId": "id",
            "pid": 42, "sessionId": "history", "cwd": "/project",
            "model": "provider/model", "status": "idle", "processState": "running"
        })).unwrap();
        let mut catalog = ExternalDiscovery {
            config: Config { enabled: true, automatic_local: true, ..Config::default() },
            ..ExternalDiscovery::default()
        };
        catalog.sources.insert("local".into(), Snapshot {
            label: "Local machine".into(), state: State::Ready, sessions: vec![row]
        });
        let mut request = ExternalAgentRequest {
            workspace: WorkspaceKey { source: "local".into(), cwd: "/project".into() },
            instance: "id".into(),
        };
        assert!(catalog.can_open_agent(&request));
        assert_eq!(catalog.navigation_agents().len(), 1);
        assert!(catalog.chats.is_empty());
        assert_eq!(catalog.describe_agent(&request).unwrap().title, "provider/model");
        request.workspace.cwd = "/other".into();
        assert!(!catalog.can_open_agent(&request));
        request.workspace.cwd = "/project".into();
        catalog.sources.get_mut("local").unwrap().state = State::Unavailable("offline".into());
        assert!(!catalog.can_open_agent(&request));
        assert_eq!(catalog.navigation_agents().len(), 1);
        catalog.sources.get_mut("local").unwrap().state = State::Ready;
        // Legacy path settings cannot suppress the normal navigation.
        catalog.config.automatic_local = false;
        assert!(catalog.can_open_agent(&request));
        assert_eq!(catalog.navigation_agents().len(), 1);
        catalog.config.enabled = false;
        assert!(!catalog.can_open_agent(&request));
        assert!(catalog.navigation_agents().is_empty());
    }

    #[test]
    fn instance_identity_is_scoped_to_machine_not_folder_or_model() {
        let request = |source: &str, cwd: &str| ExternalAgentRequest {
            workspace: WorkspaceKey { source: source.into(), cwd: cwd.into() },
            instance: "same-instance".into(),
        };
        assert_ne!(request("local", "/same").key(), request("remote", "/same").key());
        assert_eq!(request("remote", "/one").key(), request("remote", "/two").key());
    }
}

#[cfg(test)]
mod remote_form_tests {
    use super::{advanced, FormDraft, FormPick};
    fn question(multi: bool) -> advanced::FormQuestion {
        advanced::FormQuestion { title:"Question".into(), options:vec!["A".into(),"B".into()], descriptions:vec![], multi, custom:true }
    }
    #[::core::prelude::v1::test]
    fn multi_toggles_are_sorted_and_preserve_custom() {
        let q=question(true);
        let mut pick=FormPick { options:vec![],text:Some("extra".into()) };
        pick.toggle(&q,1); pick.toggle(&q,0);
        assert_eq!(pick.options,vec![0,1]);
        pick.toggle(&q,1);
        assert_eq!(pick.options,vec![0]);
        assert!(pick.valid(&q));
        assert_eq!(pick.text.as_deref(),Some("extra"));
    }
    #[::core::prelude::v1::test]
    fn single_select_replaces_text_and_requires_an_answer() {
        let q=question(false);
        let mut pick=FormPick::default();
        assert!(!pick.valid(&q));
        pick.text=Some("custom".into()); pick.toggle(&q,1);
        assert!(pick.valid(&q));
        assert_eq!(pick.options,vec![1]);
        assert!(pick.text.is_none());
        assert_eq!(serde_json::to_value(pick).unwrap(),serde_json::json!({"options":[1]}));
    }
    #[::core::prelude::v1::test]
    fn drafts_are_isolated_by_dialog_and_question() {
        let mut draft=FormDraft::new("one".into(),2);
        draft.answers[0].toggle(&question(false),0);
        assert!(draft.answers[1].options.is_empty());
        assert_eq!(FormDraft::new("two".into(),2).answers[0].options.len(),0);
    }
}
