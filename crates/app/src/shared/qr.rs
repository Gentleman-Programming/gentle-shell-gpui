//! A QR code, drawn module by module: dark modules on a light square with the
//! quiet zone the symbol needs around it to scan.

use std::rc::Rc;

use gpui_kit::*;

/// Light modules around the symbol on every side, as the QR standard asks.
const QUIET: usize = 4;

/// A text encoded as a QR symbol: which of its modules are dark.
pub struct Qr {
    /// Modules per side, without the quiet zone.
    width: usize,
    dark: Vec<bool>,
}

impl Qr {
    /// The symbol for `text`; `None` when it is too long for one.
    pub fn new(text: &str) -> Option<Self> {
        let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
        Some(Self {
            width: code.width(),
            dark: code
                .to_colors()
                .into_iter()
                .map(|color| color == qrcode::Color::Dark)
                .collect(),
        })
    }

    /// Modules per side with the quiet zone.
    fn side(&self) -> usize {
        self.width + 2 * QUIET
    }

    /// The dark modules of each row as runs `(row, first column, length)`,
    /// counted from the quiet zone's corner.
    fn runs(&self) -> Vec<(usize, usize, usize)> {
        let mut runs = Vec::new();
        for (row, modules) in self.dark.chunks(self.width).enumerate() {
            let mut column = 0;
            while column < self.width {
                if !modules[column] {
                    column += 1;
                    continue;
                }
                let start = column;
                while column < self.width && modules[column] {
                    column += 1;
                }
                runs.push((row + QUIET, start + QUIET, column - start));
            }
        }
        runs
    }
}

/// `qr` drawn `size` wide and tall.
pub fn view(qr: Rc<Qr>, size: Rems) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint(&qr, bounds, window),
    )
    .size(size)
    .flex_none()
}

fn paint(qr: &Qr, bounds: Bounds<Pixels>, window: &mut Window) {
    // The one place the app paints fixed colors instead of the theme's: a
    // phone's camera reads a QR as black modules on white, in every theme.
    let (light, dark) = (gpui_kit::white(), gpui_kit::black());
    let scale = window.scale_factor();
    let side = bounds.size.width.as_f32().min(bounds.size.height.as_f32());
    let modules = qr.side() as f32;
    // Whole device pixels per module keep the edges sharp.
    let module = ((side * scale / modules).floor() / scale).max(1. / scale);
    let drawn = module * modules;
    let snap = |v: f32| (v * scale).round() / scale;
    let left = snap(bounds.origin.x.as_f32() + (bounds.size.width.as_f32() - drawn) / 2.);
    let top = snap(bounds.origin.y.as_f32() + (bounds.size.height.as_f32() - drawn) / 2.);
    window.paint_quad(fill(
        Bounds::new(point(px(left), px(top)), size(px(drawn), px(drawn))),
        light,
    ));
    for (row, column, length) in qr.runs() {
        window.paint_quad(fill(
            Bounds::new(
                point(
                    px(left + column as f32 * module),
                    px(top + row as f32 * module),
                ),
                size(px(length as f32 * module), px(module)),
            ),
            dark,
        ));
    }
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use super::{QUIET, Qr};

    #[test]
    fn the_symbol_sits_inside_a_quiet_zone() {
        let link = "gentle-shell://pair?v=1&host=studio.local&port=47470\
                    &code=AAAAAAAAAAAAAAAAAAAAAA&fp=SHA256:\
                    BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let qr = Qr::new(link).expect("a pairing link fits a QR code");
        assert_eq!(qr.side(), qr.width + 8);
        let runs = qr.runs();
        assert!(!runs.is_empty());
        for (row, column, length) in &runs {
            assert!((QUIET..QUIET + qr.width).contains(row), "row {row}");
            assert!(*column >= QUIET, "column {column}");
            assert!(column + length <= QUIET + qr.width, "run past the symbol");
        }
        // The top-left finder pattern starts right inside the quiet zone:
        // a run of seven dark modules on its first row.
        assert!(runs.contains(&(QUIET, QUIET, 7)));
    }
}
