//! The active theme's backdrop, drawn behind the panes: a sky gradient, an
//! image (animated GIFs play) and a scene, the theme's own JavaScript run
//! sandboxed in [`scene`]. The panes are glass, so it shows through them at
//! the window's transparency.
//!
//! The scene moves only while the window is focused (or behind it too, when
//! the person keeps motion running: [`animate_unfocused`]), and holds still
//! with reduced motion or a speed of 0. With the decorations hidden
//! ([`ThemeDecorations`]) nothing draws and no scene runs.

mod effects;
pub mod model;
pub mod preview;
mod scene;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use gentle_core::theme_decorations::{self, ThemeDecorations};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::platform::power::{self, Power};
use crate::shared::themes::Themes;
use crate::shared::ui;
pub use model::{Backdrop, SHARE_EXTENSION};
pub use scene::AppState;
use scene::{Pace, STRIDE, Scene, Setup};

/// The scenes the app ships, adapted from claude-desktop-themes (MIT, see
/// `themes/scenes/LICENSE`) plus the app's own.
const SCENES: &[(&str, &str)] = &[
    ("aurora", include_str!("../../../themes/scenes/aurora.js")),
    ("petals", include_str!("../../../themes/scenes/petals.js")),
    (
        "rosefall",
        include_str!("../../../themes/scenes/rosefall.js"),
    ),
    (
        "heavy-rain-forest",
        include_str!("../../../themes/scenes/heavy-rain-forest.js"),
    ),
    (
        "tube-amp",
        include_str!("../../../themes/scenes/tube-amp.js"),
    ),
    (
        "context-rain",
        include_str!("../../../themes/scenes/context-rain.js"),
    ),
    (
        "egdev-pulso",
        include_str!("../../../themes/scenes/egdev-pulso.js"),
    ),
    ("panda", include_str!("../../../themes/scenes/panda.js")),
    (
        "cloud-drift",
        include_str!("../../../themes/scenes/cloud-drift.js"),
    ),
    (
        "fireflies",
        include_str!("../../../themes/scenes/fireflies.js"),
    ),
    (
        "honu-lagoon",
        include_str!("../../../themes/scenes/honu-lagoon.js"),
    ),
    (
        "jellyfish",
        include_str!("../../../themes/scenes/jellyfish.js"),
    ),
    (
        "koi-pond",
        include_str!("../../../themes/scenes/koi-pond.js"),
    ),
    (
        "lantern-night",
        include_str!("../../../themes/scenes/lantern-night.js"),
    ),
    ("moonlit", include_str!("../../../themes/scenes/moonlit.js")),
    (
        "neon-rain",
        include_str!("../../../themes/scenes/neon-rain.js"),
    ),
    (
        "sakura-dusk",
        include_str!("../../../themes/scenes/sakura-dusk.js"),
    ),
    (
        "snow-cabin",
        include_str!("../../../themes/scenes/snow-cabin.js"),
    ),
    (
        "star-voyage",
        include_str!("../../../themes/scenes/star-voyage.js"),
    ),
];

/// A built-in scene's code by name.
pub fn builtin_scene(name: &str) -> Option<&'static str> {
    SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, code)| *code)
}

/// The names of the built-in scenes.
pub fn builtin_scene_names() -> impl Iterator<Item = &'static str> {
    SCENES.iter().map(|(name, _)| *name)
}

/// The last scene that failed: `(theme, why)`.
static SCENE_ERROR: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// Where a failing scene's error is written, so the agent that wrote the
/// scene can read why it doesn't show.
pub fn error_file() -> Option<std::path::PathBuf> {
    crate::shared::themes::app_themes_dir().map(|dir| dir.join("scene-error.txt"))
}

/// A scene of `theme` failed (`Some`) or drew (`None`).
fn report(theme: &str, error: Option<String>) {
    let mut last = SCENE_ERROR.lock().unwrap();
    match error {
        Some(error) => {
            if let Some(path) = error_file() {
                let _ = std::fs::write(
                    path,
                    format!("Theme \"{theme}\": the scene stopped.\n{error}\n"),
                );
            }
            *last = Some((theme.to_string(), error));
        }
        None if last.as_ref().is_some_and(|(t, _)| t == theme) => {
            *last = None;
            if let Some(path) = error_file() {
                let _ = std::fs::remove_file(path);
            }
        }
        None => {}
    }
}

/// Why the scene of the theme called `theme` stopped, if it did.
pub fn scene_error(theme: &str) -> Option<String> {
    SCENE_ERROR
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(t, _)| t == theme)
        .map(|(_, e)| e.clone())
}

/// The scene running for this window, and what it was started from; and
/// the latest frame's effect patches as images (dropped from GPUI's atlas
/// when the next frame replaces them).
#[derive(Default)]
struct Slot {
    running: Option<Running>,
    patches: Option<(usize, Vec<Arc<RenderImage>>)>,
    blurred: Option<Blurred>,
}

/// A scene, the code and settings it was started from, and the task that
/// redraws the window as its frames come.
struct Running {
    code: Arc<str>,
    key: String,
    scene: Scene,
    _redraw: Task<()>,
}

/// The theme's picture blurred at the Blur slider's strength: made on a
/// background thread once per picture and strength, and dropped from
/// GPUI's atlas when either changes.
struct Blurred {
    /// The picture's id and the strength in whole percent.
    key: (u64, u32),
    /// `None` while it is being made; the sharp picture shows meanwhile.
    image: Option<Arc<RenderImage>>,
    _making: Task<()>,
}

/// How much a theme's scene moves, the person's choice in Configuration ›
/// Theme, saved as `backdropMotion` in the app's settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Motion {
    /// Up to 60 fps, in step with the display.
    Fluid,
    /// Up to 24 fps.
    Smooth,
    /// Up to 12 fps: about half the work of Smooth, and the default.
    #[default]
    Calm,
    /// One still frame: no work while it shows.
    Still,
}

