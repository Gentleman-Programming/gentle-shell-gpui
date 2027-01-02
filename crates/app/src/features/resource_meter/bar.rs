//! The figures in the title bar, and how much of them it has room for.

use std::cell::Cell;

use gentle_core::resource_meter::{self as model, Fit, Level, Need, Setting, fit};
use gpui_kit::assets::IconName;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Selectable, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::detail::Detail;
use super::{ResourceMeter, Whose, get, sampler, set_open};
use crate::features::workspace::Workspace;
use crate::shared::{language, ui};

/// The button's padding at each side, an icon, the gap to its figure, the
/// one between both figures and the title bar's between its buttons (px at
/// 100 %).
const PAD: f32 = 9.;
const ICON: f32 = 15.;
const ICON_GAP: f32 = 5.;
const BETWEEN: f32 = 12.;
const BAR_GAP: f32 = 4.;
/// Between the title bar's left and its buttons, and after them (px at
/// 100 %).
const AROUND: f32 = 12. + 8.;
/// The most the layout's rounding can change what is measured (px at 100 %).
const ROUNDING: f32 = 2.;
/// The detail's width, less in a narrower window (px at 100 %).
const DETAIL_WIDTH: f32 = 400.;
const DETAIL_MARGIN: f32 = 24.;

/// What of the title bar is measured as it is laid out.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    /// The meter itself.
    Meter,
    /// The group of buttons it is in.
    Actions,
    /// The whole bar, last: with it, whether what was drawn still fits.
    Bar,
}

/// The title bar as last laid out, and what it had of the meter.
#[derive(Default)]
pub(super) struct Room {
    meter: Cell<Pixels>,
    actions: Cell<Pixels>,
    left: Cell<Left>,
    laid_out: Cell<Option<LaidOut>>,
    drawn: Cell<Fit>,
}

/// What is at the title bar's left.
#[derive(Clone, Copy, Default)]
struct Left {
    /// The parts that don't shrink, with the gaps after them.
    fixed: Pixels,
    /// The least the tabs keep (px at 100 %).
    tabs: f32,
}

#[derive(Clone, Copy)]
struct LaidOut {
    bar: Pixels,
    /// The buttons that aren't the meter.
    others: Pixels,
    left: Left,
    /// The window's width and its rem then.
    window: Pixels,
    rem: Pixels,
}

impl Room {
    pub fn drawn(&self) -> Fit {
        self.drawn.get()
    }

    /// What fits of `need` now: the bar grows with the window and its
    /// buttons with the interface, so a frame needn't wait for the next one
    /// to be right.
    fn fits(&self, need: Need, window: &Window) -> Fit {
        let Some(last) = self.laid_out.get() else {
            return Fit::Hidden;
        };
        let bar = last.bar + window.viewport_size().width - last.window;
        // Nothing here changes with the meter there or not, so what fits
        // can't make it come and go.
        let others = f32::from(last.others + last.left.fixed) / (f32::from(last.rem) / 16.)
            + last.left.tabs
            + AROUND
            + ROUNDING;
        let within = |slack: f32| fit(f32::from(bar) / scale(window) + slack, others, need);
        // The layout rounds to whole pixels, not the same with the meter as
        // without: what is drawn stays while it is right but for that.
        let drawn = self.drawn();
        if [-ROUNDING, ROUNDING].map(within).contains(&drawn) {
            drawn
        } else {
            within(0.)
        }
    }
}

/// The interface size.
fn scale(window: &Window) -> f32 {
    f32::from(window.rem_size()) / 16.
}

