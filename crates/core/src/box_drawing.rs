//! Box-drawing characters (`─ │ ┌ ╭ ┼ ━ …`) as geometry for the terminal to
//! paint itself, the way dedicated terminals do: a font draws them at its own
//! height, so with any line spacing above the font's the vertical strokes
//! leave a gap on every row instead of joining into one line.
//!
//! Only straight light/heavy lines, their junctions, the half lines and the
//! rounded corners are covered; dashed and double lines keep the font.

/// How thick one arm of a glyph is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Weight {
    None,
    Light,
    Heavy,
}

/// Which corner a rounded glyph (`╭ ╮ ╯ ╰`) bends at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
}

/// A rectangle in px, relative to the cell's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// One piece of a glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    /// A filled rectangle.
    Fill(Rect),
    /// A quarter of a rounded box: the outline of `rect` drawn only on the
    /// two sides that meet at `corner`, `thickness` wide, that corner rounded
    /// with `radius`.
    Arc {
        rect: Rect,
        corner: Corner,
        thickness: f32,
        radius: f32,
    },
}

/// The arms of `c` (up, down, left, right), or `None` when the font draws it.
fn arms(c: char) -> Option<[Weight; 4]> {
    use Weight::{Heavy as H, Light as L, None as N};
    let arms = match c {
        '─' => [N, N, L, L],
        '━' => [N, N, H, H],
        '│' => [L, L, N, N],
        '┃' => [H, H, N, N],
        '┌' => [N, L, N, L],
        '┍' => [N, L, N, H],
        '┎' => [N, H, N, L],
        '┏' => [N, H, N, H],
        '┐' => [N, L, L, N],
        '┑' => [N, L, H, N],
        '┒' => [N, H, L, N],
        '┓' => [N, H, H, N],
        '└' => [L, N, N, L],
        '┕' => [L, N, N, H],
        '┖' => [H, N, N, L],
        '┗' => [H, N, N, H],
        '┘' => [L, N, L, N],
        '┙' => [L, N, H, N],
        '┚' => [H, N, L, N],
        '┛' => [H, N, H, N],
        '├' => [L, L, N, L],
        '┝' => [L, L, N, H],
        '┞' => [H, L, N, L],
        '┟' => [L, H, N, L],
        '┠' => [H, H, N, L],
        '┡' => [H, L, N, H],
        '┢' => [L, H, N, H],
        '┣' => [H, H, N, H],
        '┤' => [L, L, L, N],
        '┥' => [L, L, H, N],
        '┦' => [H, L, L, N],
        '┧' => [L, H, L, N],
        '┨' => [H, H, L, N],
        '┩' => [H, L, H, N],
        '┪' => [L, H, H, N],
        '┫' => [H, H, H, N],
        '┬' => [N, L, L, L],
        '┭' => [N, L, H, L],
        '┮' => [N, L, L, H],
        '┯' => [N, L, H, H],
        '┰' => [N, H, L, L],
        '┱' => [N, H, H, L],
        '┲' => [N, H, L, H],
        '┳' => [N, H, H, H],
        '┴' => [L, N, L, L],
        '┵' => [L, N, H, L],
        '┶' => [L, N, L, H],
        '┷' => [L, N, H, H],
        '┸' => [H, N, L, L],
        '┹' => [H, N, H, L],
        '┺' => [H, N, L, H],
        '┻' => [H, N, H, H],
        '┼' => [L, L, L, L],
        '┽' => [L, L, H, L],
        '┾' => [L, L, L, H],
        '┿' => [L, L, H, H],
        '╀' => [H, L, L, L],
        '╁' => [L, H, L, L],
        '╂' => [H, H, L, L],
        '╃' => [H, L, H, L],
        '╄' => [H, L, L, H],
        '╅' => [L, H, H, L],
        '╆' => [L, H, L, H],
        '╇' => [H, L, H, H],
        '╈' => [L, H, H, H],
        '╉' => [H, H, H, L],
        '╊' => [H, H, L, H],
        '╋' => [H, H, H, H],
        '╭' => [N, L, N, L],
        '╮' => [N, L, L, N],
        '╯' => [L, N, L, N],
        '╰' => [L, N, N, L],
        '╴' => [N, N, L, N],
        '╵' => [L, N, N, N],
        '╶' => [N, N, N, L],
        '╷' => [N, L, N, N],
        '╸' => [N, N, H, N],
        '╹' => [H, N, N, N],
        '╺' => [N, N, N, H],
        '╻' => [N, H, N, N],
        '╼' => [N, N, L, H],
        '╽' => [L, H, N, N],
        '╾' => [N, N, H, L],
        '╿' => [H, L, N, N],
        _ => return None,
    };
    Some(arms)
}

