//! Where a backdrop's picture or video sits in the window: how it fits
//! (`cover`, `contain`, `center`, `tile`), where it anchors, and how far it
//! drifts with the pointer (parallax).

/// How a picture or video fills the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// Fills the window, cropping what overflows (CSS `object-fit: cover`).
    #[default]
    Cover,
    /// Whole, as large as fits; the rest of the window shows what is under it.
    Contain,
    /// At its own size.
    Center,
    /// At its own size, repeated over the window.
    Tile,
}

impl Fit {
    pub const ALL: [Fit; 4] = [Fit::Cover, Fit::Contain, Fit::Center, Fit::Tile];

    /// The name in theme files and the app's settings.
    pub fn id(self) -> &'static str {
        match self {
            Fit::Cover => "cover",
            Fit::Contain => "contain",
            Fit::Center => "center",
            Fit::Tile => "tile",
        }
    }

    /// The fit called `id` (any case), if it is one.
    pub fn from_id(id: &str) -> Option<Fit> {
        Fit::ALL
            .into_iter()
            .find(|fit| fit.id().eq_ignore_ascii_case(id.trim()))
    }
}

/// The most parallax a backdrop takes: the share of the window the media
/// moves across, end to end.
pub const MAX_PARALLAX: f32 = 0.08;

/// At most this many tiles along each side: a tiny picture is scaled up
/// rather than repeated thousands of times.
const MAX_TILES: f32 = 64.;

/// Where `media` (its size in pixels) is drawn in a `window`-sized area, as
/// `[x, y, w, h]` rects: one for every fit but [`Fit::Tile`], which gives
/// as many as cover the window. `position` (0–1 each) anchors the media
/// where it doesn't fill the window (`contain`, `center`, `tile`) and picks
/// the part kept where it overflows (`cover`, `center`). `parallax` is the
/// share of the window the media may drift (see [`parallax_offset`]) and
/// `offset` how far it has drifted now: with `cover` the media is drawn
/// that much larger, so its edges never show however far it drifts.
pub fn media_rect(
    window: (f32, f32),
    media: (f32, f32),
    fit: Fit,
    position: (f32, f32),
    parallax: f32,
    offset: (f32, f32),
) -> Vec<[f32; 4]> {
    let (w, h) = window;
    let (mw, mh) = media;
    if !(w > 0. && h > 0. && mw > 0. && mh > 0.) {
        return Vec::new();
    }
    let (px, py) = (position.0.clamp(0., 1.), position.1.clamp(0., 1.));
    let place = |iw: f32, ih: f32| [(w - iw) * px + offset.0, (h - ih) * py + offset.1, iw, ih];
    match fit {
        Fit::Cover => {
            // The area the media covers: the window and the margin it drifts in.
            let parallax = parallax.clamp(0., MAX_PARALLAX);
            let (mx, my) = (w * parallax / 2., h * parallax / 2.);
            let (aw, ah) = (w + 2. * mx, h + 2. * my);
            let scale = (aw / mw).max(ah / mh);
            let (iw, ih) = (mw * scale, mh * scale);
            let (ox, oy) = (offset.0.clamp(-mx, mx), offset.1.clamp(-my, my));
            vec![[-mx + (aw - iw) * px + ox, -my + (ah - ih) * py + oy, iw, ih]]
        }
        Fit::Contain => {
            let scale = (w / mw).min(h / mh);
            vec![place(mw * scale, mh * scale)]
        }
        Fit::Center => vec![place(mw, mh)],
        Fit::Tile => {
            let scale = (w / (MAX_TILES * mw)).max(h / (MAX_TILES * mh)).max(1.);
            let (tw, th) = (mw * scale, mh * scale);
            let [ax, ay, _, _] = place(tw, th);
            // Back from the anchored tile to the first one reaching the window's edge.
            let x0 = ax - (ax / tw).ceil() * tw;
            let y0 = ay - (ay / th).ceil() * th;
            let columns = ((w - x0) / tw).ceil() as usize;
            let rows = ((h - y0) / th).ceil() as usize;
            let mut rects = Vec::with_capacity(columns * rows);
            for row in 0..rows {
                for column in 0..columns {
                    rects.push([x0 + column as f32 * tw, y0 + row as f32 * th, tw, th]);
                }
            }
            rects
        }
    }
}

