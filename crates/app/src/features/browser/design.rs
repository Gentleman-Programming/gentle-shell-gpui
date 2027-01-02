//! Gentle Design's canvas as a view of the app: the app draws the bar around
//! the designs in its own theme and the page draws only the artboards. The
//! two talk through an object the app puts in the page before its first
//! script (gentle-shell, `docs/desktop-rpc.md`, "Design canvas page"). A
//! canvas that doesn't know it keeps its own controls, and its card the
//! browser's header.

use std::hash::{BuildHasher as _, RandomState};

use gentle_core::design_canvas::{self, Canvas, HOST_VERSION, Message, Tool};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use serde_json::{Value, json};

use super::*;
use crate::shared::themes;

/// What the page of a design card turned out to be.
#[derive(Default)]
pub(super) enum DesignPage {
    /// It didn't say yet.
    #[default]
    Loading,
    /// A canvas that leaves its controls to the app.
    Hosted(Box<Canvas>),
    /// An older canvas, with its own controls.
    Own,
}

/// The app's side of one canvas, given to the web view as it is built.
#[derive(Clone)]
pub(super) struct DesignHost {
    /// The canvas's root URL: no other page gets the object.
    root: String,
    /// Starts the messages of this page. Artboards run scripts of their own
    /// in frames that can reach the same channel on some systems; they don't
    /// know it.
    prefix: String,
    messages: async_channel::Sender<String>,
}

impl DesignHost {
    pub(super) fn new(root: String, messages: async_channel::Sender<String>) -> Self {
        let random = || RandomState::new().hash_one(&root);
        let prefix = format!("gentle:design:{:016x}{:016x}:", random(), random());
        Self {
            root,
            prefix,
            messages,
        }
    }

    pub(super) fn root(&self) -> &str {
        &self.root
    }

    /// `body` is a message of this canvas: it is passed on.
    pub(super) fn relay(&self, body: &str) {
        if let Some(message) = body.strip_prefix(&self.prefix) {
            let _ = self.messages.try_send(message.to_string());
        }
    }

    /// Runs in the page before its first script.
    pub(super) fn script(&self, cx: &App) -> String {
        const SCRIPT: &str = r#"(function(){
if(window!==window.top||!location.href.startsWith(__ROOT__))return;
var host=window.gentleDesignHost={version:__VERSION__,look:__LOOK__,language:__LANGUAGE__,send:function(message){window.ipc.postMessage(__PREFIX__+JSON.stringify(message))}};
addEventListener("load",function(){if(!host.connected)host.send({type:"unsupported"})});
})()"#;
        SCRIPT
            .replace("__ROOT__", &json!(self.root).to_string())
            .replace("__VERSION__", &HOST_VERSION.to_string())
            .replace("__LOOK__", &look().to_string())
            .replace("__LANGUAGE__", &json!(language::code(cx)).to_string())
            .replace("__PREFIX__", &json!(self.prefix).to_string())
    }
}

/// The app's theme for the page. The glass themes are see-through; a page
/// has nothing behind it, so its colors are solid.
fn look() -> Value {
    let hex = |color: Hsla, alpha: f32| {
        let color = Rgba::from(color);
        let byte = |c: f32| (c.clamp(0., 1.) * 255.).round() as u8;
        let (r, g, b) = (byte(color.r), byte(color.g), byte(color.b));
        match byte(alpha) {
            255 => format!("#{r:02x}{g:02x}{b:02x}"),
            a => format!("#{r:02x}{g:02x}{b:02x}{a:02x}"),
        }
    };
    let solid = |color| hex(color, 1.);
    themes::palette(|p| {
        json!({
            "scheme": if p.light { "light" } else { "dark" },
            "colors": {
                "bg": solid(p.well),
                "stage": solid(p.well),
                "panel": solid(p.popover),
                "border": solid(p.border_strong),
                "text": solid(p.fg),
                "muted": solid(p.muted),
                "accent": solid(p.accent),
                "accent-text": solid(p.on_accent),
                "accent-wash": hex(p.accent, 0.06),
                "highlight-wash": hex(p.accent, 0.12),
                "danger": solid(p.danger),
                "focus": solid(p.warning),
                "pin": solid(p.accent),
                "pin-resolved": solid(p.faint),
                "success": solid(p.success),
            },
        })
    })
}

/// Under this width, in rems at 16 px, the way back and the comments button
/// show their icon alone and the tools their word, so the comments fit beside
/// them.
const NARROW: f32 = 640.;

/// The preview sizes of an open artboard, and their texts.
const SIZES: [(&str, &str); 4] = [
    ("phone", "design.size.phone"),
    ("tablet", "design.size.tablet"),
    ("desktop", "design.size.desktop"),
    ("all", "design.size.all"),
];