impl Motion {
    const KEY: &str = "backdropMotion";
    pub const ALL: [Motion; 4] = [Motion::Fluid, Motion::Smooth, Motion::Calm, Motion::Still];

    /// What the choice is called, as the catalog key of its label.
    pub fn label_key(self) -> &'static str {
        match self {
            Motion::Fluid => "settings.appearance.theme.motion_fluid",
            Motion::Smooth => "settings.appearance.theme.motion_smooth",
            Motion::Calm => "settings.appearance.theme.motion_calm",
            Motion::Still => "settings.appearance.theme.motion_still",
        }
    }

    /// One line for Configuration, next to the choice: what it does, as the
    /// catalog key of its summary.
    pub fn summary_key(self) -> &'static str {
        match self {
            Motion::Fluid => "settings.appearance.theme.motion_summary_fluid",
            Motion::Smooth => "settings.appearance.theme.motion_summary_smooth",
            Motion::Calm => "settings.appearance.theme.motion_summary_calm",
            Motion::Still => "settings.appearance.theme.motion_summary_still",
        }
    }

    /// What the settings file calls it (it was already saved before the
    /// interface had a language, so the value stays the same).
    fn id(self) -> &'static str {
        match self {
            Motion::Fluid => "fluid",
            Motion::Smooth => "smooth",
            Motion::Calm => "calm",
            Motion::Still => "still",
        }
    }

    /// Its name in a diagnostics recording (`features::diagnostics`), which
    /// maintainers read: not interface text, so it is not translated. The row
    /// draws [`Motion::label_key`].
    pub fn label(self) -> &'static str {
        match self {
            Motion::Fluid => "Fluid",
            Motion::Smooth => "Smooth",
            Motion::Calm => "Calm",
            Motion::Still => "Still",
        }
    }

    /// How often a moving scene may draw. Fluid lets the script take half a
    /// core, so a frame of up to about 8 ms keeps 60 fps; the others keep it
    /// under 8%, so a frame of up to about 3 ms keeps their own rate.
    fn pace(self) -> Pace {
        let (fps, share) = match self {
            Motion::Fluid => (60., 0.5),
            Motion::Smooth => (24., 0.08),
            Motion::Calm | Motion::Still => (12., 0.08),
        };
        Pace {
            period: Duration::from_secs_f64(1. / fps),
            share,
        }
    }
}

struct MotionChoice(Motion);

impl Global for MotionChoice {}

struct DecorationsChoice(ThemeDecorations);

impl Global for DecorationsChoice {}

/// The machine's power state, polled every [`POWER_POLL`].
struct PowerNow(Power);

impl Global for PowerNow {}

/// How often the power state is read again.
const POWER_POLL: Duration = Duration::from_secs(20);

/// Whether motion keeps running while the window is in the background, the
/// person's choice in Configuration › Appearance, saved as
/// `animateWhenUnfocused` (`true` or `false`) in the app's settings file.
/// Missing means off: motion rests while the window is behind.
const UNFOCUSED_KEY: &str = "animateWhenUnfocused";

struct UnfocusedChoice(bool);

impl Global for UnfocusedChoice {}

/// The saved [`UNFOCUSED_KEY`]: off unless it is `true`.
fn read_animate_unfocused(path: &std::path::Path) -> bool {
    crate::shared::themes::read_key(path, UNFOCUSED_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Read the saved motion, decorations and background motion choices, and
/// keep following the power state.
pub fn init(cx: &mut App) {
    let store = crate::shared::themes::store_path();
    let saved = store
        .as_ref()
        .and_then(|path| crate::shared::themes::read_key(path, Motion::KEY))
        .and_then(|value| {
            let name = value.as_str()?.to_string();
            Motion::ALL
                .into_iter()
                .find(|m| m.id().eq_ignore_ascii_case(&name))
        })
        .unwrap_or_default();
    cx.set_global(MotionChoice(saved));
    let decorations = store
        .as_ref()
        .and_then(|path| crate::shared::themes::read_key(path, theme_decorations::KEY));
    cx.set_global(DecorationsChoice(ThemeDecorations::from_json(
        decorations.as_ref(),
    )));
    cx.set_global(UnfocusedChoice(
        store.as_deref().is_some_and(read_animate_unfocused),
    ));
    cx.set_global(PowerNow(power::current()));
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POWER_POLL).await;
            crate::shared::diagnostics::tick();
            let now = cx
                .background_executor()
                .spawn(async { power::current() })
                .await;
            cx.update(|cx| {
                if cx.global::<PowerNow>().0 != now {
                    cx.set_global(PowerNow(now));
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// How much scenes move by the person's choice.
pub fn motion(cx: &App) -> Motion {
    cx.try_global::<MotionChoice>()
        .map_or_else(Motion::default, |m| m.0)
}

/// How much scenes move now: the person's choice, eased by the power state.
/// On battery Fluid and Smooth slow to Calm; saving power (Low Power Mode,
/// battery saver) holds every scene still.
pub fn motion_now(cx: &App) -> Motion {
    let power = cx
        .try_global::<PowerNow>()
        .map_or_else(Power::default, |p| p.0);
    eased(motion(cx), power)
}

fn eased(motion: Motion, power: Power) -> Motion {
    match (motion, power) {
        (_, Power::Saving) => Motion::Still,
        (Motion::Fluid | Motion::Smooth, Power::Battery) => Motion::Calm,
        (motion, _) => motion,
    }
}

/// Why scenes move less than chosen right now, if they do, as the catalog key
/// of the note.
pub fn power_note_key(cx: &App) -> Option<&'static str> {
    let power = cx
        .try_global::<PowerNow>()
        .map_or_else(Power::default, |p| p.0);
    (motion_now(cx) != motion(cx)).then_some(match power {
        Power::Saving => "settings.appearance.theme.motion_note_saving",
        _ => "settings.appearance.theme.motion_note_battery",
    })
}

/// Choose and save how much scenes move.
pub fn set_motion(motion: Motion, cx: &mut App) {
    cx.set_global(MotionChoice(motion));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let value = serde_json::Value::String(motion.id().to_string());
                let _ = crate::shared::themes::write_key(&path, Motion::KEY, value);
            })
            .detach();
    }
}

/// Whether motion keeps running while the window is in the background, by
/// the person's choice.
pub fn animate_unfocused(cx: &App) -> bool {
    cx.try_global::<UnfocusedChoice>().is_some_and(|c| c.0)
}

/// Choose and save whether motion keeps running while the window is in the
/// background.
pub fn set_animate_unfocused(on: bool, cx: &mut App) {
    cx.set_global(UnfocusedChoice(on));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = crate::shared::themes::write_key(&path, UNFOCUSED_KEY, on.into());
            })
            .detach();
    }
}