/// The meter in `workspace`'s title bar, as far as it fits; nothing while it
/// is off.
pub(crate) fn title_meter(
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let meter = get(cx)?;
    let state = meter.read(cx);
    let (setting, room) = (state.setting, state.room.clone());
    let fits = if setting.measures() {
        room.fits(Widths::new(window).need(setting), window)
    } else {
        Fit::Hidden
    };
    let changed = room.drawn.replace(fits) != fits;
    if state.workspace.entity_id() != workspace.entity_id() {
        let workspace = workspace.downgrade();
        meter.update(cx, |meter, _| meter.workspace = workspace);
    }
    if changed {
        // Something to measure for, or nobody looking at the bar any more.
        let meter = meter.clone();
        cx.defer(move |cx| meter.update(cx, |meter, cx| meter.follow(cx)));
    }
    if fits == Fit::Hidden {
        room.meter.set(px(0.));
        if meter.read(cx).open {
            window.defer(cx, |window, cx| set_open(false, window, cx));
        }
        return None;
    }
    let bar = meter.read(cx).bar.clone().unwrap_or_else(|| {
        let bar = cx.new(|cx| Bar::new(&meter, window, cx));
        meter.update(cx, |meter, _| {
            meter.bar = Some(bar.clone());
            meter.seen = window.is_visible();
        });
        bar
    });
    Some(
        div()
            .relative()
            .flex_none()
            .child(bar)
            .children(probe(Part::Meter, workspace, cx))
            .into_any_element(),
    )
}

/// Measures the title bar's left from its laid out `parts`. The last one is
/// the tabs when they are there, which shrink down to `tabs` (px at 100 %).
pub(crate) fn measure_left(parts: &[Bounds<Pixels>], tabs: Option<f32>, cx: &App) {
    let (Some(meter), [first, .., last]) = (get(cx), parts) else {
        return;
    };
    let end = if tabs.is_some() {
        last.left()
    } else {
        last.right()
    };
    meter.read(cx).room.left.set(Left {
        fixed: end - first.left(),
        tabs: tabs.unwrap_or_default(),
    });
}

