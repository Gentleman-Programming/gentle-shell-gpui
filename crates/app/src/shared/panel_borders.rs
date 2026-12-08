//! The thin edge round the window's panels, as chosen in Configuration
//! (`gentle_core::panel_borders`).

use gentle_core::panel_borders::{self, PanelBorders};
use gpui_kit::*;

use crate::shared::{themes, ui};

/// How strong the Neutral line is: Tern's edge measures about this much
/// white over its dark glass (black over a light one).
const NEUTRAL_ALPHA: f32 = 0.14;

#[derive(Clone, Copy)]
struct PanelBordersChoice {
    choice: PanelBorders,
    /// The custom color, `0xRRGGBB`, once one was picked.
    color: Option<u32>,
}

impl Global for PanelBordersChoice {}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let read = |key| themes::store_path().and_then(|path| themes::read_key(&path, key));
    cx.set_global(PanelBordersChoice {
        choice: PanelBorders::from_json(read(panel_borders::KEY).as_ref()),
        color: panel_borders::color_from_json(read(panel_borders::COLOR_KEY).as_ref()),
    });
}

fn saved(cx: &App) -> PanelBordersChoice {
    cx.try_global::<PanelBordersChoice>()
        .copied()
        .unwrap_or(PanelBordersChoice {
            choice: PanelBorders::default(),
            color: None,
        })
}

pub fn choice(cx: &App) -> PanelBorders {
    saved(cx).choice
}

/// The custom color as picked, if any.
pub fn custom_color(cx: &App) -> Option<Hsla> {
    saved(cx).color.map(|c| rgb(c).into())
}

/// The neutral line: light over a dark theme, dark over a light one.
fn neutral() -> Hsla {
    let base = if themes::palette(|p| p.light) {
        black()
    } else {
        white()
    };
    base.opacity(NEUTRAL_ALPHA)
}

/// The color of an unfocused panel's 1 px edge, or clear when the choice is
/// Off (the width stays, so nothing shifts). Theme is `border_strong`, the
/// frame of screens and islands (`border` is too faint over the glass);
/// Custom before a color is picked draws the neutral line.
pub fn edge(cx: &App) -> Hsla {
    edge_of(saved(cx).choice, cx)
}

/// The edge `choice` draws (`edge`), whether or not it is the saved one.
pub fn edge_of(choice: PanelBorders, cx: &App) -> Hsla {
    let saved = saved(cx);
    match choice {
        PanelBorders::Off => transparent_black(),
        PanelBorders::Theme => ui::border_strong(),
        PanelBorders::Neutral => neutral(),
        PanelBorders::Custom => saved.color.map_or_else(neutral, |c| rgb(c).into()),
    }
}

/// Choose and save the edge; every window redraws with it.
pub fn set(choice: PanelBorders, cx: &mut App) {
    let color = saved(cx).color;
    cx.set_global(PanelBordersChoice { choice, color });
    cx.refresh_windows();
    save(panel_borders::KEY, choice.to_json());
}

/// Pick and save the custom color (its alpha is dropped); every window
/// redraws with it.
pub fn set_color(color: Hsla, cx: &mut App) {
    let rgb = to_rgb(color);
    let choice = saved(cx).choice;
    cx.set_global(PanelBordersChoice {
        choice,
        color: Some(rgb),
    });
    cx.refresh_windows();
    save(panel_borders::COLOR_KEY, panel_borders::color_to_json(rgb));
}

/// `color` as `0xRRGGBB`, its alpha dropped: how a picked color is saved.
pub fn to_rgb(color: Hsla) -> u32 {
    let Rgba { r, g, b, .. } = color.into();
    let channel = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    (channel(r) << 16) | (channel(g) << 8) | channel(b)
}

fn save(key: &str, value: serde_json::Value) {
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, key, value)
    {
        eprintln!("gentle-shell-gpui: could not save the panel borders: {err}");
    }
}
