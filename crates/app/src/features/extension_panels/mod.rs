//! A docked extension panel: a `gentle-shell.panel:<id>` widget of the
//! shown tab's agent (`gentle_core::extension_panel`), or a panel
//! provider's (`features/panel_providers`), drawn in the right sidebar like
//! the Agents panel. The session or the providers own the data; this view
//! follows the one the workspace hands it and draws the frame and body.

use std::sync::Arc;

use gentle_core::extension_panel::{Action, Body, Item, Panel, Tone};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::panel_providers::{Providers, State};
use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// The panel's close button was pressed.
pub struct Close;

/// A docked panel: a provider's or the shown tab's agent's, by id. The two
/// are separate namespaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelRef {
    Provider(String),
    Session(String),
}

impl PanelRef {
    pub fn id(&self) -> &str {
        match self {
            Self::Provider(id) | Self::Session(id) => id,
        }
    }
}

/// The bundled icon a panel names, else the extensions' puzzle piece.
pub fn icon(name: Option<&str>) -> IconName {
    name.and_then(crate::features::genui::bundled_icon)
        .unwrap_or(IconName::Puzzle)
}

/// A provider's rail icon: its configured SVG, painted as a mask like the
/// bundled icons, else the puzzle piece.
pub fn provider_icon(svg: Option<&Arc<[u8]>>) -> Icon {
    match svg {
        Some(svg) => Icon::default().data(svg),
        None => Icon::new(IconName::Puzzle),
    }
}

/// Where the shown panel comes from.
enum Source {
    Session(WeakEntity<SessionView>),
    Provider(Entity<Providers>),
}

/// What a render draws: the panel, and what its actions do.
struct Shown {
    panel: Option<std::rc::Rc<Panel>>,
    origin: Origin,
}

enum Origin {
    Session(Entity<SessionView>),
    Provider {
        providers: Entity<Providers>,
        state: State,
        ready: bool,
        icon: Option<Arc<[u8]>>,
        logo: Option<Arc<Image>>,
    },
}