/// Measures `part` of the title bar, over which it goes (`relative`); nothing
/// while the meter is off.
pub(crate) fn probe(
    part: Part,
    workspace: &Entity<Workspace>,
    cx: &App,
) -> Option<impl IntoElement> {
    let meter = get(cx)?;
    let state = meter.read(cx);
    let setting = state.setting;
    if !setting.measures() {
        return None;
    }
    let room = state.room.clone();
    let workspace = workspace.downgrade();
    Some(
        canvas(
            move |bounds, window, cx| {
                let width = bounds.size.width;
                match part {
                    Part::Meter => room.meter.set(width),
                    Part::Actions => room.actions.set(width),
                    Part::Bar => {
                        // Without the meter its gap to the next button goes
                        // too: counted as another button's, the meter would
                        // fit only while it isn't there, for ever.
                        let meter = match room.drawn() {
                            Fit::Hidden => px(0.),
                            _ => room.meter.get() + window.rem_size() * (BAR_GAP / 16.),
                        };
                        room.laid_out.set(Some(LaidOut {
                            bar: width,
                            others: room.actions.get() - meter,
                            left: room.left.get(),
                            window: window.viewport_size().width,
                            rem: window.rem_size(),
                        }));
                        let need = Widths::new(window).need(setting);
                        if room.fits(need, window) != room.drawn() {
                            cx.defer(move |cx| {
                                let _ = workspace.update(cx, |_, cx| cx.notify());
                            });
                        }
                    }
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

/// How wide each figure's place is: its widest text, so nothing moves as it
/// changes.
#[derive(Clone, Copy)]
struct Widths {
    cpu: Pixels,
    memory: Pixels,
    scale: f32,
}

impl Widths {
    fn new(window: &Window) -> Self {
        let size = ui::code_rems(12.).to_pixels(window.rem_size());
        let text = window.text_system();
        let font = text.resolve_font(&figure_font());
        let digit = text.advance(font, size, '0');
        let digit = digit.map_or(size * 0.6, |digit| digit.width);
        // The font has one width for every character. The share has a space
        // in some languages; its place is the same in all.
        let place = |widest: &str| (digit * widest.chars().count() as f32).ceil();
        Self {
            cpu: place(model::WIDEST_SHARE),
            memory: place(model::WIDEST_MEMORY),
            scale: scale(window),
        }
    }

    fn need(&self, setting: Setting) -> Need {
        let figures = [(setting.cpu, self.cpu), (setting.memory, self.memory)];
        let shown = figures.iter().filter(|(on, _)| *on);
        let texts: f32 = shown.clone().map(|(_, width)| f32::from(*width)).sum();
        let count = shown.count() as f32;
        let icons = 2. * PAD + count * ICON + (count - 1.).max(0.) * BETWEEN + BAR_GAP;
        Need {
            full: icons + count * ICON_GAP + texts / self.scale,
            icons,
        }
    }
}

fn figure_font() -> Font {
    Font {
        weight: FontWeight::MEDIUM,
        ..font(ui::mono())
    }
}

/// One figure as the bar draws it.
#[derive(Clone, PartialEq)]
pub(super) struct Shown {
    pub text: String,
    pub level: Level,
}

/// Both figures, those that are on.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Figures {
    pub cpu: Option<Shown>,
    pub memory: Option<Shown>,
    /// What they say in words: the tooltip, and what a screen reader reads.
    pub says: String,
}

impl Figures {
    /// What the bar shows.
    pub fn new(meter: &ResourceMeter, cx: &App) -> Self {
        let setting = meter.setting;
        let waiting = || Shown {
            text: "–".into(),
            level: Level::Normal,
        };
        let Self { cpu, memory, .. } = Self::whole(meter, cx);
        let figure = |on: bool, shown: &Option<Shown>| shown.clone().filter(|_| on);
        let (cpu, memory) = (figure(setting.cpu, &cpu), figure(setting.memory, &memory));
        let key = match (&cpu, &memory) {
            (Some(_), Some(_)) => "meter.says.both",
            (Some(_), None) => "meter.says.cpu",
            (None, Some(_)) => "meter.says.memory",
            (None, None) => "meter.says.measuring",
        };
        let text = |shown: &Option<Shown>| shown.as_ref().map_or(String::new(), |s| s.text.clone());
        let says = language::text(cx, key)
            .replace("{cpu}", &text(&cpu))
            .replace("{memory}", &text(&memory));
        let says = match &memory {
            Some(_) => with_shared(says, sampler::RESIDENT, cx),
            None => says,
        };
        Self {
            cpu: setting.cpu.then(|| cpu.unwrap_or_else(waiting)),
            memory: setting.memory.then(|| memory.unwrap_or_else(waiting)),
            says,
        }
    }

    /// Both as last measured, whichever the bar shows.
    pub fn whole(meter: &ResourceMeter, cx: &App) -> Self {
        let now = meter.now.as_ref();
        let cpu = now.and_then(|now| now.cpu).map(|share| Shown {
            text: model::percent(share, &language::text(cx, "meter.percent")),
            level: Level::of(share),
        });
        let memory = now.map(|now| Shown {
            text: model::memory(now.memory, &language::text(cx, "meter.decimal")),
            level: Level::of(model::share(now.memory, now.computer.memory)),
        });
        Self {
            cpu,
            memory,
            says: String::new(),
        }
    }
}

/// `says`, and why the memory is more than the system's own window tells
/// where it is the `resident` one.
pub(super) fn with_shared(says: String, resident: bool, cx: &App) -> String {
    if !resident {
        return says;
    }
    language::text(cx, "meter.says.shared").replace("{figures}", &says)
}

/// The color of a figure that asks for a look; none for the others.
pub(super) fn tone(level: Level) -> Option<Hsla> {
    match level {
        Level::Normal => None,
        Level::High => Some(ui::warning()),
        Level::Critical => Some(ui::danger()),
    }
}

/// The button with the figures, and the detail under it: a view of its own,
/// so a new reading draws only them.
pub(super) struct Bar {
    meter: Entity<ResourceMeter>,
    detail: Entity<Detail>,
    _follow: [Subscription; 2],
}

impl Bar {
    fn new(meter: &Entity<ResourceMeter>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            detail: cx.new(|cx| Detail::new(meter, cx)),
            _follow: [
                cx.observe(meter, |_, _, cx| cx.notify()),
                cx.observe_window_visibility(window, |bar, visibility, _, cx| {
                    bar.meter.update(cx, |meter, cx| {
                        meter.seen = visibility.is_visible();
                        meter.follow(cx);
                    });
                }),
            ],
            meter: meter.clone(),
        }
    }
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let meter = self.meter.read(cx);
        let (open, full) = (meter.open, meter.room.drawn() == Fit::Full);
        let widths = Widths::new(window);
        let trigger = Trigger {
            meter: self.meter.clone(),
            figures: Figures::new(meter, cx),
            widths: full.then_some((widths.cpu, widths.memory)),
            open,
        };
        let detail = self.detail.clone();
        let width = f32::from(window.viewport_size().width) / scale(window) - DETAIL_MARGIN;
        div()
            // Clicks here are not title-bar drags.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Popover::new("resource-meter")
                    .anchor(Anchor::TopRight)
                    .trigger(trigger)
                    .open(open)
                    .on_open_change(|open, window, cx| set_open(*open, window, cx))
                    .w(rems(width.min(DETAIL_WIDTH) / 16.))
                    .appearance(false)
                    .content(move |_, _, cx| {
                        let popover = cx.entity().downgrade();
                        detail.update(cx, |detail, _| detail.popover = Some(popover));
                        ui::island(cx).w_full().child(ui::popover_in(
                            ElementId::Name("resource-meter-in".into()),
                            div()
                                .debug_selector(|| "resource-meter-detail".into())
                                .p(rems(14. / 16.))
                                .child(detail.clone()),
                        ))
                    }),
            )
    }
}

#[derive(IntoElement)]
struct Trigger {
    meter: Entity<ResourceMeter>,
    figures: Figures,
    /// How wide each figure's place is; without them only the icons show.
    widths: Option<(Pixels, Pixels)>,
    open: bool,
}

impl Selectable for Trigger {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for Trigger {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Figures { cpu, memory, says } = self.figures;
        let (meter, widths) = (self.meter, self.widths);
        div()
            .id("resource-meter-button")
            .role(Role::Button)
            .aria_label(says)
            .aria_expanded(self.open)
            .debug_selector(|| "resource-meter".into())
            // The popover opens on mouse down; listening for the click lets
            // a screen reader press it.
            .on_click(|_, _, _| {})
            .flex()
            .items_center()
            .h(rems(28. / 16.))
            .px(rems(PAD / 16.))
            .gap(rems(BETWEEN / 16.))
            .rounded(rems(8. / 16.))
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(self.open, |d| d.bg(ui::surface_hover()))
            // The open detail sits right under it.
            .when(!self.open, |d| {
                d.tooltip(move |window, cx| {
                    let meter = meter.clone();
                    ui::live_tooltip(move |_, cx| tooltip_text(&meter, cx)).build(window, cx)
                })
            })
            .children(cpu.map(|cpu| {
                figure(
                    "resource-meter-cpu",
                    IconName::Cpu,
                    cpu,
                    widths.map(|w| w.0),
                )
            }))
            .children(memory.map(|memory| {
                let icon = IconName::MemoryStick;
                figure("resource-meter-memory", icon, memory, widths.map(|w| w.1))
            }))
            .test_support()
    }
}

/// Read each time it is drawn: open, the tooltip follows the bar.
fn tooltip_text(meter: &Entity<ResourceMeter>, cx: &App) -> impl IntoElement + use<> {
    let Figures { says, .. } = Figures::new(meter.read(cx), cx);
    div()
        .debug_selector(|| format!("resource-meter-tooltip: {says}"))
        .child(says)
}

/// A figure with its icon; without the `width` of its place, only the icon.
fn figure(
    selector: &'static str,
    icon: IconName,
    shown: Shown,
    width: Option<Pixels>,
) -> impl IntoElement {
    let tone = tone(shown.level);
    h_flex()
        .debug_selector(move || selector.into())
        .flex_none()
        .gap(rems(ICON_GAP / 16.))
        .child(
            Icon::new(icon)
                .size(rems(ICON / 16.))
                .flex_none()
                .text_color(tone.unwrap_or_else(ui::muted)),
        )
        .children(width.map(|width| {
            div()
                .w(width)
                .flex_none()
                .whitespace_nowrap()
                .font(figure_font())
                .text_size(ui::code_rems(12.))
                .text_color(tone.unwrap_or_else(ui::fg))
                .child(shown.text)
        }))
}

impl Whose {
    /// How a row names it, and what goes beside it in a quieter color.
    pub(super) fn names(&self, cx: &App) -> (String, String) {
        let text = |key| language::text(cx, key);
        match self {
            Self::Place(place) => (place.title.clone(), place.about.join(" · ")),
            Self::Agents => (text("meter.agents"), text("meter.agents.what")),
            Self::App => (text("meter.app"), text("meter.app.what")),
            Self::Server => (text("meter.server"), text("meter.server.what")),
            Self::Left => (text("meter.left"), text("meter.left.what")),
        }
    }
}
