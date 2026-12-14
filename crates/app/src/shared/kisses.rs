//! Pixel kisses: Gentle Shell's lips and heart sprites, painted dot by dot.
//! The welcome finale blows a handful from the rose; the composer blows
//! small ones from the caret while you type, unless Configuration turned
//! them off (`gentle_core::typing_kisses`).

use gentle_core::typing_kisses::{self, TypingKisses};
use gpui_kit::*;

use crate::shared::{themes, ui};

struct TypingChoice {
    mode: TypingKisses,
    glyph: Option<String>,
}

impl Global for TypingChoice {}

/// Read the saved choice and particle glyph for the composer's kisses.
pub fn init(cx: &mut App) {
    let path = themes::store_path();
    let saved_mode = path
        .as_ref()
        .and_then(|path| themes::read_key(path, typing_kisses::KEY));
    let saved_glyph = path
        .as_ref()
        .and_then(|path| themes::read_key(path, typing_kisses::GLYPH_KEY));
    cx.set_global(TypingChoice {
        mode: TypingKisses::from_json(saved_mode.as_ref()),
        glyph: typing_kisses::glyph_from_json(saved_glyph.as_ref()),
    });
}

/// The composer's kisses as chosen in Configuration.
pub fn typing(cx: &App) -> TypingKisses {
    cx.try_global::<TypingChoice>()
        .map_or_else(TypingKisses::default, |c| c.mode)
}

/// Choose and save whether the composer blows kisses.
pub fn set_typing(choice: TypingKisses, cx: &mut App) {
    let current_glyph = glyph(cx);
    cx.set_global(TypingChoice {
        mode: choice,
        glyph: current_glyph,
    });
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, typing_kisses::KEY, choice.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the typing kisses: {err}");
    }
}

/// The custom particle glyph, or `None` for the default pixel-art kisses.
pub fn glyph(cx: &App) -> Option<String> {
    cx.try_global::<TypingChoice>()
        .and_then(|c| c.glyph.clone())
}

/// Choose and save the custom particle glyph (`None` restores the default).
pub fn set_glyph(raw: Option<&str>, cx: &mut App) {
    let mode = typing(cx);
    let normalized = raw.and_then(typing_kisses::normalize_glyph);
    let json = typing_kisses::glyph_to_json(normalized.as_deref());
    cx.set_global(TypingChoice {
        mode,
        glyph: normalized,
    });
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, typing_kisses::GLYPH_KEY, json)
    {
        eprintln!("gentle-shell-gpui: could not save the typing kisses glyph: {err}");
    }
}

/// Pixel lips: `#` the lips, `o` the line between them.
pub const LIPS: [&str; 6] = [
    "..###.###..",
    ".#########.",
    "###########",
    "#ooooooooo#",
    ".#########.",
    "..#######..",
];
/// A pixel heart.
pub const HEART: [&str; 6] = [
    ".##.##.", "#######", "#######", ".#####.", "..###..", "...#...",
];

/// A stable pseudo-random value in 0..1 for kiss `i`'s `salt`.
pub fn noise(i: usize, salt: u32) -> f32 {
    let mut x = (i as u32).wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.
}

/// Paint `sprite` centered on `center`, `dot` px per pixel.
pub fn paint_sprite(
    window: &mut Window,
    sprite: &[&str],
    center: Point<Pixels>,
    dot: f32,
    body: Hsla,
    line: Hsla,
) {
    let rows = sprite.len() as f32;
    let cols = sprite[0].len() as f32;
    let left = center.x - px(cols * dot / 2.);
    let top = center.y - px(rows * dot / 2.);
    for (y, row) in sprite.iter().enumerate() {
        for (x, cell) in row.chars().enumerate() {
            let color = match cell {
                '#' => body,
                'o' => line,
                _ => continue,
            };
            let origin = point(left + px(x as f32 * dot), top + px(y as f32 * dot));
            window.paint_quad(fill(
                Bounds::new(origin, size(px(dot * 0.9), px(dot * 0.9))),
                color,
            ));
        }
    }
}

/// Paint one emoji glyph centered on `center` at `font_size` with `alpha` opacity.
fn paint_glyph(
    window: &mut Window,
    cx: &mut App,
    text: &str,
    center: Point<Pixels>,
    font_size: Pixels,
    alpha: f32,
) {
    let mut style = window.text_style();
    style.color = ui::fg().opacity(alpha);
    let run = style.to_run(text.len());
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        font_size,
        &[run],
        None,
    );
    let line_height = font_size * 1.2;
    let origin = point(center.x - line.width / 2., center.y - line_height / 2.);
    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
}

/// Paint a flying composer particle at normalized `age` (`0..1`) rising from `from`.
/// When `glyph` is `None`, paints the default pixel-art lips and hearts.
pub fn paint_particle(
    window: &mut Window,
    cx: &mut App,
    from: Point<Pixels>,
    i: usize,
    age: f32,
    glyph: Option<&str>,
) {
    let travel = 1. - (1. - age).powi(3);
    let rise = 26. + 18. * noise(i, 2);
    let drift = (noise(i, 1) * 2. - 1.) * 12.;
    let sway = (age * 9. + i as f32).sin() * 4.;
    let at = point(
        from.x + px(drift * travel + sway),
        from.y - px(rise * travel),
    );
    let grow = ui::spring((age * 3.).min(1.));
    let alpha = if age > 0.55 { (1. - age) / 0.45 } else { 1. };

    if let Some(text) = glyph {
        let base = 13. + 4. * noise(i, 3);
        let font_size = px(base * (0.5 + 0.5 * grow));
        paint_glyph(window, cx, text, at, font_size, alpha);
        return;
    }

    let dot = (1.1 + 0.4 * noise(i, 3)) * (0.5 + 0.5 * grow);
    let heart = i % 4 == 3;
    let (body, line) = if heart {
        (ui::petal(), ui::petal())
    } else {
        (
            hsla(340. / 360., 0.85, 0.62, 1.),
            hsla(340. / 360., 0.70, 0.30, 1.),
        )
    };
    paint_sprite(
        window,
        if heart { &HEART } else { &LIPS },
        at,
        dot,
        body.opacity(alpha),
        line.opacity(alpha),
    );
}

/// Paint the active particle at rest inside a preview box.
pub fn paint_resting_particle(
    window: &mut Window,
    cx: &mut App,
    center: Point<Pixels>,
    glyph: Option<&str>,
) {
    if let Some(text) = glyph {
        paint_glyph(window, cx, text, center, px(16.), 1.);
        return;
    }
    paint_sprite(
        window,
        &LIPS,
        center,
        1.6,
        hsla(340. / 360., 0.85, 0.62, 1.),
        hsla(340. / 360., 0.70, 0.30, 1.),
    );
}
