//! A native pane backed exclusively by the external runtime's read-only stream.
//! This view never constructs a SessionView or a PiProcess.
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{ExternalDiscovery, WorkspaceKey, attachment::Key, chat_stream, view::chat_preview};
use crate::shared::ui;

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
    /// Only automatic sources support the versioned desktop-watch contract.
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

    pub fn supports_agent_tabs(&self, source: &str) -> bool {
        if source == "local" {
            self.config.automatic_local
        } else {
            self.config.remotes.iter().any(|remote| remote.id == source && remote.cli.is_empty())
        }
    }
}

pub struct ExternalAgentView {
    descriptor: ExternalAgentDescriptor,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl ExternalAgentView {
    pub fn new(descriptor: ExternalAgentDescriptor, cx: &mut Context<Self>) -> Self {
        Self {
            descriptor,
            focus: cx.focus_handle(),
            _subscription: cx.observe_global::<ExternalDiscovery>(|_, cx| cx.notify()),
        }
    }

    pub fn request(&self) -> &ExternalAgentRequest {
        &self.descriptor.request
    }

    pub fn title(&self) -> SharedString {
        SharedString::from(format!("{} · {}", self.descriptor.title, self.descriptor.request.workspace.source))
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn connect(&self, cx: &mut App) {
        chat_stream::open(self.descriptor.request.key(), cx);
    }

    pub fn disconnect(&self, cx: &mut App) {
        chat_stream::close(&self.descriptor.request.key(), cx);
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

impl Render for ExternalAgentView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.descriptor.request.key();
        let catalog = cx.try_global::<ExternalDiscovery>();
        let entry = catalog.and_then(|catalog| catalog.chats.get(&key));
        let can_retry = catalog.is_some_and(|catalog| catalog.can_open_agent(&self.descriptor.request));
        let preview = entry.map(|entry| chat_preview(entry, &key, can_retry));
        let missing = preview.is_none();
        let status = if self.working(cx) { "Working" } else { "Read only" };
        v_flex().size_full().min_h_0().min_w_0().overflow_hidden()
            .track_focus(&self.focus)
            .child(h_flex().flex_shrink_0().gap_2().p_3().border_b_1().border_color(ui::border())
                .child(Icon::new(IconName::Globe).small().text_color(ui::muted()))
                .child(v_flex().flex_1().min_w_0().gap_1()
                    .child(div().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(self.descriptor.title.clone()))
                    .child(div().truncate().text_xs().text_color(ui::muted()).child(self.descriptor.machine.clone()))
                    .child(div().truncate().text_xs().text_color(ui::muted()).child(self.descriptor.request.workspace.cwd.clone())))
                .child(ui::chip(status, ui::muted())))
            .child(div().id("external-agent-transcript").flex_1().min_h_0().overflow_y_scroll().p_4()
                .when_some(preview, |body, preview| body.child(preview))
                .when(missing, |body| body.child(v_flex().gap_2()
                    .child(div().text_sm().text_color(ui::muted()).child("Not connected to this external session. The original agent is unaffected."))
                    .when(can_retry, |body| body.child(Button::new("external-agent-connect").small().ghost().label("Reconnect")
                        .on_click(cx.listener(|this, _, _, cx| this.connect(cx))))))))
            .child(div().flex_shrink_0().p_3().border_t_1().border_color(ui::border())
                .text_xs().text_color(ui::muted()).child("External agent · read only. Closing this tab disconnects the viewer, not the agent."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(catalog.describe_agent(&request).unwrap().title, "provider/model");
        request.workspace.cwd = "/other".into();
        assert!(!catalog.can_open_agent(&request));
        request.workspace.cwd = "/project".into();
        catalog.sources.get_mut("local").unwrap().state = State::Unavailable("offline".into());
        assert!(!catalog.can_open_agent(&request));
        catalog.sources.get_mut("local").unwrap().state = State::Ready;
        catalog.config.automatic_local = false;
        assert!(!catalog.can_open_agent(&request));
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
