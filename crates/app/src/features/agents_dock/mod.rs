//! The docked Agents panel: the right sidebar's Agents tool. It shows the
//! helpers of the agent in the shown tab (the one the workspace hands it),
//! live, and one helper's activity on click; the session owns the data and
//! draws the body, this view the frame.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::ui;

/// The panel's close button was pressed.
pub struct Close;

#[derive(Default)]
pub struct AgentsDock {
    session: Option<WeakEntity<SessionView>>,
    _observe: Option<Subscription>,
    external: Option<crate::features::external_discovery::RemoteSession>,
    external_agents: Option<pi_rpc::desktop_rpc::SessionAgents>,
    external_error: Option<String>,
    external_poll: Option<Task<()>>,
}

impl EventEmitter<Close> for AgentsDock {}

impl AgentsDock {
    pub(crate) fn new_external(target: crate::features::external_discovery::RemoteSession) -> Self {
        Self { external: Some(target), ..Default::default() }
    }

    pub(crate) fn set_external_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !visible { self.external_poll = None; return; }
        if self.external_poll.is_some() { return; }
        let Some(target) = self.external.clone() else { return; };
        self.external_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let target = target.clone();
                let result = cx.background_executor().spawn(async move {
                    target.request(crate::features::external_discovery::RemoteAction::ShellAgents, None).await
                        .and_then(|v| serde_json::from_value::<pi_rpc::desktop_rpc::SessionAgents>(v).map_err(|e| e.to_string()))
                }).await;
                if this.update(cx, |this, cx| {
                    match result {
                        Ok(agents) => { this.external_agents = Some(agents); this.external_error = None; }
                        Err(error) => this.external_error = Some(error),
                    }
                    cx.notify();
                }).is_err() { break; }
                smol::Timer::after(std::time::Duration::from_secs(3)).await;
            }
        }));
    }

    /// Show `session`'s helpers; none while the shown tab has no agent or
    /// the panel is hidden. The sessions are told, so only the one on
    /// screen ticks and reads a helper's thread.
    pub fn follow(&mut self, session: Option<Entity<SessionView>>, cx: &mut Context<Self>) {
        if self.session.as_ref().map(|session| session.entity_id())
            == session.as_ref().map(Entity::entity_id)
        {
            return;
        }
        if let Some(old) = self.session.as_ref().and_then(WeakEntity::upgrade) {
            old.update(cx, |old, cx| old.set_agents_dock(false, cx));
        }
        self._observe = session
            .as_ref()
            .map(|session| cx.observe(session, |_, _, cx| cx.notify()));
        if let Some(session) = &session {
            session.update(cx, |session, cx| session.set_agents_dock(true, cx));
        }
        self.session = session.as_ref().map(Entity::downgrade);
        cx.notify();
    }
}

impl Render for AgentsDock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("AgentsDock");
        let session = self.session.as_ref().and_then(WeakEntity::upgrade);
        let tally = session
            .as_ref()
            .map(|session| session.read(cx).agents_tally());
        let body = if self.external.is_some() {
            let mut list = v_flex().size_full().min_h_0().p_2().gap_1().id("external-agents-list").overflow_y_scroll();
            if let Some(error) = &self.external_error {
                list = list.child(div().text_xs().text_color(ui::danger()).child(error.clone()));
            }
            if let Some(data) = &self.external_agents {
                if data.items.is_empty() { list = list.child(div().text_sm().text_color(ui::muted()).child("No subagents yet.")); }
                for helper in &data.items {
                    let active = helper.state == "running";
                    let color = if active { ui::warning() } else { ui::muted() };
                    let dot = div().size(rems(7. / 16.)).rounded_full().bg(color);
                    let dot = if active { ui::pulse(dot).into_any_element() } else { dot.into_any_element() };
                    list = list.child(ui::appear(SharedString::from(format!("external-helper-{}", helper.id)),
                        v_flex().px_2().py_1p5().gap_1().rounded_lg()
                            .child(div().flex().items_center().gap_2().child(dot)
                                .child(div().font_family(ui::mono()).text_sm().child(helper.name.clone()))
                                .child(ui::chip(helper.state.clone(), color)))
                            .child(div().text_xs().text_color(ui::muted()).child(helper.step.clone()))
                            .child(div().text_xs().font_family(ui::mono()).child(format!("{} · {} · {} tokens · ${:.3}", helper.model, helper.thinking.as_deref().unwrap_or("—"), helper.spend.tokens, helper.spend.cost)))
                    ));
                }
            } else if self.external_error.is_none() { list = list.child(div().text_sm().text_color(ui::muted()).child("Loading remote subagents…")); }
            list.into_any_element()
        } else { match &session {
            Some(session) => session.update(cx, |session, cx| session.render_agents_dock(cx)),
            None => v_flex()
                .pt_10()
                .px_4()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::Users).text_color(ui::faint()))
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(ui::muted())
                        .child("Open an agent tab to see its helpers."),
                )
                .into_any_element(),
        }};
        let summary = self.external_agents.as_ref().map(|data| format!("{} active · {} runs", data.active, data.spend.runs))
            .or_else(|| tally.map(|tally| tally.summary())).unwrap_or_default();
        let active = self.external_agents.as_ref().is_some_and(|data| data.active > 0) || tally.is_some_and(|tally| tally.active > 0);
        v_flex()
            .debug_selector(|| "agents-dock".into())
            .size_full()
            .min_h_0()
            .child(
                ui::screen_header()
                    .child(Icon::new(IconName::Users).small().text_color(ui::muted()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .child("Agents"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "agents-dock-summary".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(summary),
                    )
                    .when(active, |d| {
                        d.child(ui::pulse(
                            div()
                                .flex_shrink_0()
                                .size(rems(6. / 16.))
                                .rounded_full()
                                .bg(ui::warning()),
                        ))
                    })
                    .child(
                        Button::new("agents-dock-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip("Hide panel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}