/// Whether a window lets looping motion run: it is in front, or the person
/// chose to keep motion going behind it.
pub fn lets_move(window_active: bool, animate_unfocused: bool) -> bool {
    window_active || animate_unfocused
}

/// [`lets_move`] for `window` now.
pub fn window_lets_move(window: &Window, cx: &App) -> bool {
    lets_move(window.is_window_active(), animate_unfocused(cx))
}

/// Whether a scene moves: motion isn't Still, the theme gives it a speed and
/// the system doesn't ask for reduced motion; then a window in front moves
/// until it rests for want of input ([`IDLE`]), and a window behind only
/// when the person keeps motion running there ([`animate_unfocused`]),
/// where no input ever comes.
fn scene_moves(
    motion: Motion,
    speed: f32,
    idle: bool,
    window_active: bool,
    animate_unfocused: bool,
    reduce: bool,
) -> bool {
    let window_lets_it = if window_active {
        !idle
    } else {
        animate_unfocused
    };
    motion != Motion::Still && speed > 0. && window_lets_it && !reduce
}

/// Whether themes draw their decorations, by the person's choice.
pub fn decorations(cx: &App) -> ThemeDecorations {
    cx.try_global::<DecorationsChoice>()
        .map_or_else(ThemeDecorations::default, |d| d.0)
}

/// Choose and save whether themes draw their decorations. Hiding them
/// stops the scene: the next frame no longer renders the layer that keeps it.
pub fn set_decorations(choice: ThemeDecorations, cx: &mut App) {
    cx.set_global(DecorationsChoice(choice));
    cx.refresh_windows();
    if let Some(path) = crate::shared::themes::store_path() {
        cx.background_executor()
            .spawn(async move {
                let _ = crate::shared::themes::write_key(
                    &path,
                    theme_decorations::KEY,
                    choice.to_json(),
                );
            })
            .detach();
    }
}

/// The active theme's backdrop as it draws now: `None` when the theme has
/// none or its decorations are hidden.
pub fn shown(cx: &App) -> Option<&Backdrop> {
    decorations(cx)
        .shown()
        .then(|| cx.global::<Themes>().active_theme().background.as_ref())
        .flatten()
}

/// How long without the person touching the window before a moving scene
/// rests: nobody is watching it, and every frame redraws the window.
const IDLE: Duration = Duration::from_secs(120);

/// The window's content drawn over the theme's backdrop. The backdrop's
/// keyed state belongs to this small view, so a moving scene's frames
/// redraw it and the window root only: the content (the workspace) is
/// reused from its cache unless it changed itself. A scene holds still
/// after [`IDLE`] without a key, click, scroll or pointer move in the
/// window, and moves again with the next one. The scene reads the shown
/// conversation (`g.app`) from `app`.
pub struct Shell {
    content: AnyView,
    app: Box<dyn Fn(&App) -> AppState>,
    last_input: Instant,
    /// The scene rests for want of input.
    idle: bool,
    /// When the pending idle check fires, and the task that fires it.
    check: Option<(Instant, Task<()>)>,
}

impl Shell {
    pub fn new(content: impl Into<AnyView>, app: impl Fn(&App) -> AppState + 'static) -> Self {
        Self {
            content: content.into(),
            app: Box::new(app),
            last_input: Instant::now(),
            idle: false,
            check: None,
        }
    }

    fn touched(&mut self, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        if self.idle {
            self.idle = false;
            cx.notify();
        }
    }

    /// Redraw once [`IDLE`] passes since the last input, to rest the scene.
    /// A check still on its way stays: when it fires too early (the person
    /// touched the window since), the redraw schedules the next one.
    fn check_idle_at(&mut self, at: Instant, cx: &mut Context<Self>) {
        if self
            .check
            .as_ref()
            .is_some_and(|(when, _)| *when > Instant::now())
        {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(at.saturating_duration_since(Instant::now()))
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        self.check = Some((at, task));
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("Backdrop");
        self.idle = self.last_input.elapsed() >= IDLE;
        let app = (self.app)(cx);
        let layer = layer(self.idle, app, window, cx);
        if !self.idle && layer.as_ref().is_some_and(|l| l.moves) {
            self.check_idle_at(self.last_input + IDLE, cx);
        }
        div()
            .relative()
            .size_full()
            .capture_key_down(cx.listener(|this, _: &KeyDownEvent, _, cx| this.touched(cx)))
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| this.touched(cx)))
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, cx| this.touched(cx)))
            .on_scroll(cx.listener(|this, _: &ScrollEvent, _, cx| this.touched(cx)))
            .children(layer.map(|l| l.element))
            .child(content(&self.content))
    }
}

/// The workspace inside the shell: cached, so a scene's frames don't render
/// it again.
#[cfg(not(windows))]
fn content(content: &AnyView) -> AnyElement {
    content
        .clone()
        .cached(StyleRefinement::default().size_full())
        .into_any_element()
}

