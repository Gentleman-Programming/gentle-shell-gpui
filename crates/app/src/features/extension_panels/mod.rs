//! An extension's docked panel: a `gentle-shell.panel:<id>` widget of the
//! shown tab's agent (`gentle_core::extension_panel`), drawn in the right
//! sidebar like the Agents panel. The session owns the data; this view
//! follows the one the workspace hands it and draws the frame and body.

use gentle_core::extension_panel::{Body, Item, Panel, Tone};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The panel's close button was pressed.
pub struct Close;

/// The bundled icon a panel names, else the extensions' puzzle piece.
pub fn icon(name: Option<&str>) -> IconName {
    name.and_then(crate::features::genui::bundled_icon)
        .unwrap_or(IconName::Puzzle)
}

#[derive(Default)]
pub struct ExtensionPanelDock {
    id: String,
    session: Option<WeakEntity<SessionView>>,
    _observe: Option<Subscription>,
}

impl EventEmitter<Close> for ExtensionPanelDock {}

impl ExtensionPanelDock {
    pub fn new(id: String) -> Self {
        Self {
            id,
            ..Default::default()
        }
    }

    /// Show panel `id` of `session`, redrawn as the session changes.
    pub fn follow(&mut self, session: Entity<SessionView>, id: &str, cx: &mut Context<Self>) {
        let same = self.session.as_ref().map(|weak| weak.entity_id()) == Some(session.entity_id());
        if same && self.id == id {
            return;
        }
        if !same {
            self._observe = Some(cx.observe(&session, |_, _, cx| cx.notify()));
            self.session = Some(session.downgrade());
        }
        self.id = id.to_string();
        cx.notify();
    }

    fn render_item(
        &self,
        key: (usize, usize),
        item: &Item,
        session: &Entity<SessionView>,
        cx: &App,
    ) -> AnyElement {
        let tone = match item.tone {
            Tone::Normal | Tone::Muted => None,
            Tone::Success => Some(ui::success()),
            Tone::Warning => Some(ui::warning()),
            Tone::Danger => Some(ui::danger()),
        };
        let label = if item.tone == Tone::Muted {
            ui::muted()
        } else {
            ui::fg()
        };
        let actions = item.actions.iter().enumerate().map(|(n, action)| {
            let selector = format!("extension-panel-action-{}-{}-{n}", key.0, key.1);
            let ready = session.read(cx).panel_command_ready(&action.command);
            let command = action.command.clone();
            let session = session.downgrade();
            ActionButton::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .xsmall()
                .label(action.label.clone())
                .disabled(!ready)
                .on_click(move |_, _, cx| {
                    let _ =
                        session.update(cx, |session, cx| session.run_panel_command(&command, cx));
                })
        });
        v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(ui::surface())
            .child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .when_some(tone, |d, tone| {
                        d.child(
                            div()
                                .flex_none()
                                .size(rems(6. / 16.))
                                .rounded_full()
                                .bg(tone),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .text_color(label)
                            .child(item.label.clone()),
                    ),
            )
            .when_some(item.detail.clone(), |d, detail| {
                d.child(div().text_xs().text_color(ui::muted()).child(detail))
            })
            .when(!item.actions.is_empty(), |d| {
                d.child(h_flex().pt_1().gap_1().flex_wrap().children(actions))
            })
            .into_any_element()
    }

    fn render_body(&self, panel: &Panel, session: &Entity<SessionView>, cx: &App) -> AnyElement {
        let Body::Items(sections) = &panel.body;
        v_flex()
            .id("extension-panel-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .gap_4()
            .children(sections.iter().enumerate().map(|(s, section)| {
                v_flex()
                    .gap_1p5()
                    .when_some(section.title.clone(), |d, title| {
                        d.child(ui::section_label(title))
                    })
                    .children(
                        section
                            .items
                            .iter()
                            .enumerate()
                            .map(|(i, item)| self.render_item((s, i), item, session, cx)),
                    )
            }))
            .into_any_element()
    }
}

impl Render for ExtensionPanelDock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("ExtensionPanelDock");
        let hide = language::text(cx, "extension_panel.hide");
        let session = self.session.as_ref().and_then(WeakEntity::upgrade);
        let shown = session.as_ref().and_then(|session| {
            let panel = session.read(cx).extension_panel(&self.id)?;
            Some((session.clone(), panel))
        });
        let empty = shown.as_ref().is_none_or(|(_, panel)| {
            let Body::Items(sections) = &panel.body;
            sections.iter().all(|section| section.items.is_empty())
        });
        let title = shown
            .as_ref()
            .map(|(_, panel)| panel.title.clone())
            .unwrap_or_else(|| self.id.clone());
        let icon = icon(shown.as_ref().and_then(|(_, panel)| panel.icon.as_deref()));
        let body = match &shown {
            Some((session, panel)) if !empty => self.render_body(panel, session, cx),
            _ => v_flex()
                .pt_10()
                .px_4()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).text_color(ui::faint()))
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(ui::muted())
                        .child(language::text(cx, "extension_panel.empty")),
                )
                .into_any_element(),
        };
        v_flex()
            .debug_selector(|| "extension-panel-dock".into())
            .size_full()
            .min_h_0()
            .child(
                ui::screen_header()
                    .child(Icon::new(icon).small().text_color(ui::muted()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .child(title),
                    )
                    .child(
                        ActionButton::new("extension-panel-close")
                            .debug_selector(|| "extension-panel-close".into())
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip(hide)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                    ),
            )
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
    }
}