/// The arrangements of the artboards, their texts and icons.
const ARRANGEMENTS: [(&str, &str, IconName); 3] = [
    ("row", "design.arrange.row", IconName::Columns2),
    ("column", "design.arrange.column", IconName::Rows2),
    ("grid", "design.arrange.grid", IconName::LayoutDashboard),
];

/// A command the bar sends, and how its menu shows it.
struct Choice {
    label: String,
    icon: Option<IconName>,
    checked: bool,
    command: Value,
}

/// Adds `choices` to a menu of `panel`'s bar.
fn choose(menu: PopupMenu, choices: &[Choice], panel: &WeakEntity<BrowserPanel>) -> PopupMenu {
    choices.iter().fold(menu, |menu, choice| {
        let panel = panel.clone();
        let command = choice.command.clone();
        let mut item = PopupMenuItem::new(choice.label.clone()).checked(choice.checked);
        if let Some(icon) = choice.icon {
            item = item.icon(Icon::new(icon));
        }
        menu.item(item.on_click(move |_, _, cx| {
            let _ = panel.update(cx, |panel, cx| panel.tell(command.clone(), cx));
        }))
    })
}

impl BrowserPanel {
    /// The canvas leaves its controls to the app, or didn't say yet.
    pub(super) fn draws_design(&self) -> bool {
        self.is_design() && !matches!(self.design, DesignPage::Own)
    }

    pub(super) fn canvas(&self) -> Option<&Canvas> {
        match &self.design {
            DesignPage::Hosted(canvas) => Some(canvas),
            _ => None,
        }
    }

    /// The page sent `text`.
    pub(super) fn hear_design(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.is_design() {
            return;
        }
        match design_canvas::message(text) {
            Some(Message::State(canvas)) => {
                // A view built later opens the design chosen in the bar.
                let root = design_canvas::root(&self.url);
                if let Some(slug) = &canvas.slug
                    && design_slug(&self.url) != Some(slug)
                    && let Some(url) = design_canvas::design_url(&root, slug)
                {
                    self.set_url(url, cx);
                }
                let before = self.canvas().and_then(|c| c.active_comment.clone());
                self.reveal_comment(before.as_deref(), &canvas);
                self.design = DesignPage::Hosted(canvas);
            }
            Some(Message::Pick(pick)) => {
                // Only an element of the design on screen.
                let known = self.canvas().is_some_and(|canvas| {
                    canvas.slug.as_ref() == Some(&pick.slug)
                        && canvas.artboards.iter().any(|a| a.file == pick.file)
                });
                if known {
                    cx.emit(BrowserEvent::PickedElement(pick.text()));
                }
                return;
            }
            Some(Message::Unsupported) => self.design = DesignPage::Own,
            None => return,
        }
        cx.notify();
    }

    /// Sends the page a command of the contract.
    pub(super) fn tell(&self, command: Value, cx: &mut App) {
        let script = format!("window.gentleDesignHost?.receive?.({command})");
        self.surface
            .update(cx, |surface, _| surface.evaluate(&script));
    }

    /// The picked element was sent or removed: the page lets go of it.
    pub(crate) fn clear_pick(&self, cx: &mut App) {
        self.tell(json!({"type": "clear"}), cx);
    }

    /// How many times the page was told to let go of its element.
    #[cfg(test)]
    pub(crate) fn picks_cleared(&self, cx: &App) -> usize {
        let sent = self.surface.read(cx).evaluated.borrow();
        sent.iter()
            .filter(|script| script.contains("\"clear\""))
            .count()
    }

    /// The theme changed: the page follows it.
    pub(super) fn send_look(&self, cx: &mut App) {
        if self.canvas().is_some() {
            self.tell(json!({"type": "look", "look": look()}), cx);
        }
    }

    /// The interface language changed: the page follows it.
    pub(super) fn send_language(&self, cx: &mut App) {
        if self.canvas().is_some() {
            let language = language::code(cx);
            self.tell(json!({"type": "language", "language": language}), cx);
        }
    }

    fn narrow(&self, window: &Window) -> bool {
        let least = rems(NARROW / 16.).to_pixels(window.rem_size());
        self.geometry
            .card
            .get()
            .is_some_and(|card| card.size.width < least)
    }

