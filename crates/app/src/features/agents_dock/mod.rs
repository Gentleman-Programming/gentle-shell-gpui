//! The docked Agents panel: the right sidebar's Agents tool. It shows the
//! helpers of the agent in the shown tab (the one the workspace hands it),
//! live, and one helper's activity on click; the session owns the data and
//! draws the body, this view the frame.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::{language, ui};

/// The panel's close button was pressed.
pub struct Close;

#[derive(Default)]
pub struct AgentsDock {
    session: Option<WeakEntity<SessionView>>,
    _observe: Option<Subscription>,
}

impl EventEmitter<Close> for AgentsDock {}

impl AgentsDock {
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
        let title = language::text(cx, "agents_dock.title");
        let hide = language::text(cx, "agents_dock.hide");
        let empty = language::text(cx, "agents_dock.empty");
        let session = self.session.as_ref().and_then(WeakEntity::upgrade);
        let tally = session
            .as_ref()
            .map(|session| session.read(cx).agents_tally());
        let body = match &session {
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
                        .child(empty),
                )
                .into_any_element(),
        };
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
                            .child(title),
                    )
                    .child(
                        div()
                            .debug_selector(|| "agents-dock-summary".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(tally.map(|tally| tally.summary()).unwrap_or_default()),
                    )
                    .when(tally.is_some_and(|tally| tally.active > 0), |d| {
                        d.child(ui::pulse(
                            div()
                                .flex_shrink_0()
                                .size(rems(6. / 16.))
                                .rounded_full()
                                .bg(ui::warning()),
                        ))
                    })
                    .child(
                        ActionButton::new("agents-dock-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip(hide)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}