/// On Windows the workspace renders with every frame. Windows asks the app
/// which window control (minimize, maximize, close, title-bar drag) is under
/// the pointer, and GPUI answers from the control areas painted in the last
/// frame; a cached view's reused paint leaves those areas out
/// (`Window::reuse_paint` in GPUI), so while a scene moves the title bar's
/// buttons stop answering (#543). Cache it here too once GPUI replays them.
#[cfg(windows)]
fn content(content: &AnyView) -> AnyElement {
    content.clone().into_any_element()
}

/// The backdrop layer, and whether its scene moves.
struct Layer {
    element: AnyElement,
    moves: bool,
}

/// The backdrop layer for the window, or `None` when the active theme has
/// none or its decorations are hidden. Without the layer its keyed state
/// leaves with the frame, and the scene thread with it. `idle`: nobody has
/// touched the window for a while, so the scene holds still. `app`: the
/// shown conversation, which the scene reads without restarting.
fn layer(idle: bool, app: AppState, window: &mut Window, cx: &mut App) -> Option<Layer> {
    let backdrop = shown(cx)?.clone();
    let theme = cx.global::<Themes>().active_theme().clone();
    let motion = motion_now(cx);
    let moving = scene_moves(
        motion,
        backdrop.speed,
        idle,
        window.is_window_active(),
        animate_unfocused(cx),
        cx.reduce_motion(),
    );

    // Kept while the layer renders, so the scene stops with the window or the theme.
    let slot = window.use_keyed_state("theme-backdrop", cx, |_, _| Slot::default());
    let blur = cx.global::<Themes>().glass.blur;
    let blurred = blurred_picture(&backdrop, blur, &slot, window, cx);
    // A scene is redrawn every frame: it is faded toward the background
    // instead of blurred (no CPU blur per frame).
    let fade = if backdrop.scene.is_some() {
        gentle_core::glass::scene_fade(blur)
    } else {
        0.
    };
    // Effects move the picture's own pixels: they start from the same
    // blurred picture, so a new strength restarts them.
    let effects_blur = if backdrop.effects.is_empty() {
        0
    } else {
        gentle_core::glass::blur_percent(blur)
    };
    // A camera or effects move the image on the scene's clock, so they run
    // a scene that draws nothing when the theme has none.
    let natural = backdrop.image.as_ref().and(backdrop.image_size);
    let code = backdrop
        .scene
        .as_ref()
        .map(|s| s.code.clone())
        .or_else(|| backdrop.moves().then(|| STILL.clone()));
    let scene = code.as_ref().map(|code| {
        let key = format!(
            "{}|{}|{}|{:?}|{:?}|{:?}|{effects_blur}",
            model::scene_colors(&theme),
            backdrop.cell,
            backdrop.speed,
            natural,
            backdrop.camera,
            backdrop.effects
        );
        slot.update(cx, |slot, cx| {
            let same = slot
                .running
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(&r.code, code) && r.key == key);
            if !same {
                let scene = Scene::start(
                    Setup {
                        theme: theme.name.clone(),
                        code: code.clone(),
                        cell: backdrop.cell,
                        speed: backdrop.speed,
                        colors: model::scene_colors(&theme),
                        image: natural.map(|size| (size, backdrop.camera)),
                        effects: backdrop
                            .image
                            .clone()
                            .filter(|_| !backdrop.effects.is_empty())
                            .map(|image| (image, backdrop.effects.clone())),
                        blur: effects_blur as f32 / 100.,
                    },
                    motion.pace(),
                );
                // The scene says when each frame is ready: the window
                // redraws then, held to the scene's pace, so frames land on
                // the display's refreshes instead of beating against a timer.
                let ready = scene.ready();
                let redraw = cx.spawn(async move |slot, cx| {
                    while let Some(hold) = ready.next().await {
                        if !hold.is_zero() {
                            cx.background_executor().timer(hold).await;
                        }
                        crate::shared::diagnostics::frame_at(std::panic::Location::caller());
                        if slot.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                });
                slot.running = Some(Running {
                    code: code.clone(),
                    key,
                    scene,
                    _redraw: redraw,
                });
            }
            let scene = &slot.running.as_ref().unwrap().scene;
            scene.set_moving(moving);
            scene.set_app(app);
            scene.set_pace(motion.pace());
            scene.frame()
        })
    });
    if code.is_none() {
        slot.update(cx, |slot, _| slot.running = None);
    }
    let frame = scene.flatten();
    let sky = backdrop.sky.clone();
    let dim = backdrop.dim;
    let veil = backdrop.veil;
    let bg = theme.bg;
    let size_slot = slot.clone();
    let patch_slot = slot.clone();
    // With a scene running, the image is painted where each frame puts it,
    // so what the scene draws on it stays on it as the camera moves.
    let framed_image = backdrop
        .image
        .clone()
        .filter(|_| code.is_some() && natural.is_some());

    let mut layer = div().absolute().inset_0();
    if !sky.is_empty() {
        layer = layer.child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| paint_sky(&sky, bounds, window),
            )
            .absolute()
            .inset_0(),
        );
    }
    if let Some(image) = backdrop.image.clone().filter(|_| framed_image.is_none()) {
        let source = match blurred.clone() {
            Some(blurred) => ImageSource::Render(blurred),
            None => ImageSource::Image(image),
        };
        layer = layer
            .child(
                img(source)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .when(dim > 0., |d| {
                d.child(div().absolute().inset_0().bg(rgb(bg)).opacity(dim))
            });
    }
    if code.is_some() {
        layer = layer.child(
            canvas(
                move |bounds, window, cx| {
                    // A new size wakes the scene, which redraws the window
                    // once its frame for that size is ready.
                    if let Some(running) = &size_slot.read(cx).running {
                        let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                        running.scene.set_size(size.0, size.1);
                    }
                    let sharp = framed_image?.use_render_image(window, cx)?;
                    let image = blurred.unwrap_or(sharp);
                    let (index, next) = gif_frame(&image);
                    if let Some(next) = next.filter(|_| moving) {
                        ui::request_frame_in(next, window, cx);
                    }
                    Some((image, index))
                },
                move |bounds, image, window, cx| {
                    if let Some((image, index)) = image {
                        let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                        let [x, y, w, h] = frame
                            .as_ref()
                            .filter(|f| f.size == size)
                            .and_then(|f| f.image)
                            .or_else(|| natural.map(|n| model::image_rect(size, n, None, 0.)))
                            .unwrap_or([0., 0., size.0, size.1]);
                        let at = Bounds::new(
                            point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                            gpui_kit::size(px(w), px(h)),
                        );
                        let _ =
                            window.paint_image(bounds, at, Corners::default(), image, index, false);
                        if let Some(frame) = frame.as_ref().filter(|f| f.size == size) {
                            paint_patches(frame, at, bounds, &patch_slot, window, cx);
                        }
                        if dim > 0. {
                            window.paint_quad(fill(bounds, color(f64::from(bg), f64::from(dim))));
                        }
                    }
                    // Each in one layer: thousands of overlapping shapes
                    // share one draw order instead of each being placed in
                    // GPUI's bounds tree, by far the costliest part otherwise.
                    // Within a layer, shapes keep their order and glyphs draw
                    // over shapes.
                    if let Some(frame) = &frame {
                        window.paint_layer(bounds, |window| {
                            paint_frame(&frame.commands, &frame.points, bounds.origin, window, cx)
                        });
                    }
                    if fade > 0. {
                        window.paint_layer(bounds, |window| {
                            window.paint_quad(fill(bounds, color(f64::from(bg), f64::from(fade))))
                        });
                    }
                    if veil > 0. {
                        window.paint_layer(bounds, |window| paint_veil(bg, veil, bounds, window));
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    Some(Layer {
        element: layer.into_any_element(),
        moves: moving,
    })
}

/// The theme's picture blurred at `blur` (0–1), once it is ready; `None`
/// while it is sharp or still being made (the sharp picture shows). The
/// copy is made on a background thread from the frames GPUI already
/// decoded; a copy for another picture or strength leaves the atlas.
fn blurred_picture(
    backdrop: &Backdrop,
    blur: f32,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let percent = gentle_core::glass::blur_percent(blur);
    let key = backdrop
        .image
        .as_ref()
        .filter(|_| percent > 0)
        .map(|image| (image.id(), percent));
    let existing = slot.update(cx, |slot, _| match &slot.blurred {
        Some(blurred) if Some(blurred.key) == key => Ok(blurred.image.clone()),
        _ => Err(slot.blurred.take().and_then(|b| b.image)),
    });
    match existing {
        Ok(image) => return image,
        Err(Some(stale)) => {
            let _ = window.drop_image(stale);
        }
        Err(None) => {}
    }
    let key = key?;
    // GPUI decodes the picture (and caches it); until then, try next frame.
    let sharp = backdrop.image.clone()?.use_render_image(window, cx)?;
    let strength = percent as f32 / 100.;
    let making = cx
        .background_executor()
        .spawn(async move { blur_frames(&sharp, strength) });
    let weak = slot.downgrade();
    let task = window.spawn(cx, async move |cx| {
        let Some(image) = making.await else {
            return;
        };
        let _ = weak.update(cx, |slot, _| {
            if let Some(blurred) = slot.blurred.as_mut().filter(|b| b.key == key) {
                blurred.image = Some(Arc::new(image));
            }
        });
        let _ = cx.update(|window, _| window.refresh());
    });
    slot.update(cx, |slot, _| {
        slot.blurred = Some(Blurred {
            key,
            image: None,
            _making: task,
        })
    });
    None
}

/// Every frame of `sharp` (one for a still, all of a GIF's), blurred.
fn blur_frames(sharp: &RenderImage, blur: f32) -> Option<RenderImage> {
    let frames = (0..sharp.frame_count())
        .map(|i| {
            let size = sharp.size(i);
            let buffer = image::RgbaImage::from_raw(
                size.width.0 as u32,
                size.height.0 as u32,
                sharp.as_bytes(i)?.to_vec(),
            )?;
            // BGRA in, BGRA out: the blur treats every channel alike.
            Some(image::Frame::from_parts(
                soften(buffer, blur),
                0,
                0,
                sharp.delay(i),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RenderImage::new(frames))
}

/// `picture` blurred at `blur` (0–1) as `gentle_core::glass::PictureBlur`
/// plans it: shrunk, then blurred; unchanged at 0.
fn soften(picture: image::RgbaImage, blur: f32) -> image::RgbaImage {
    let (width, height) = picture.dimensions();
    let Some(plan) = gentle_core::glass::PictureBlur::new(blur, width, height) else {
        return picture;
    };
    let (w, h) = plan.size(width, height);
    let small = image::imageops::resize(&picture, w, h, image::imageops::FilterType::Triangle);
    image::imageops::fast_blur(&small, plan.sigma)
}

/// An empty scene: it runs the camera and effects over an image when the
/// theme has no scene of its own.
static STILL: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("SCENES.still = {};"));

/// Paint `frame`'s effect patches over the picture drawn at `picture`. Each
/// frame's patches become images once; the previous frame's are dropped
/// from GPUI's atlas, so a moving effect doesn't fill it.
fn paint_patches(
    frame: &Arc<scene::Frame>,
    picture: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    slot: &Entity<Slot>,
    window: &mut Window,
    cx: &mut App,
) {
    if frame.patches.is_empty() {
        return;
    }
    let key = Arc::as_ptr(frame) as usize;
    let (images, stale) = slot.update(cx, |slot, _| {
        if let Some((at, images)) = &slot.patches
            && *at == key
        {
            return (images.clone(), Vec::new());
        }
        let images: Vec<Arc<RenderImage>> = frame
            .patches
            .iter()
            .filter_map(|patch| {
                let buffer = image::RgbaImage::from_raw(
                    patch.width,
                    patch.height,
                    patch.bgra.as_ref().clone(),
                )?;
                Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
            })
            .collect();
        let stale = slot
            .patches
            .replace((key, images.clone()))
            .map(|(_, old)| old)
            .unwrap_or_default();
        (images, stale)
    });
    for old in stale {
        let _ = window.drop_image(old);
    }
    let (x, y) = (f32::from(picture.origin.x), f32::from(picture.origin.y));
    let (w, h) = (
        f32::from(picture.size.width),
        f32::from(picture.size.height),
    );
    for (patch, image) in frame.patches.iter().zip(images) {
        let [u0, v0, u1, v1] = patch.rect;
        let at = Bounds::new(
            point(px(x + u0 * w), px(y + v0 * h)),
            gpui_kit::size(px((u1 - u0) * w), px((v1 - v0) * h)),
        );
        let _ = window.paint_image(clip, at, Corners::default(), image, 0, false);
    }
}

/// The frame of an animated image (a GIF) to show now, by the wall clock,
/// and how long until the next one; a still image is frame 0, for good.
fn gif_frame(image: &RenderImage) -> (usize, Option<Duration>) {
    let count = image.frame_count();
    if count < 2 {
        return (0, None);
    }
    let delays: Vec<u128> = (0..count)
        .map(|i| Duration::from(image.delay(i)).as_millis().max(20))
        .collect();
    let total: u128 = delays.iter().sum();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
        % total;
    let mut start = 0;
    for (i, delay) in delays.iter().enumerate() {
        if now < start + delay {
            let left = (start + delay - now) as u64;
            return (i, Some(Duration::from_millis(left)));
        }
        start += delay;
    }
    (0, None)
}

/// How calm the veil is at `u` (0 left, 1 right): clear at the sides, full
/// in the middle, with smoothstep shoulders. A straight ramp meeting the
/// flat middle shows a crease the eye reads as a line, so each shoulder is
/// many short ramps along a curve whose slope fades to zero at both ends.
fn veil_alpha(veil: f32, u: f32) -> f64 {
    let shoulder = |t: f32| {
        let t = t.clamp(0., 1.);
        t * t * (3. - 2. * t)
    };
    let rise = shoulder((u - 0.1) / 0.26);
    let fall = shoulder((0.9 - u) / 0.26);
    f64::from(veil) * 0.85 * f64::from(rise.min(fall))
}

/// Calm the middle of the window, where the conversation is, toward the
/// background, fading in from lively sides.
fn paint_veil(bg: u32, veil: f32, bounds: Bounds<Pixels>, window: &mut Window) {
    let w = bounds.size.width;
    let alpha = |u: f32| veil_alpha(veil, u);
    // Translucent bands meet edge to edge on whole pixels: any overlap
    // would draw twice and show as a darker line.
    let edge = |at: f32| (bounds.origin.x + w * at).round();
    let paint = |from: f32, to: f32, window: &mut Window| {
        let (left, right) = (edge(from), edge(to));
        if right <= left {
            return;
        }
        let band = Bounds::new(
            point(left, bounds.origin.y),
            size(right - left, bounds.size.height),
        );
        let (a, b) = (alpha(from), alpha(to));
        let fill_with: Background = if a == b {
            color(bg as f64, a).into()
        } else {
            linear_gradient(
                90.,
                linear_color_stop(color(bg as f64, a), 0.),
                linear_color_stop(color(bg as f64, b), 1.),
            )
        };
        window.paint_quad(fill(band, fill_with));
    };
    const STEPS: usize = 16;
    for (start, end) in [(0.1, 0.36), (0.64, 0.9)] {
        for i in 0..STEPS {
            let from = start + (end - start) * i as f32 / STEPS as f32;
            let to = start + (end - start) * (i + 1) as f32 / STEPS as f32;
            paint(from, to, window);
        }
    }
    paint(0.36, 0.64, window);
}

fn color(hex: f64, alpha: f64) -> Hsla {
    let c: Hsla = rgb(hex as u32 & 0xffffff).into();
    c.opacity(alpha.clamp(0., 1.) as f32)
}

/// The sky: a vertical gradient through its colors, one band per pair.
fn paint_sky(colors: &[u32], bounds: Bounds<Pixels>, window: &mut Window) {
    if colors.len() == 1 {
        window.paint_quad(fill(bounds, color(colors[0] as f64, 1.)));
        return;
    }
    let bands = colors.len() - 1;
    let height = bounds.size.height / bands as f32;
    for (i, pair) in colors.windows(2).enumerate() {
        let band = Bounds::new(
            point(bounds.origin.x, bounds.origin.y + height * i as f32),
            // A pixel of overlap hides the seams.
            size(bounds.size.width, height + px(1.)),
        );
        let gradient = linear_gradient(
            180.,
            linear_color_stop(color(pair[0] as f64, 1.), 0.),
            linear_color_stop(color(pair[1] as f64, 1.), 1.),
        );
        window.paint_quad(fill(band, gradient));
    }
}

/// A glyph shaped once: its font, id, advance and vertical metrics.
#[derive(Clone, Copy)]
struct Glyph {
    font: FontId,
    id: GlyphId,
    emoji: bool,
    width: f32,
    ascent: f32,
    descent: f32,
}

thread_local! {
    static GLYPH_CACHE: std::cell::RefCell<HashMap<(char, u32, bool), Option<Glyph>>> =
        Default::default();
    /// The family the cached glyphs were shaped with; a new code font
    /// empties the cache.
    static GLYPH_FAMILY: std::cell::RefCell<SharedString> = Default::default();
}

fn glyph(
    ch: char,
    size: f32,
    bold: bool,
    family: &SharedString,
    window: &mut Window,
) -> Option<Glyph> {
    let key = (ch, (size * 4.).round() as u32, bold);
    if let Some(hit) = GLYPH_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return hit;
    }
    let mut text = [0u8; 4];
    let text = ch.encode_utf8(&mut text);
    let mut font = font(family.clone());
    if bold {
        font.weight = FontWeight::BOLD;
    }
    let run = TextRun {
        len: text.len(),
        font,
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = window
        .text_system()
        .layout_line(text, px(size), &[run], None);
    let shaped = layout.runs.first().and_then(|run| {
        let g = run.glyphs.first()?;
        Some(Glyph {
            font: run.font_id,
            id: g.id,
            emoji: g.is_emoji,
            width: f32::from(layout.width),
            ascent: f32::from(layout.ascent),
            descent: f32::from(layout.descent),
        })
    });
    GLYPH_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        // Scenes draw a handful of characters; this only guards a runaway one.
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, shaped);
    });
    shaped
}

/// Side of a glow's picture, in pixels: scaled to any radius, the falloff
/// stays smooth.
const GLOW_SIZE: u32 = 64;
/// Steps of a glow's alpha: each has its own picture, as GPUI can't fade
/// an image; finer than the eye tells apart.
const GLOW_LEVELS: f64 = 64.;

thread_local! {
    /// Glow pictures by color and alpha step, kept in GPUI's atlas.
    static GLOW_CACHE: std::cell::RefCell<HashMap<(u32, u8), Arc<RenderImage>>> =
        Default::default();
}

/// The picture of a glow of `rgb` at `alpha`, or `None` when it's too faint
/// to show. One image replaces the 28 stacked discs it used to be.
fn glow_image(rgb: u32, alpha: f64, window: &mut Window) -> Option<Arc<RenderImage>> {
    let level = (alpha.clamp(0., 1.) * GLOW_LEVELS).round() as u8;
    if level == 0 {
        return None;
    }
    GLOW_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(hit) = cache.get(&(rgb, level)) {
            return Some(hit.clone());
        }
        // Only guards a scene that animates its glows' colors.
        if cache.len() >= 512 {
            for (_, old) in cache.drain() {
                let _ = window.drop_image(old);
            }
        }
        let image = Arc::new(glow_picture(rgb, f64::from(level) / GLOW_LEVELS)?);
        cache.insert((rgb, level), image.clone());
        Some(image)
    })
}

/// A glow's falloff as straight-alpha BGRA pixels: what the 28 discs
/// stacked, each `alpha` × 0.085 and a 28th smaller than the last, came to
/// at each distance, without their steps.
fn glow_picture(rgb: u32, alpha: f64) -> Option<RenderImage> {
    const RINGS: f64 = 28.;
    let each = alpha * 0.085;
    let half = f64::from(GLOW_SIZE) / 2.;
    let [_, r, g, b] = rgb.to_be_bytes();
    let mut bgra = Vec::with_capacity((GLOW_SIZE * GLOW_SIZE * 4) as usize);
    for y in 0..GLOW_SIZE {
        for x in 0..GLOW_SIZE {
            let d = (f64::from(x) + 0.5 - half).hypot(f64::from(y) + 0.5 - half) / half;
            // How many discs cover this distance.
            let discs = if d <= 1. {
                (RINGS * (1. - d) + 1.).min(RINGS)
            } else {
                0.
            };
            let a = 1. - (1. - each).powf(discs);
            bgra.extend([b, g, r, (a * 255.).round() as u8]);
        }
    }
    let buffer = image::RgbaImage::from_raw(GLOW_SIZE, GLOW_SIZE, bgra)?;
    Some(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// The subpaths of a path command's `count` points from `start` (`kit.js`:
/// each run of x, y pairs ends with a NaN pair, `1` when it closes), or
/// nothing when the command points outside `points`.
fn subpaths(points: &[f64], start: f64, count: f64) -> impl Iterator<Item = (&[[f64; 2]], bool)> {
    let pairs = points.as_chunks::<2>().0;
    let (start, count) = (start as usize, count as usize);
    let run = pairs.get(start..start.saturating_add(count)).unwrap_or(&[]);
    run.split_inclusive(|p| p[0].is_nan())
        .map(|run| match run.split_last() {
            Some((last, body)) if last[0].is_nan() => (body, last[1] != 0.),
            _ => (run, false),
        })
}

/// Paint a scene's frame (`kit.js` documents the commands).
fn paint_frame(
    commands: &[f64],
    points: &[f64],
    origin: Point<Pixels>,
    window: &mut Window,
    _: &mut App,
) {
    let family = ui::mono();
    GLYPH_FAMILY.with(|current| {
        if *current.borrow() != family {
            GLYPH_CACHE.with(|c| c.borrow_mut().clear());
            *current.borrow_mut() = family.clone();
        }
    });
    let (ox, oy) = (f32::from(origin.x), f32::from(origin.y));
    let at = |x: f64, y: f64| point(px(ox + x as f32), px(oy + y as f32));
    for c in commands.as_chunks::<STRIDE>().0 {
        match c[0] as u32 {
            // rect: x, y, w, h, radius, color, alpha
            1 => {
                if c[7] < 0.005 {
                    continue;
                }
                let bounds = Bounds::new(at(c[1], c[2]), size(px(c[3] as f32), px(c[4] as f32)));
                window.paint_quad(fill(bounds, color(c[6], c[7])).corner_radii(px(c[5] as f32)));
            }
            // ellipse: x, y, rx, ry, color, alpha
            2 => {
                if c[6] < 0.005 {
                    continue;
                }
                let (rx, ry) = (c[3] as f32, c[4] as f32);
                let bounds =
                    Bounds::new(at(c[1] - c[3], c[2] - c[4]), size(px(rx * 2.), px(ry * 2.)));
                window.paint_quad(fill(bounds, color(c[5], c[6])).corner_radii(px(rx.min(ry))));
            }
            // glyph: x (center), y (middle), size, code point, color, alpha, bold
            3 => {
                if c[6] < 0.01 {
                    continue;
                }
                let Some(ch) = char::from_u32(c[4] as u32) else {
                    continue;
                };
                let size = (c[3] as f32).clamp(4., 200.);
                let Some(g) = glyph(ch, size, c[7] != 0., &family, window) else {
                    continue;
                };
                let baseline = at(
                    c[1] - f64::from(g.width) / 2.,
                    c[2] + f64::from(g.ascent - g.descent) / 2.,
                );
                let _ = if g.emoji {
                    window.paint_emoji(baseline, g.font, g.id, px(size))
                } else {
                    window.paint_glyph(baseline, g.font, g.id, px(size), color(c[5], c[6]))
                };
            }
            // glow: x, y, r, color, alpha (no radial gradient in GPUI: a
            // picture of the falloff, scaled to the radius)
            4 => {
                let r = c[3];
                let Some(image) = glow_image(c[4] as u32, c[5], window) else {
                    continue;
                };
                let bounds = Bounds::new(
                    at(c[1] - r, c[2] - r),
                    size(px(r as f32 * 2.), px(r as f32 * 2.)),
                );
                let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
            }
            // gradient: x, y, w, h, angle, from, to, from alpha, to alpha
            5 => {
                let bounds = Bounds::new(at(c[1], c[2]), size(px(c[3] as f32), px(c[4] as f32)));
                let gradient = linear_gradient(
                    c[5] as f32,
                    linear_color_stop(color(c[6], c[8]), 0.),
                    linear_color_stop(color(c[7], c[9]), 1.),
                );
                window.paint_quad(fill(bounds, gradient));
            }
            // line: x1, y1, x2, y2, width, color, alpha
            6 => {
                let mut path = PathBuilder::stroke(px((c[5] as f32).max(0.5)));
                path.move_to(at(c[1], c[2]));
                path.line_to(at(c[3], c[4]));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color(c[6], c[7]));
                }
            }
            // path: start, count, stroke width (0 fills), color, alpha
            // path gradient: start, count, angle, from, to, from alpha, to alpha
            7 | 8 => {
                let gradient = c[0] as u32 == 8;
                let width = if gradient { 0. } else { c[3] as f32 };
                if !gradient && c[5] < 0.005 {
                    continue;
                }
                let mut path = if width > 0. {
                    PathBuilder::stroke(px(width))
                } else {
                    PathBuilder::fill()
                };
                for (run, closed) in subpaths(points, c[1], c[2]) {
                    let [first, rest @ ..] = run else { continue };
                    if rest.is_empty() {
                        continue;
                    }
                    path.move_to(at(first[0], first[1]));
                    for p in rest {
                        path.line_to(at(p[0], p[1]));
                    }
                    if closed || width == 0. {
                        path.close();
                    }
                }
                let Ok(path) = path.build() else { continue };
                if gradient {
                    window.paint_path(
                        path,
                        linear_gradient(
                            c[3] as f32,
                            linear_color_stop(color(c[4], c[6]), 0.),
                            linear_color_stop(color(c[5], c[7]), 1.),
                        ),
                    );
                } else {
                    window.paint_path(path, color(c[4], c[5]));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use super::{
        Motion, Power, UNFOCUSED_KEY, eased, lets_move, read_animate_unfocused, scene_moves,
    };

    #[test]
    fn a_window_behind_rests_motion_unless_the_person_keeps_it() {
        // Off (the default): only a window in front lets motion run.
        assert!(lets_move(true, false));
        assert!(!lets_move(false, false));
        // On: a window behind keeps it running too.
        assert!(lets_move(false, true));
        assert!(lets_move(true, true));
    }

    #[test]
    fn a_scene_behind_moves_only_when_chosen_and_nothing_stops_it() {
        // (motion, speed, idle, window_active, animate_unfocused, reduce)
        assert!(!scene_moves(Motion::Calm, 1., false, false, false, false));
        assert!(scene_moves(Motion::Calm, 1., false, false, true, false));
        // Reduced motion, Still, saving power or no speed still win.
        assert!(!scene_moves(Motion::Calm, 1., false, false, true, true));
        assert!(!scene_moves(Motion::Still, 1., false, false, true, false));
        let saving = eased(Motion::Fluid, Power::Saving);
        assert!(!scene_moves(saving, 1., false, false, true, false));
        assert!(!scene_moves(Motion::Calm, 0., false, false, true, false));
    }

    #[test]
    fn a_kept_scene_behind_never_rests_for_want_of_input() {
        // Nobody touches a window behind: kept moving, it doesn't rest.
        assert!(scene_moves(Motion::Calm, 1., true, false, true, false));
        // In front, an untouched window still rests, with or without it.
        assert!(!scene_moves(Motion::Calm, 1., true, true, true, false));
        assert!(!scene_moves(Motion::Calm, 1., true, true, false, false));
        assert!(scene_moves(Motion::Calm, 1., false, true, false, false));
    }

    #[test]
    fn animate_when_unfocused_is_off_until_saved_on() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-backdrop-unfocused-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // No file, then a file without the key: off.
        assert!(!read_animate_unfocused(&path));
        crate::shared::themes::write_key(&path, "theme", "Gentle".into()).unwrap();
        assert!(!read_animate_unfocused(&path));
        crate::shared::themes::write_key(&path, UNFOCUSED_KEY, true.into()).unwrap();
        assert!(read_animate_unfocused(&path));
        crate::shared::themes::write_key(&path, UNFOCUSED_KEY, false.into()).unwrap();
        assert!(!read_animate_unfocused(&path));
        let _ = std::fs::remove_dir_all(dir);
    }
}