fn rounded(c: char) -> Option<Corner> {
    match c {
        '╭' => Some(Corner::TopLeft),
        '╮' => Some(Corner::TopRight),
        '╯' => Some(Corner::BottomRight),
        '╰' => Some(Corner::BottomLeft),
        _ => None,
    }
}

/// Whether the terminal paints `c` itself (see [`pieces`]).
pub fn is_box_drawing(c: char) -> bool {
    arms(c).is_some()
}

/// Hands `emit` the pieces that draw `c` in a `width` × `height` cell with
/// `light` px strokes (heavy ones are twice as thick). Strokes sit on whole
/// px from the cell's corner and every arm runs to the cell's edge, so
/// neighbours join. Nothing when `c` isn't a glyph this module covers.
pub fn pieces(c: char, width: f32, height: f32, light: f32, mut emit: impl FnMut(Piece)) {
    let Some(arms) = arms(c) else {
        return;
    };
    let light = light.max(1.).round();
    let thickness = |w: Weight| match w {
        Weight::None => 0.,
        Weight::Light => light,
        Weight::Heavy => light * 2.,
    };
    let [up, down, left, right] = arms.map(thickness);
    // The middle of the cell, snapped so a stroke of `t` starts on a whole px.
    let start_x = |t: f32| ((width - t) / 2.).round();
    let start_y = |t: f32| ((height - t) / 2.).round();

    if let Some(corner) = rounded(c) {
        let t = light;
        let (x, y) = (start_x(t), start_y(t));
        let rect = match corner {
            Corner::TopLeft => Rect {
                x,
                y,
                w: width - x,
                h: height - y,
            },
            Corner::TopRight => Rect {
                x: 0.,
                y,
                w: x + t,
                h: height - y,
            },
            Corner::BottomRight => Rect {
                x: 0.,
                y: 0.,
                w: x + t,
                h: y + t,
            },
            Corner::BottomLeft => Rect {
                x,
                y: 0.,
                w: width - x,
                h: y + t,
            },
        };
        return emit(Piece::Arc {
            rect,
            corner,
            thickness: t,
            radius: rect.w.min(rect.h),
        });
    }

    // Arms run through the crossing stroke, so junctions have no notch; with
    // nothing crossing, through their own middle.
    let vertical = up.max(down);
    let horizontal = left.max(right);
    let (cross_y, cross_h) = if horizontal > 0. {
        (start_y(horizontal), horizontal)
    } else {
        (start_y(vertical), vertical)
    };
    let (cross_x, cross_w) = if vertical > 0. {
        (start_x(vertical), vertical)
    } else {
        (start_x(horizontal), horizontal)
    };
    let mut fill = |x: f32, y: f32, w: f32, h: f32| emit(Piece::Fill(Rect { x, y, w, h }));
    if up > 0. {
        fill(start_x(up), 0., up, cross_y + cross_h);
    }
    if down > 0. {
        fill(start_x(down), cross_y, down, height - cross_y);
    }
    if left > 0. {
        fill(0., start_y(left), cross_x + cross_w, left);
    }
    if right > 0. {
        fill(cross_x, start_y(right), width - cross_x, right);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(c: char, w: f32, h: f32) -> Vec<Piece> {
        let mut out = Vec::new();
        pieces(c, w, h, 1., |p| out.push(p));
        out
    }

    fn fills(c: char, w: f32, h: f32) -> Vec<Rect> {
        all(c, w, h)
            .into_iter()
            .map(|p| match p {
                Piece::Fill(r) => r,
                Piece::Arc { .. } => panic!("{c} is not rounded"),
            })
            .collect()
    }

    #[test]
    fn a_vertical_line_fills_its_cell_top_to_bottom_so_rows_join() {
        // A tall cell (line spacing 1.3): the font's glyph would stop short.
        let rects = fills('│', 7.8, 17.);
        let top = rects.iter().map(|r| r.y).fold(f32::MAX, f32::min);
        let bottom = rects.iter().map(|r| r.y + r.h).fold(0., f32::max);
        assert_eq!((top, bottom), (0., 17.));
        // Every row puts the stroke at the same x.
        assert!(rects.iter().all(|r| r.x == rects[0].x && r.w == 1.));
    }

    #[test]
    fn a_horizontal_line_runs_edge_to_edge() {
        let rects = fills('─', 7.8, 17.);
        let left = rects.iter().map(|r| r.x).fold(f32::MAX, f32::min);
        let right = rects.iter().map(|r| r.x + r.w).fold(0., f32::max);
        assert_eq!((left, right), (0., 7.8));
    }

    #[test]
    fn junctions_reach_every_edge_they_name_and_no_other() {
        let (w, h) = (8., 16.);
        let reaches = |c: char| {
            let rects = fills(c, w, h);
            let any = |f: &dyn Fn(&Rect) -> bool| rects.iter().any(f);
            [
                any(&|r| r.y == 0.),
                any(&|r| r.y + r.h == h),
                any(&|r| r.x == 0.),
                any(&|r| r.x + r.w == w),
            ]
        };
        assert_eq!(reaches('┼'), [true; 4]);
        assert_eq!(reaches('├'), [true, true, false, true]);
        assert_eq!(reaches('┘'), [true, false, true, false]);
        assert_eq!(reaches('╶'), [false, false, false, true]);
    }

    #[test]
    fn corners_cover_the_crossing_so_they_have_no_notch() {
        // ┌: the right arm starts where the down arm starts, and the down arm
        // starts where the right arm's stroke does.
        let rects = fills('┌', 8., 16.);
        let down = rects.iter().find(|r| r.y + r.h == 16.).unwrap();
        let right = rects.iter().find(|r| r.x + r.w == 8.).unwrap();
        assert_eq!(right.x, down.x);
        assert_eq!(down.y, right.y);
    }

    #[test]
    fn heavy_strokes_are_twice_as_thick() {
        assert_eq!(fills('┃', 8., 16.)[0].w, 2.);
        assert_eq!(fills('━', 8., 16.)[0].h, 2.);
    }

    #[test]
    fn rounded_corners_bend_toward_the_arms_they_join() {
        let [Piece::Arc { rect, corner, .. }] = all('╭', 8., 16.)[..] else {
            panic!("╭ is one arc");
        };
        assert_eq!(corner, Corner::TopLeft);
        // It runs to the right and bottom edges, to meet ─ and │.
        assert_eq!((rect.x + rect.w, rect.y + rect.h), (8., 16.));
        // And starts where │ and ─ strokes sit.
        assert_eq!(rect.x, fills('│', 8., 16.)[0].x);
        assert_eq!(rect.y, fills('─', 8., 16.)[0].y);
    }

    #[test]
    fn text_and_unlisted_lines_keep_the_font() {
        for c in ['a', '═', '┄', '█', ' '] {
            assert!(!is_box_drawing(c));
            assert!(all(c, 8., 16.).is_empty());
        }
    }
}