    /// The bar around the designs: what is open and what to do with it, then
    /// the tools.
    pub(super) fn design_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let narrow = self.narrow(window);
        v_flex()
            .flex_shrink_0()
            .child(
                // In a card too narrow for both, the buttons go under the title.
                self.header_row(IconName::Palette, cx)
                    .flex_wrap()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .overflow_hidden()
                            .children(
                                self.canvas()
                                    .filter(|canvas| canvas.focus.is_some())
                                    .map(|_| self.back_button(narrow, cx)),
                            )
                            .child(self.design_title(cx))
                            .children(self.canvas().map(|canvas| self.design_status(canvas))),
                    )
                    .child(
                        ui::header_actions()
                            .ml_auto()
                            .gap_0p5()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .children(self.take_over(cx))
                            .child(self.implement_menu(cx))
                            .child(self.design_menu(cx))
                            .children(self.window_buttons(cx)),
                    ),
            )
            .children(
                self.canvas()
                    .map(|canvas| self.design_tools(canvas, narrow, cx)),
            )
            .into_any_element()
    }

    /// The design's name, which leaves its room to what to do next when both
    /// don't fit.
    fn design_title(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let says = self
            .canvas()
            .is_some_and(|canvas| !canvas.status.text.is_empty());
        let mut title = h_flex().min_w_0().child(self.design_picker(cx));
        if says {
            title.style().flex_shrink = Some(1000.);
        }
        title
    }

    /// The design's name, and the others to change to when there are some.
    fn design_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let title = self.title(cx);
        let others: Vec<Choice> = self
            .canvas()
            .filter(|canvas| canvas.designs.len() > 1)
            .map(|canvas| {
                let choice = |design: &design_canvas::Design| Choice {
                    label: design.title.clone(),
                    icon: None,
                    checked: canvas.slug.as_ref() == Some(&design.slug),
                    command: json!({"type": "open", "slug": design.slug}),
                };
                canvas.designs.iter().map(choice).collect()
            })
            .unwrap_or_default();
        if others.is_empty() {
            return div()
                .debug_selector(|| "design-title".into())
                .min_w_0()
                .truncate()
                .text_size(rems(12.5 / 16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ui::fg())
                .child(title)
                .into_any_element();
        }
        let panel = cx.entity().downgrade();
        div()
            .debug_selector(|| "design-picker".into())
            .min_w_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                ActionButton::new("design-picker")
                    .ghost()
                    .xsmall()
                    .text_color(ui::fg())
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .aria_description(language::text(cx, "design.picker"))
                    .dropdown_caret(true)
                    .label(title)
                    .dropdown_menu(move |menu, _, _| choose(menu.scrollable(true), &others, &panel))
                    .on_open_change(|open, window, cx| {
                        popover_open("design-picker", *open, window, cx)
                    }),
            )
            .into_any_element()
    }

    /// Implement: the artboard to build is chosen in its menu, which is the
    /// second step before anything is sent.
    fn implement_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let artboards: Vec<Choice> = self
            .canvas()
            .map(|canvas| {
                let choice = |artboard: &design_canvas::Artboard| Choice {
                    label: artboard.title.clone(),
                    icon: None,
                    checked: false,
                    command: json!({"type": "implement", "file": artboard.file}),
                };
                canvas.artboards.iter().map(choice).collect()
            })
            .unwrap_or_default();
        let heading = language::text(cx, "design.implement_heading");
        let panel = cx.entity().downgrade();
        div().debug_selector(|| "design-implement".into()).child(
            ActionButton::new("design-implement")
                .primary()
                .xsmall()
                .disabled(artboards.is_empty())
                .label(language::text(cx, "design.implement"))
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    choose(
                        menu.scrollable(true).label(heading.clone()),
                        &artboards,
                        &panel,
                    )
                })
                .on_open_change(|open, window, cx| {
                    popover_open("design-implement", *open, window, cx)
                }),
        )
    }

    /// What is used now and then: the arrangement, and where the view goes.
    fn design_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let arrangements: Vec<Choice> = self
            .canvas()
            .map(|canvas| {
                ARRANGEMENTS
                    .into_iter()
                    .map(|(name, label, icon)| Choice {
                        label: language::text(cx, label),
                        icon: Some(icon),
                        checked: canvas.arrangement.as_deref() == Some(name),
                        command: json!({"type": "arrange", "arrangement": name}),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let loading = self.canvas().is_none();
        let reload = language::text(cx, "browser.reload");
        let outside = language::text(cx, "browser.open_external");
        let in_pane = self.pane.is_some();
        let to_pane = language::text(cx, "browser.to_pane");
        let (mode, moved, icon) = if !in_pane && self.mode == Mode::Docked {
            (
                Mode::Floating,
                "browser.mode.float",
                IconName::PictureInPicture2,
            )
        } else {
            (Mode::Docked, "browser.mode.dock", IconName::PanelRight)
        };
        let moved = language::text(cx, moved);
        let url = self.url.clone();
        let panel = cx.entity().downgrade();
        let more = language::text(cx, "design.more");
        let button = ActionButton::new("design-more")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis))
            .aria_label(more.clone())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let url = url.clone();
                // A design that loaded keeps itself up to date.
                let menu = match loading {
                    true => {
                        let panel = panel.clone();
                        menu.item(
                            PopupMenuItem::new(reload.clone())
                                .icon(Icon::new(IconName::RotateCw))
                                .on_click(move |_, _, cx| {
                                    let _ = panel.update(cx, |panel, cx| panel.reload(cx));
                                }),
                        )
                    }
                    false => menu,
                };
                let menu = choose(menu, &arrangements, &panel);
                let menu = if arrangements.is_empty() {
                    menu
                } else {
                    menu.separator()
                };
                let menu = menu.item(
                    PopupMenuItem::new(outside.clone())
                        .icon(Icon::new(IconName::ArrowUpRight))
                        .on_click(move |_, _, cx| external::open(&url, cx)),
                );
                let menu = if in_pane {
                    menu
                } else {
                    let panel = panel.clone();
                    menu.item(
                        PopupMenuItem::new(to_pane.clone())
                            .icon(Icon::new(IconName::Columns2))
                            .on_click(move |_, _, cx| {
                                let _ = panel.update(cx, |_, cx| cx.emit(BrowserEvent::Promote));
                            }),
                    )
                };
                let panel = panel.clone();
                menu.item(
                    PopupMenuItem::new(moved.clone())
                        .icon(Icon::new(icon))
                        .on_click(move |_, _, cx| {
                            let _ = panel.update(cx, |panel, cx| panel.set_mode(mode, cx));
                        }),
                )
            })
            .on_open_change(|open, window, cx| popover_open("design-more", *open, window, cx));
        self.tipped(button, more)
    }

    /// The tools over the designs. They wrap in a narrow card: none of them
    /// is ever cut.
    fn design_tools(
        &self,
        canvas: &Canvas,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tools = [
            (Tool::Move, IconName::Hand, "design.tool.move"),
            (
                Tool::Select,
                IconName::SquareMousePointer,
                "design.tool.select",
            ),
            (
                Tool::Comment,
                IconName::MessageSquare,
                "design.tool.comment",
            ),
        ];
        let options = tools.map(|(_, icon, label)| (icon, language::text(cx, label)));
        let words = tools.map(|(.., label)| language::text(cx, label));
        let label = language::text(cx, "design.tools");
        let chosen = tools.iter().position(|(tool, ..)| *tool == canvas.tool);
        let panel = cx.entity().downgrade();
        let choose = move |ix: &usize, _: &mut Window, cx: &mut App| {
            let command = json!({"type": "tool", "tool": tools[*ix].0.name()});
            let _ = panel.update(cx, |panel, cx| panel.tell(command, cx));
        };
        let comments = div()
            .ml_auto()
            .child(self.comments_button(canvas, narrow, cx));
        let (beside, last) = match narrow {
            true => (Some(comments), None),
            false => (None, Some(comments)),
        };
        h_flex()
            .debug_selector(|| "design-tools".into())
            .flex_wrap()
            .px_2()
            .pb_1p5()
            .map(|row| if narrow { row.gap_x_1() } else { row.gap_x_3() })
            .gap_y_1()
            .child(match narrow {
                true => ui::segmented("design-tool", label, &words, chosen, choose),
                false => ui::segmented_icons("design-tool", label, &options, chosen, choose),
            })
            .children(beside)
            .child(match &canvas.focus {
                Some(_) => self
                    .size_tools(canvas, cx)
                    .debug_selector(|| "design-sizes".into())
                    .into_any_element(),
                None => self.zoom_tools(canvas, cx).into_any_element(),
            })
            .children(last)
    }

    /// What the canvas did last, or why it couldn't. Beside the title, where
    /// there is room for it; the whole text is in the tooltip.
    fn design_status(&self, canvas: &Canvas) -> AnyElement {
        let text = canvas.status.text.clone();
        let line = div()
            .debug_selector(|| "design-status".into())
            .truncate()
            .text_xs()
            .text_color(if canvas.status.error {
                ui::danger()
            } else {
                ui::faint()
            })
            .child(text.clone());
        if text.is_empty() {
            return line.flex_1().into_any_element();
        }
        self.tipped(line, text)
            .flex_auto()
            .min_w_0()
            .into_any_element()
    }

    /// A button of the tools that sends the page `command`.
    fn design_button(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        command: Value,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = ActionButton::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(icon))
            .on_click(cx.listener(move |this, _, _, cx| this.tell(command.clone(), cx)));
        self.tipped_button(button, language::text(cx, label))
    }

    fn zoom_tools(&self, canvas: &Canvas, cx: &mut Context<Self>) -> impl IntoElement {
        let zoom = |to: &str| json!({"type": "zoom", "to": to});
        h_flex()
            .flex_none()
            .gap_0p5()
            .child(self.design_button(
                "design-zoom-out",
                IconName::ZoomOut,
                "design.zoom_out",
                zoom("out"),
                cx,
            ))
            .child(
                div()
                    .debug_selector(|| "design-zoom".into())
                    .min_w(rems(36. / 16.))
                    .text_center()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(format!("{}%", canvas.zoom)),
            )
            .child(self.design_button(
                "design-zoom-in",
                IconName::ZoomIn,
                "design.zoom_in",
                zoom("in"),
                cx,
            ))
            .child(self.design_button(
                "design-zoom-fit",
                IconName::Scan,
                "design.zoom_fit",
                zoom("fit"),
                cx,
            ))
    }

    /// An open artboard shows at its real size: its preview sizes take the
    /// zoom's place.
    fn size_tools(&self, canvas: &Canvas, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = cx.entity().downgrade();
        ui::segmented(
            "design-size",
            language::text(cx, "design.sizes"),
            &SIZES.map(|(_, label)| language::text(cx, label)),
            SIZES.iter().position(|(size, _)| *size == canvas.size),
            move |ix, _, cx| {
                let command = json!({"type": "size", "size": SIZES[*ix].0});
                let _ = panel.update(cx, |panel, cx| panel.tell(command, cx));
            },
        )
    }

    /// The way from an open artboard to all of them, before the title.
    fn back_button(&self, short: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let button = ActionButton::new("design-back")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::ArrowLeft))
            .when(!short, |button| {
                button.label(language::text(cx, "design.back.label"))
            })
            .on_click(
                cx.listener(|this, _, _, cx| this.tell(json!({"type": "focus", "file": null}), cx)),
            );
        div()
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.tipped_button(button, language::text(cx, "design.back")))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};

    use super::{BrowserEvent, BrowserPanel, DesignHost, popovers_open};

    const ROOT: &str = "http://127.0.0.1:1/tok/";

    /// The state the page sends for two designs, `over` its fields.
    fn state(over: Value) -> String {
        let mut state = json!({
            "type": "state",
            "designs": [{"slug": "alpha", "title": "Alpha"}, {"slug": "beta", "title": "Beta"}],
            "slug": "alpha", "title": "Alpha",
            "artboards": [{"file": "01-a.html", "title": "First"}, {"file": "02-b.html", "title": "Second"}],
            "focus": null, "tool": "move", "zoom": 64, "size": "desktop", "arrangement": "row",
            "comments": [], "activeComment": null, "collect": false, "panel": false,
            "status": {"text": "", "error": false},
        });
        for (key, value) in over.as_object().unwrap() {
            state[key] = value.clone();
        }
        state.to_string()
    }

    /// A card on design `alpha`, drawn.
    fn design_card(cx: &mut TestAppContext) -> (Entity<BrowserPanel>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let (panel, cx) = cx.add_window_view(|_, cx| {
            BrowserPanel::new(format!("{ROOT}d/alpha/"), Some("Design canvas".into()), cx)
        });
        cx.run_until_parked();
        (panel, cx)
    }

    /// The page says `message`, through the channel its web view uses.
    fn say(panel: &Entity<BrowserPanel>, message: &str, cx: &mut VisualTestContext) {
        panel.read_with(cx, |panel, cx| {
            let host = panel.surface.read(cx).design.clone().unwrap();
            host.relay(&format!("{}{message}", host.prefix));
        });
        cx.run_until_parked();
    }

    /// The commands sent to the page so far.
    fn told(panel: &Entity<BrowserPanel>, cx: &VisualTestContext) -> Vec<Value> {
        panel.read_with(cx, |panel, cx| {
            let sent = panel.surface.read(cx).evaluated.borrow().clone();
            sent.iter()
                .map(|script| {
                    let command = script
                        .strip_prefix("window.gentleDesignHost?.receive?.(")
                        .and_then(|script| script.strip_suffix(')'))
                        .expect("a command of the contract");
                    serde_json::from_str(command).unwrap()
                })
                .collect()
        })
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// S1: nothing of a browser around a design, from the first frame.
    #[gpui::test]
    fn a_design_shows_no_address_and_no_browser_buttons(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        let browser = |cx: &mut VisualTestContext| {
            ["browser-address", "Copy address", "Reload"]
                .into_iter()
                .filter(|selector| cx.debug_bounds(selector).is_some())
                .collect::<Vec<_>>()
        };
        assert!(browser(cx).is_empty());
        say(&panel, &state(json!({})), cx);
        assert!(browser(cx).is_empty());
        for selector in ["design-picker", "design-implement", "design-tools", "Close"] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector}");
        }
        assert_eq!(panel.read_with(cx, |panel, cx| panel.title(cx)), "Alpha");

        // Another page in the same card is a browser again.
        panel.update(cx, |panel, cx| {
            panel.navigate("http://localhost:3000/".into(), None, cx)
        });
        cx.run_until_parked();
        assert_eq!(browser(cx).len(), 3);
        assert!(cx.debug_bounds("design-tools").is_none());
    }

    /// A design whose page doesn't load can be tried again from the menu.
    #[gpui::test]
    fn a_design_that_does_not_load_can_be_reloaded(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        let reloads = |cx: &VisualTestContext| {
            panel.read_with(cx, |panel, cx| panel.surface.read(cx).reloads)
        };
        click("More options", cx);
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(reloads(cx), 1);
        // One that loaded keeps itself up to date.
        say(&panel, &state(json!({})), cx);
        click("More options", cx);
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(reloads(cx), 1);
    }

    /// S5: a canvas that doesn't know the contract keeps the browser's header.
    #[gpui::test]
    fn an_older_canvas_keeps_the_browser_header(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        say(&panel, r#"{"type":"unsupported"}"#, cx);
        assert!(cx.debug_bounds("browser-address").is_some());
        assert!(cx.debug_bounds("design-implement").is_none());
        assert!(panel.read_with(cx, |panel, _| panel.is_design()));
    }

    #[gpui::test]
    fn the_tools_tell_the_page_what_to_do(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        say(&panel, &state(json!({})), cx);
        for button in ["Zoom out", "Zoom in", "Show all the designs"] {
            click(button, cx);
        }
        say(&panel, &state(json!({"focus": "01-a.html"})), cx);
        assert!(cx.debug_bounds("Zoom in").is_none(), "it is at its size");
        click("Back to all the designs", cx);
        assert_eq!(
            told(&panel, cx),
            [
                json!({"type": "zoom", "to": "out"}),
                json!({"type": "zoom", "to": "in"}),
                json!({"type": "zoom", "to": "fit"}),
                json!({"type": "focus", "file": null}),
            ]
        );
    }

    /// Implement asks which artboard: its button alone sends nothing.
    #[gpui::test]
    fn implement_sends_only_the_chosen_artboard(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        say(&panel, &state(json!({})), cx);
        click("design-implement", cx);
        assert!(told(&panel, cx).is_empty());
        assert!(
            cx.update(|_, cx| popovers_open(cx)),
            "the page gives way to the menu"
        );
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert_eq!(
            told(&panel, cx),
            [json!({"type": "implement", "file": "02-b.html"})]
        );
        assert!(!cx.update(|_, cx| popovers_open(cx)));
    }

    /// A page shown again loads the design chosen in the bar, and a card
    /// whose page left the canvas is a browser's.
    #[gpui::test]
    fn the_address_follows_the_design(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        say(&panel, &state(json!({"slug": "beta", "title": "Beta"})), cx);
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.url(), format!("{ROOT}d/beta/"));
            assert!(panel.is_design());
        });
        panel.update(cx, |panel, cx| {
            panel.set_url("https://example.com/".into(), cx)
        });
        assert!(!panel.read_with(cx, |panel, _| panel.is_design()));
    }

    /// S4: an element of the design on screen goes out as the agent reads it.
    #[gpui::test]
    fn a_picked_element_is_handed_over(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = picked.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&panel, move |_, event: &BrowserEvent, _| {
                if let BrowserEvent::PickedElement(text) = event {
                    heard.borrow_mut().push(text.clone());
                }
            })
        });
        let pick = |file: &str| {
            json!({"type": "pick", "slug": "alpha", "file": file, "title": "First",
                   "selector": "h1", "excerpt": "Hi", "viewport": null})
            .to_string()
        };
        say(&panel, &pick("01-a.html"), cx);
        assert!(picked.borrow().is_empty(), "no design on screen yet");
        say(&panel, &state(json!({"tool": "select"})), cx);
        say(&panel, &pick("01-a.html"), cx);
        say(&panel, &pick("../other.html"), cx);
        assert_eq!(
            *picked.borrow(),
            [
                r#"<design-element file="design/alpha/01-a.html" artboard="First" selector="h1" text="Hi"/>"#
            ]
        );
    }

    /// Only the canvas's own messages count: an artboard's script doesn't
    /// know what they start with.
    #[gpui::test]
    fn a_message_without_the_pages_code_is_ignored(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        let forged = state(json!({"title": "Forged"}));
        panel.read_with(cx, |panel, cx| {
            let host = panel.surface.read(cx).design.clone().unwrap();
            host.relay(&forged);
            host.relay(&format!("gentle:design:{forged}"));
            let other = DesignHost::new(ROOT.into(), panel.design_messages.clone());
            assert_ne!(host.prefix, other.prefix);
        });
        cx.run_until_parked();
        assert!(panel.read_with(cx, |panel, _| panel.canvas().is_none()));
    }

    /// The page gets the app's side only in the canvas the card shows, in the
    /// app's language, and a canvas started again gets one of its own.
    #[gpui::test]
    fn each_canvas_gets_its_own_host(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        let host = |cx: &mut VisualTestContext| {
            panel.read_with(cx, |panel, cx| panel.surface.read(cx).design.clone())
        };
        let first = host(cx).unwrap();
        let script = cx.update(|_, cx| first.script(cx));
        assert!(script.contains(&format!("startsWith(\"{ROOT}\")")));
        assert!(script.contains("version:1,") && script.contains("language:\"en\""));
        assert!(!script.contains("__"), "{script}");
        let open = |url: String, cx: &mut VisualTestContext| {
            panel.update(cx, |panel, cx| panel.navigate(url, Some("D".into()), cx));
            cx.run_until_parked();
        };
        open(format!("{ROOT}d/beta/"), cx);
        assert_eq!(host(cx).unwrap().prefix, first.prefix);
        open("http://127.0.0.1:2/new/d/beta/".into(), cx);
        let second = host(cx).unwrap();
        assert_eq!(second.root(), "http://127.0.0.1:2/new/");
        assert_ne!(second.prefix, first.prefix);
    }

    fn comments() -> Value {
        json!([
            {"id": "a", "number": 1, "file": "01-a.html", "text": "Bigger title", "open": true, "sent": true},
            {"id": "b", "number": 2, "file": "02-b.html", "text": "Done", "open": false, "sent": true},
            {"id": "c", "number": 3, "file": "02-b.html", "text": "Less red", "open": true, "sent": false},
        ])
    }

    /// The list shows beside the designs when the page says so: its own pins
    /// open it too.
    #[gpui::test]
    fn the_comments_list_follows_the_page(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        say(&panel, &state(json!({"comments": comments()})), cx);
        assert!(cx.debug_bounds("design-comment-list").is_none());
        click("design-comments", cx);
        assert_eq!(told(&panel, cx), [json!({"type": "panel", "open": true})]);

        let shown = |over: Value| {
            let mut all = json!({"comments": comments(), "panel": true});
            all.as_object_mut()
                .unwrap()
                .extend(over.as_object().unwrap().clone());
            state(all)
        };
        say(&panel, &shown(json!({})), cx);
        let rows = |cx: &mut VisualTestContext| {
            ["design-comment-1", "design-comment-2", "design-comment-3"]
                .map(|row| cx.debug_bounds(row).is_some())
        };
        assert_eq!(rows(cx), [true, false, true], "the open ones");
        // A pin of a resolved comment brings its list.
        say(&panel, &shown(json!({"activeComment": "b"})), cx);
        assert_eq!(rows(cx), [false, true, false]);
    }

    #[gpui::test]
    fn the_comments_are_shown_settled_and_sent(cx: &mut TestAppContext) {
        let (panel, cx) = design_card(cx);
        let over = json!({"comments": comments(), "panel": true});
        say(&panel, &state(over), cx);
        click("design-comment-1", cx);
        click("design-comment-settle-1", cx);
        click("design-comments-send", cx);
        assert_eq!(
            told(&panel, cx),
            [
                json!({"type": "comment", "id": "a"}),
                json!({"type": "resolve", "id": "a", "open": false}),
                json!({"type": "sendAll"}),
            ]
        );
        let sent = json!([{"id": "a", "number": 1, "file": "gone.html", "text": "x", "open": true, "sent": true}]);
        say(&panel, &state(json!({"comments": sent, "panel": true})), cx);
        assert!(cx.debug_bounds("design-comments-send").is_none());
        // Only beside the comments it sends.
        let waits = json!({"comments": comments(), "panel": true});
        say(&panel, &state(waits), cx);
        assert!(cx.debug_bounds("design-comments-send").is_some());
        panel.update(cx, |panel, cx| {
            panel.resolved_comments = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("design-comments-send").is_none());
    }

    /// What to do next reads beside the title, and no message moves the tools or the designs.
    #[gpui::test]
    fn the_status_reads_beside_the_title(cx: &mut TestAppContext) {
        use gpui_kit::{px, size};
        let (panel, cx) = design_card(cx);
        panel.update_in(cx, |panel, window, cx| panel.maximize(window, cx));
        cx.simulate_resize(size(px(640.), px(600.)));
        say(&panel, &state(json!({})), cx);
        let tools = cx.debug_bounds("design-tools").unwrap();
        let status = json!({"text": "Click an element to comment on it", "error": false});
        say(&panel, &state(json!({"status": status})), cx);
        let status = cx.debug_bounds("design-status").unwrap();
        let implement = cx.debug_bounds("design-implement").unwrap();
        assert!(status.size.width > px(150.), "{status:?}");
        assert!(status.right() <= implement.left(), "{status:?}");
        assert!(status.bottom() <= tools.top(), "{status:?} {tools:?}");
        assert_eq!(cx.debug_bounds("design-tools").unwrap(), tools);
    }

    /// A narrow card keeps its bar short: the title and the buttons in one
    /// row, where the title leaves its room to what to do next, and the
    /// comments beside the tools.
    #[gpui::test]
    fn a_narrow_card_keeps_a_short_bar(cx: &mut TestAppContext) {
        use gpui_kit::{px, size};
        let (panel, cx) = design_card(cx);
        panel.update_in(cx, |panel, window, cx| panel.maximize(window, cx));
        cx.simulate_resize(size(px(380.), px(600.)));
        let status = json!({"text": "Click an element", "error": false});
        say(&panel, &state(json!({"status": status})), cx);
        let status = cx.debug_bounds("design-status").unwrap();
        let title = cx.debug_bounds("design-picker").unwrap();
        let implement = cx.debug_bounds("design-implement").unwrap();
        assert!(
            status.size.width > px(4.) * title.size.width.as_f32(),
            "{status:?} {title:?}"
        );
        assert!(
            status.bottom() > implement.top(),
            "{status:?} {implement:?}"
        );
        say(&panel, &state(json!({"focus": "01-a.html"})), cx);
        let comments = cx.debug_bounds("design-comments").unwrap();
        let sizes = cx.debug_bounds("design-sizes").unwrap();
        let back = cx.debug_bounds("Back to all the designs").unwrap();
        assert!(back.size.width < back.size.height * 1.5, "{back:?}");
        assert!(comments.bottom() <= sizes.top(), "{comments:?} {sizes:?}");
    }

    /// An open design's tools take one row beside the chat, like those of
    /// all of them: the way back is up with the title.
    #[gpui::test]
    fn an_open_design_keeps_its_tools_in_one_row(cx: &mut TestAppContext) {
        use gpui_kit::{px, size};
        let (panel, cx) = design_card(cx);
        panel.update_in(cx, |panel, window, cx| panel.maximize(window, cx));
        // The tests' font is wider than the app's, where this is some 650 px.
        cx.simulate_resize(size(px(750.), px(600.)));
        say(&panel, &state(json!({"comments": comments()})), cx);
        let all = cx.debug_bounds("design-tools").unwrap();
        say(
            &panel,
            &state(json!({"comments": comments(), "focus": "01-a.html"})),
            cx,
        );
        let one = cx.debug_bounds("design-tools").unwrap();
        assert_eq!(one.size.height, all.size.height);
        // The way back says so beside its arrow, before the title.
        let back = cx.debug_bounds("Back to all the designs").unwrap();
        let title = cx.debug_bounds("design-picker").unwrap();
        assert!(back.size.width > back.size.height * 1.5, "{back:?}");
        assert!(back.right() <= title.left(), "{back:?} {title:?}");
        // Under the chat there is less room: no word goes to a row of its own.
        cx.simulate_resize(size(px(500.), px(600.)));
        say(&panel, &state(json!({"comments": comments()})), cx);
        let less = cx.debug_bounds("design-tools").unwrap();
        assert_eq!(less.size.height, all.size.height);
    }

    /// A short card, as one under the chat, has room for a whole comment and
    /// the button that sends it.
    #[gpui::test]
    fn a_short_card_shows_a_whole_comment(cx: &mut TestAppContext) {
        use gpui_kit::{px, size};
        let (panel, cx) = design_card(cx);
        panel.update_in(cx, |panel, window, cx| panel.maximize(window, cx));
        cx.simulate_resize(size(px(500.), px(300.)));
        let unsent = comments()[2].clone();
        say(
            &panel,
            &state(json!({"comments": [unsent], "panel": true})),
            cx,
        );
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let rows = panel.read_with(cx, |panel, _| panel.comments_scroll.bounds());
        let first = cx.debug_bounds("design-comment-3").unwrap();
        assert!(first.bottom() <= rows.bottom(), "{first:?} {rows:?}");
    }

    /// In a narrow card the list goes under the designs, and nothing of the
    /// bar leaves the card.
    #[gpui::test]
    fn a_narrow_card_keeps_every_control_inside(cx: &mut TestAppContext) {
        use gpui_kit::{px, size};
        let (panel, cx) = design_card(cx);
        // The card fills the window, so each width is the card's.
        panel.update_in(cx, |panel, window, cx| panel.maximize(window, cx));
        for (width, scale) in [(320., 1.), (420., 1.5), (900., 1.)] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.update(|window, _| window.set_rem_size(px(16. * scale)));
            say(
                &panel,
                &state(json!({"comments": comments(), "panel": true})),
                cx,
            );
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            for control in [
                "design-implement",
                "More options",
                "Close",
                "Show all the designs",
                "design-comments",
                "design-comment-list",
            ] {
                let bounds = cx.debug_bounds(control).expect(control);
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= px(width),
                    "{control} at {width} px, {scale}: {bounds:?}"
                );
            }
            let list = cx.debug_bounds("design-comment-list").unwrap();
            assert_eq!(list.left() > px(width / 2.), width > 800., "{list:?}");
        }
        // Low as well as narrow (a card under its chat): under the designs
        // the list would have no room for a comment.
        cx.update(|window, _| window.set_rem_size(px(16.)));
        cx.simulate_resize(size(px(500.), px(350.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let list = cx.debug_bounds("design-comment-list").unwrap();
        let first = cx.debug_bounds("design-comment-1").unwrap();
        assert!(list.left() > px(200.), "{list:?}");
        assert!(
            first.bottom() < list.bottom() - px(40.),
            "{first:?} {list:?}"
        );
    }
}
