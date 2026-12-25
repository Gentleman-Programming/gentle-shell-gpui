//! Cutting a hole in a page's X window (Linux) with the X SHAPE extension.
//!
//! GDK won't shape the window wry hosts the page in: it is a *foreign*
//! window to GDK (`gdk_x11_window_foreign_new_for_display` over wry's
//! `XCreateSimpleWindow`), and `gdk_window_shape_combine_region` silently
//! leaves foreign windows alone. So the request goes to the X server
//! directly, over the connection `linux.rs` already keeps, as the raw bytes
//! of SHAPE's `Rectangles` and `Mask` requests (x11rb is built without its
//! `shape` feature). A window's bounding shape clips every window inside it,
//! so shaping the container clips whatever GTK or WebKit draws in it.

use super::surface::{DeviceHole, rounded_bands};

/// SHAPE's minor opcodes and constants (shape.xml).
const RECTANGLES: u8 = 1;
const MASK: u8 = 2;
const SET: u8 = 0;
const BOUNDING: u8 = 0;
const UNSORTED: u8 = 0;

/// The rectangles `(x, y, width, height)` of a `width` × `height` window
/// that stay outside `hole` (all in the window's device pixels): rows above
/// and below it, and each of its rows' sides, its corners stepped as
/// [`rounded_bands`] steps them. Clipped to the window; empty ones dropped.
pub(crate) fn outside_rects(
    width: i32,
    height: i32,
    hole: DeviceHole,
) -> Vec<(i32, i32, i32, i32)> {
    let clip = |(x, y, w, h): (i32, i32, i32, i32)| {
        let (left, top) = (x.max(0), y.max(0));
        let (right, bottom) = ((x + w).min(width), (y + h).min(height));
        (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
    };
    let whole = (0, 0, width, height);
    if hole.right <= 0 || hole.bottom <= 0 || hole.left >= width || hole.top >= height {
        return clip(whole).into_iter().collect();
    }
    let mut kept = Vec::new();
    // The next row not yet covered.
    let mut y = i32::MIN;
    for (bx, by, bw, bh) in rounded_bands(hole) {
        if by > y {
            // Rows above the hole, or one its corners leave whole.
            kept.push((0, y.max(0), width, by - y.max(0)));
        }
        kept.push((0, by, bx, bh));
        kept.push((bx + bw, by, width - bx - bw, bh));
        y = by + bh;
    }
    kept.push((0, y.max(0), width, height - y.max(0)));
    kept.into_iter().filter_map(clip).collect()
}

/// SHAPE `Rectangles`: set `window`'s bounding shape to `rects`, in the
/// byte order of this machine (x11rb's connection speaks it).
pub(crate) fn rectangles_request(
    major: u8,
    window: u32,
    rects: &[(i32, i32, i32, i32)],
) -> Vec<u8> {
    let mut request = vec![major, RECTANGLES, 0, 0, SET, BOUNDING, UNSORTED, 0];
    request.extend_from_slice(&window.to_ne_bytes());
    // No offset.
    request.extend_from_slice(&[0; 4]);
    for &(x, y, w, h) in rects {
        let at = |v: i32| (v.clamp(i16::MIN.into(), i16::MAX.into()) as i16).to_ne_bytes();
        let span = |v: i32| (v.clamp(0, u16::MAX.into()) as u16).to_ne_bytes();
        request.extend_from_slice(&at(x));
        request.extend_from_slice(&at(y));
        request.extend_from_slice(&span(w));
        request.extend_from_slice(&span(h));
    }
    set_length(&mut request);
    request
}

/// Write `request`'s length, in 4-byte units, into its header.
fn set_length(request: &mut [u8]) {
    let units = u16::try_from(request.len() / 4).unwrap_or(0);
    request[2..4].copy_from_slice(&units.to_ne_bytes());
}

/// SHAPE `Mask` with no pixmap: `window` gets its plain rectangle back.
pub(crate) fn reset_request(major: u8, window: u32) -> Vec<u8> {
    let mut request = vec![major, MASK, 0, 0, SET, BOUNDING, 0, 0];
    request.extend_from_slice(&window.to_ne_bytes());
    // No offset, and no pixmap (`None`): the shape goes.
    request.extend_from_slice(&[0; 8]);
    set_length(&mut request);
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hole(left: i32, top: i32, right: i32, bottom: i32, radius: i32) -> DeviceHole {
        DeviceHole {
            left,
            top,
            right,
            bottom,
            radius,
        }
    }

    fn covers(rects: &[(i32, i32, i32, i32)], x: i32, y: i32) -> bool {
        rects
            .iter()
            .any(|&(rx, ry, w, h)| x >= rx && x < rx + w && y >= ry && y < ry + h)
    }

    #[test]
    fn the_window_keeps_everything_around_a_square_hole() {
        assert_eq!(
            outside_rects(100, 50, hole(60, 10, 80, 30, 0)),
            vec![
                (0, 0, 100, 10),
                (0, 10, 60, 20),
                (80, 10, 20, 20),
                (0, 30, 100, 20),
            ]
        );
    }

    /// Every pixel is kept exactly when it is outside the rounded hole; a
    /// hole running past the window's edge is clipped there.
    #[test]
    fn a_rounded_hole_past_the_edge_is_cut_exactly() {
        let h = hole(60, 10, 120, 30, 4);
        let rects = outside_rects(100, 50, h);
        let bands = rounded_bands(h);
        for y in 0..50 {
            for x in 0..100 {
                assert_eq!(covers(&rects, x, y), !covers(&bands, x, y), "pixel {x},{y}");
            }
        }
        // The rounded corner over the page keeps the page's pixel there.
        assert!(covers(&rects, 60, 10) && !covers(&rects, 64, 14));
        // Inside the window and disjoint: their areas add up.
        let area: i32 = rects.iter().map(|r| r.2 * r.3).sum();
        let kept = (0..50)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .filter(|&(x, y)| covers(&rects, x, y))
            .count() as i32;
        assert_eq!(area, kept);
        assert!(
            rects
                .iter()
                .all(|r| r.0 >= 0 && r.1 >= 0 && r.0 + r.2 <= 100 && r.1 + r.3 <= 50)
        );
    }

    #[test]
    fn a_hole_clear_of_the_window_keeps_all_of_it() {
        assert_eq!(
            outside_rects(100, 50, hole(10, -40, 30, -10, 4)),
            vec![(0, 0, 100, 50)]
        );
        assert_eq!(
            outside_rects(100, 50, hole(120, 10, 140, 30, 0)),
            vec![(0, 0, 100, 50)]
        );
    }

    /// The bytes x11rb's own (feature-gated) `shape::RectanglesRequest` and
    /// `MaskRequest` serialize to: header, window, offsets, rectangles.
    #[test]
    fn shape_requests_match_the_wire_format() {
        let window = 0x0120_0003u32;
        let mut expected = vec![131, 1, 0, 0, 0, 0, 0, 0];
        expected[2..4].copy_from_slice(&6u16.to_ne_bytes());
        expected.extend_from_slice(&window.to_ne_bytes());
        expected.extend_from_slice(&[0, 0, 0, 0]);
        for v in [1i16, 2] {
            expected.extend_from_slice(&v.to_ne_bytes());
        }
        for v in [3u16, 4] {
            expected.extend_from_slice(&v.to_ne_bytes());
        }
        assert_eq!(rectangles_request(131, window, &[(1, 2, 3, 4)]), expected);

        let mut reset = vec![131, 2, 0, 0, 0, 0, 0, 0];
        reset[2..4].copy_from_slice(&5u16.to_ne_bytes());
        reset.extend_from_slice(&window.to_ne_bytes());
        reset.extend_from_slice(&[0; 8]);
        assert_eq!(reset_request(131, window), reset);
    }
}