/// How far the media drifts with the pointer at `pointer` in `window`: the
/// opposite way, up to `parallax` × the window across the whole window, so
/// the picture seems to lie behind the panes.
pub fn parallax_offset(pointer: (f32, f32), window: (f32, f32), parallax: f32) -> (f32, f32) {
    let parallax = parallax.clamp(0., MAX_PARALLAX);
    let along = |at: f32, size: f32| {
        if size > 0. {
            -((at / size).clamp(0., 1.) - 0.5) * parallax * size
        } else {
            0.
        }
    };
    (along(pointer.0, window.0), along(pointer.1, window.1))
}

/// How quickly the drift follows the pointer: the remaining distance
/// shrinks by e every this many seconds, so it settles in about 150 ms.
const EASE_SECONDS: f32 = 0.05;

/// Closer than this (in pixels) the drift snaps to where it goes.
const SETTLED: f32 = 0.25;

/// The drift `dt` seconds after it was at `from`, easing toward `to`, and
/// whether it got there (nothing left to redraw for).
pub fn ease_offset(from: (f32, f32), to: (f32, f32), dt: f32) -> ((f32, f32), bool) {
    let keep = (-dt.max(0.) / EASE_SECONDS).exp();
    let next = (to.0 + (from.0 - to.0) * keep, to.1 + (from.1 - to.1) * keep);
    if (next.0 - to.0).abs() < SETTLED && (next.1 - to.1).abs() < SETTLED {
        (to, true)
    } else {
        (next, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(rects: &[[f32; 4]], window: (f32, f32)) -> bool {
        // Every sampled point of the window lies inside some rect.
        (0..=20).all(|i| {
            (0..=20).all(|j| {
                let (x, y) = (window.0 * i as f32 / 20., window.1 * j as f32 / 20.);
                rects.iter().any(|[rx, ry, rw, rh]| {
                    x >= *rx - 0.01 && x <= rx + rw + 0.01 && y >= *ry - 0.01 && y <= ry + rh + 0.01
                })
            })
        })
    }

    #[test]
    fn fits_read_and_write_their_names() {
        for fit in Fit::ALL {
            assert_eq!(Fit::from_id(fit.id()), Some(fit));
        }
        assert_eq!(Fit::from_id(" Tile "), Some(Fit::Tile));
        assert_eq!(Fit::from_id("stretch"), None);
        assert_eq!(Fit::default(), Fit::Cover);
    }

    #[test]
    fn cover_crops_where_the_position_says() {
        // A wide picture in a 4:3 window: the height fills, the sides crop.
        let centered = media_rect(
            (800., 600.),
            (1600., 600.),
            Fit::Cover,
            (0.5, 0.5),
            0.,
            (0., 0.),
        );
        assert_eq!(centered, [[-400., 0., 1600., 600.]]);
        let left = media_rect(
            (800., 600.),
            (1600., 600.),
            Fit::Cover,
            (0., 0.5),
            0.,
            (0., 0.),
        );
        assert_eq!(left, [[0., 0., 1600., 600.]]);
        let right = media_rect(
            (800., 600.),
            (1600., 600.),
            Fit::Cover,
            (1., 0.5),
            0.,
            (0., 0.),
        );
        assert_eq!(right, [[-800., 0., 1600., 600.]]);
    }

    #[test]
    fn contain_letterboxes_at_the_position() {
        // A square in a wide window: full height, bars at the sides.
        let middle = media_rect(
            (1000., 500.),
            (100., 100.),
            Fit::Contain,
            (0.5, 0.5),
            0.,
            (0., 0.),
        );
        assert_eq!(middle, [[250., 0., 500., 500.]]);
        let left = media_rect(
            (1000., 500.),
            (100., 100.),
            Fit::Contain,
            (0., 1.),
            0.,
            (0., 0.),
        );
        assert_eq!(left, [[0., 0., 500., 500.]]);
        // A tall picture in a wide window: bars at the sides, never above.
        let [[_, y, w, h]] = media_rect(
            (1000., 500.),
            (100., 400.),
            Fit::Contain,
            (0.5, 0.5),
            0.,
            (0., 0.),
        )[..] else {
            panic!("one rect");
        };
        assert_eq!((y, w, h), (0., 125., 500.));
    }

    #[test]
    fn center_keeps_the_media_size() {
        let rects = media_rect(
            (800., 600.),
            (200., 100.),
            Fit::Center,
            (0.5, 0.5),
            0.,
            (0., 0.),
        );
        assert_eq!(rects, [[300., 250., 200., 100.]]);
        let corner = media_rect(
            (800., 600.),
            (200., 100.),
            Fit::Center,
            (1., 1.),
            0.,
            (0., 0.),
        );
        assert_eq!(corner, [[600., 500., 200., 100.]]);
    }

    #[test]
    fn tiles_cover_the_window_from_the_anchor() {
        let window = (1000., 700.);
        let rects = media_rect(window, (300., 200.), Fit::Tile, (0.5, 0.5), 0., (0., 0.));
        assert!(covers(&rects, window));
        // One tile sits exactly where `center` would put the media.
        assert!(rects.contains(&[350., 250., 300., 200.]));
        // Starting no further out than one tile, and all the same size.
        assert!(
            rects
                .iter()
                .all(|r| r[0] > -300. && r[1] > -200. && r[2] == 300. && r[3] == 200.)
        );
        // Drifted, still covered.
        let moved = media_rect(window, (300., 200.), Fit::Tile, (0., 0.), 0.04, (37., -21.));
        assert!(covers(&moved, window));
    }

    #[test]
    fn a_tiny_tile_is_scaled_up_instead_of_repeated_endlessly() {
        let rects = media_rect(
            (3840., 2160.),
            (1., 1.),
            Fit::Tile,
            (0.5, 0.5),
            0.,
            (0., 0.),
        );
        assert!(rects.len() <= 66 * 66, "{}", rects.len());
        assert!(covers(&rects, (3840., 2160.)));
    }

    #[test]
    fn cover_with_parallax_never_shows_an_edge() {
        let window = (1200., 800.);
        for media in [(1920., 1080.), (600., 1600.), (1200., 800.)] {
            for position in [(0., 0.), (0.5, 0.5), (1., 0.2)] {
                for pointer in [(0., 0.), (1200., 800.), (300., 700.), (600., 400.)] {
                    let offset = parallax_offset(pointer, window, MAX_PARALLAX);
                    let rects =
                        media_rect(window, media, Fit::Cover, position, MAX_PARALLAX, offset);
                    let [x, y, w, h] = rects[0];
                    assert!(
                        x <= 0.001 && y <= 0.001,
                        "{media:?} {position:?} {pointer:?}: {x}, {y}"
                    );
                    assert!(x + w >= window.0 - 0.001 && y + h >= window.1 - 0.001);
                    assert!((w / h - media.0 / media.1).abs() < 0.001, "keeps its shape");
                }
            }
        }
        // The margin makes it larger than plain cover, by the parallax share.
        let plain = media_rect(window, (1200., 800.), Fit::Cover, (0.5, 0.5), 0., (0., 0.))[0];
        let drifting = media_rect(
            window,
            (1200., 800.),
            Fit::Cover,
            (0.5, 0.5),
            0.05,
            (0., 0.),
        )[0];
        assert_eq!(plain, [0., 0., 1200., 800.]);
        assert!((drifting[2] - 1260.).abs() < 0.01 && (drifting[0] + 30.).abs() < 0.01);
    }

    #[test]
    fn the_media_drifts_against_the_pointer() {
        let window = (1000., 500.);
        assert_eq!(parallax_offset((500., 250.), window, 0.04), (0., 0.));
        // Pointer at the right edge: the media goes left by half the share.
        assert_eq!(parallax_offset((1000., 0.), window, 0.04), (-20., 10.));
        assert_eq!(parallax_offset((1000., 0.), window, 0.), (0., 0.));
        // Out of the window counts as its edge; more than the most is the most.
        assert_eq!(parallax_offset((-50., 900.), window, 1.), (40., -20.));
    }

    #[test]
    fn easing_settles_in_about_150_ms() {
        let mut at = (0., 0.);
        let mut done = false;
        let mut frames = 0;
        while !done {
            (at, done) = ease_offset(at, (40., -20.), 1. / 60.);
            frames += 1;
            assert!(frames < 60, "it settles");
        }
        assert_eq!(at, (40., -20.));
        assert!((6..=20).contains(&frames), "{frames} frames");
        // Already there: settled at once.
        assert_eq!(ease_offset((3., 4.), (3., 4.), 0.016), ((3., 4.), true));
    }

    #[test]
    fn nothing_to_place_is_no_rect() {
        assert!(
            media_rect((0., 600.), (10., 10.), Fit::Cover, (0.5, 0.5), 0., (0., 0.)).is_empty()
        );
        assert!(
            media_rect((800., 600.), (0., 10.), Fit::Tile, (0.5, 0.5), 0., (0., 0.)).is_empty()
        );
    }
}