#[derive(Default)]
pub struct ExtensionPanelDock {
    id: String,
    source: Option<Source>,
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
        let same = matches!(&self.source,
            Some(Source::Session(weak)) if weak.entity_id() == session.entity_id());
        if same && self.id == id {
            return;
        }
        if !same {
            self._observe = Some(cx.observe(&session, |_, _, cx| cx.notify()));
            self.source = Some(Source::Session(session.downgrade()));
        }
        self.id = id.to_string();
        cx.notify();
    }

    /// Show provider `id`'s panel, redrawn as the providers change.
    pub fn follow_provider(
        &mut self,
        providers: Entity<Providers>,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let same = matches!(&self.source,
            Some(Source::Provider(entity)) if entity.entity_id() == providers.entity_id());
        if same && self.id == id {
            return;
        }
        if !same {
            self._observe = Some(cx.observe(&providers, |_, _, cx| cx.notify()));
            self.source = Some(Source::Provider(providers));
        }
        self.id = id.to_string();
        cx.notify();
    }

    fn shown(&self, cx: &App) -> Option<Shown> {
        match self.source.as_ref()? {
            Source::Session(weak) => {
                let session = weak.upgrade()?;
                let panel = session.read(cx).extension_panel(&self.id);
                Some(Shown {
                    panel,
                    origin: Origin::Session(session),
                })
            }
            Source::Provider(providers) => {
                let provider = providers.read(cx).get(&self.id)?;
                Some(Shown {
                    panel: provider.panel(),
                    origin: Origin::Provider {
                        providers: providers.clone(),
                        state: provider.state().clone(),
                        ready: provider.accepts_actions(),
                        icon: provider.icon(),
                        logo: provider.logo(),
                    },
                })
            }
        }
    }

    /// One action's button: an agent's runs its registered `/command`, a
    /// provider's sends its id back; one of the other form is disabled.
    fn render_action(
        &self,
        selector: String,
        action: &Action,
        origin: &Origin,
        cx: &App,
    ) -> ActionButton {
        let button = ActionButton::new(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .xsmall()
            .label(action.label.clone());
        match origin {
            Origin::Session(session) => {
                let command = action.command.clone();
                let ready = command
                    .as_deref()
                    .is_some_and(|command| session.read(cx).panel_command_ready(command));
                let session = session.downgrade();
                button.disabled(!ready).on_click(move |_, _, cx| {
                    if let Some(command) = &command {
                        let _ = session
                            .update(cx, |session, cx| session.run_panel_command(command, cx));
                    }
                })
            }
            Origin::Provider {
                providers, ready, ..
            } => {
                let target = action.id.clone();
                let providers = providers.clone();
                let id = self.id.clone();
                button
                    .disabled(!ready || target.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(target) = &target {
                            providers.update(cx, |providers, _| {
                                providers.send_action(&id, target);
                            });
                        }
                    })
            }
        }
    }

    fn render_item(
        &self,
        key: (usize, usize),
        item: &Item,
        origin: &Origin,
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
            self.render_action(selector, action, origin, cx)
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

    fn render_sections(&self, panel: &Panel, origin: &Origin, cx: &App) -> Vec<AnyElement> {
        let Body::Items(sections) = &panel.body;
        sections
            .iter()
            .enumerate()
            .map(|(s, section)| {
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
                            .map(|(i, item)| self.render_item((s, i), item, origin, cx)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// A provider that isn't running: what it is doing, and for a failed
    /// one its last stderr line.
    fn render_state(state: &State, cx: &App) -> Option<AnyElement> {
        if *state == State::Running {
            return None;
        }
        let (color, reason) = match state {
            State::Failed(reason) => (ui::danger(), reason.clone()),
            _ => (ui::muted(), None),
        };
        Some(
            v_flex()
                .debug_selector(|| "panel-provider-state".into())
                .gap_1()
                .px_3()
                .py_2()
                .rounded_lg()
                .bg(ui::surface())
                .child(
                    div()
                        .text_sm()
                        .text_color(color)
                        .child(language::text(cx, state.label_key())),
                )
                .when_some(reason, |d, reason| {
                    d.child(
                        div()
                            .debug_selector(|| "panel-provider-stderr".into())
                            .text_xs()
                            .text_color(ui::muted())
                            .child(reason),
                    )
                })
                .into_any_element(),
        )
    }
}

impl Render for ExtensionPanelDock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("ExtensionPanelDock");
        let hide = language::text(cx, "extension_panel.hide");
        let shown = self.shown(cx);
        let panel = shown.as_ref().and_then(|shown| shown.panel.clone());
        let title = panel
            .as_ref()
            .map(|panel| panel.title.clone())
            .unwrap_or_else(|| self.id.clone());
        let description = panel.as_ref().and_then(|panel| panel.description.clone());
        let (header_icon, logo, state) = match shown.as_ref().map(|shown| &shown.origin) {
            Some(Origin::Provider {
                icon, logo, state, ..
            }) => (
                provider_icon(icon.as_ref()),
                logo.clone(),
                Some(state.clone()),
            ),
            _ => (
                Icon::new(icon(panel.as_ref().and_then(|panel| panel.icon.as_deref()))),
                None,
                None,
            ),
        };
        let mut blocks = Vec::new();
        if let Some(state) = &state {
            blocks.extend(Self::render_state(state, cx));
        }
        if let (Some(shown), Some(panel)) = (&shown, &panel) {
            blocks.extend(self.render_sections(panel, &shown.origin, cx));
        }
        let empty = panel.as_ref().is_none_or(|panel| {
            let Body::Items(sections) = &panel.body;
            sections.iter().all(|section| section.items.is_empty())
        });
        let body = if empty && state.as_ref().is_none_or(|state| *state == State::Running) {
            v_flex()
                .pt_10()
                .px_4()
                .items_center()
                .gap_2()
                .child(header_icon.clone().text_color(ui::faint()))
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(ui::muted())
                        .child(language::text(cx, "extension_panel.empty")),
                )
                .into_any_element()
        } else {
            v_flex()
                .id("extension-panel-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_4()
                .py_3()
                .gap_4()
                .children(blocks)
                .into_any_element()
        };
        let mark = match logo {
            Some(logo) => div()
                .debug_selector(|| "extension-panel-logo".into())
                .flex_none()
                .size(rems(28. / 16.))
                .child(img(logo).size_full().object_fit(ObjectFit::Contain))
                .into_any_element(),
            None => header_icon
                .small()
                .text_color(ui::muted())
                .into_any_element(),
        };
        v_flex()
            .debug_selector(|| "extension-panel-dock".into())
            .size_full()
            .min_h_0()
            .child(
                ui::screen_header()
                    .child(mark)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::fg())
                                    .child(title),
                            )
                            .when_some(description, |d, description| {
                                d.child(
                                    div()
                                        .debug_selector(|| "extension-panel-description".into())
                                        .text_xs()
                                        .text_color(ui::muted())
                                        .child(description),
                                )
                            }),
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
