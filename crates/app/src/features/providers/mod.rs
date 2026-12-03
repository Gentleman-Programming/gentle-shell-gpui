//! Providers: sign in to model providers (OAuth or API key) without a terminal.
//! This file keeps the view's types and constructor; children add `impl`s.

use std::path::PathBuf;

use gentle_core::backend::Backend;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use pi_rpc::{AuthPrompt, LoginHelper, ProviderInfo};

mod flow_view;
mod list;
mod login;
mod render;

pub enum ProvidersEvent {
    Close,
    /// Credentials changed; sessions should reload their models.
    Changed,
    /// Agents run in a backend: sign in there, in a terminal in this folder
    /// with this command typed (`gentle-shell`, then `/login`).
    Terminal(PathBuf, String),
    ExternalTerminal,
}

struct Flow {
    provider: String,
    log: Vec<String>,
    auth_url: Option<(String, Option<String>)>,
    device: Option<(String, String)>,
    prompt: Option<(u64, AuthPrompt)>,
    finished: Option<Result<(), String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Manage,
    Login,
    Logout,
}

pub struct ProvidersView {
    mode: Mode,
    pending_logout: Option<ProviderInfo>,
    helper: Option<LoginHelper>,
    error: Option<String>,
    providers: Vec<ProviderInfo>,
    filter: Entity<InputState>,
    answer: Entity<InputState>,
    secret: Entity<InputState>,
    flow: Option<Flow>,
    /// Where the folder's agents run, when not on this computer: they sign in
    /// there (`/login` in a terminal), not with this computer's helper.
    remote: Option<(PathBuf, String)>,
    external: Option<crate::features::external_discovery::RemoteSession>,
    external_loading: bool,
    _io: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProvidersEvent> for ProvidersView {}

impl ProvidersView {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = crate::features::backend::for_tab(&cwd);
        Self::with_backend(cwd, backend, Mode::Manage, None, window, cx)
    }

    /// The command uses the originating agent's backend, even if the saved
    /// backend for newly opened agents has since changed.
    pub(crate) fn for_command(
        cwd: PathBuf,
        backend: Backend,
        logout: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = if logout { Mode::Logout } else { Mode::Login };
        Self::with_backend(cwd, backend, mode, None, window, cx)
    }

    pub(crate) fn new_external(target: crate::features::external_discovery::RemoteSession, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_backend(PathBuf::new(), Backend::Local, Mode::Manage, Some(target), window, cx)
    }

    fn with_backend(
        cwd: PathBuf,
        backend: Backend,
        mode: Mode,
        external: Option<crate::features::external_discovery::RemoteSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search providers"));
        let answer = cx.new(|cx| InputState::new(window, cx));
        let secret = cx.new(|cx| InputState::new(window, cx).masked(true));
        let submit_on_enter = |this: &mut Self,
                               _: &Entity<InputState>,
                               event: &InputEvent,
                               window: &mut Window,
                               cx: &mut Context<Self>| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_answer(window, cx);
            }
        };
        let subscriptions = vec![
            cx.subscribe_in(&secret, window, submit_on_enter),
            cx.subscribe_in(&filter, window, |_, _, _: &InputEvent, _, cx| cx.notify()),
            cx.subscribe_in(&answer, window, submit_on_enter),
        ];
        let mut this = Self {
            mode,
            pending_logout: None,
            helper: None,
            error: None,
            providers: Vec::new(),
            filter,
            answer,
            secret,
            flow: None,
            remote: None,
            external,
            external_loading: false,
            _io: Task::ready(()),
            _subscriptions: subscriptions,
        };
        if this.external.is_some() { this.refresh_external(false, cx); return this; }
        match backend {
            Backend::Local => this.start(cwd, cx),
            choice => this.remote = Some((cwd, choice.label())),
        }
        this
    }

    fn refresh_external(&mut self, reload: bool, cx: &mut Context<Self>) {
        let Some(target) = self.external.clone() else { return; };
        if self.external_loading { return; }
        self.external_loading = true;
        self.error = None;
        let action = if reload { crate::features::external_discovery::RemoteAction::RefreshCredentials } else { crate::features::external_discovery::RemoteAction::Providers };
        let task = cx.background_executor().spawn(async move {
            let value = target.request(action, None).await?;
            let list = value.get("providers").and_then(serde_json::Value::as_array).ok_or_else(|| "Invalid remote provider list".to_string())?;
            list.iter().map(|row| {
                let mut row = row.clone();
                let oauth = row.get("oauth").and_then(serde_json::Value::as_bool).unwrap_or(false);
                row["oauth"] = if oauth { serde_json::json!({"label":"OAuth","subscription":false}) } else { serde_json::Value::Null };
                row["apiKey"] = serde_json::Value::Null;
                serde_json::from_value::<ProviderInfo>(row).map_err(|e| e.to_string())
            }).collect::<Result<Vec<_>, _>>()
        });
        self._io = cx.spawn(async move |this,cx| {
            let result = task.await;
            let _ = this.update(cx, |this,cx| {
                this.external_loading = false;
                match result { Ok(providers) => this.providers = providers, Err(error) => this.error = Some(error) }
                cx.notify();
            });
        });
        cx.notify();
    }

}
