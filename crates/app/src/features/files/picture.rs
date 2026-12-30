//! The picture the viewer shows for an image file's bytes, and what it
//! refuses to show.

use std::sync::{Arc, LazyLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use gpui_kit::{Image, ImageFormat};
use regex::Regex;

use super::ImageKind;
use crate::features::session::attachments::{sniff, to_png};

/// How many data SVGs deep their references are still checked.
const NESTED: usize = 4;

/// An attribute `href` or `xlink:href` with its quoted value.
static HREF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("a valid pattern")
});

/// Why an image file's bytes aren't shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Refused {
    /// No image, or one that doesn't decode.
    NotAnImage,
    /// An SVG that refers to files on this computer.
    ReadsFiles,
}

/// The bytes of an image file of its name's `kind` as GPUI shows them. SVG is
/// taken as it is, by its name alone, unless it refers to files here
/// ([`svg_reads_here`]); a format GPUI takes is kept; BMP, TIFF and ICO become
/// PNG, as an attachment's BMP and TIFF do.
pub(crate) fn decode(bytes: Vec<u8>, kind: ImageKind) -> Result<Arc<Image>, Refused> {
    let (format, bytes) = match kind {
        ImageKind::Svg => {
            if svg_reads_here(&bytes) {
                return Err(Refused::ReadsFiles);
            }
            (ImageFormat::Svg, bytes)
        }
        ImageKind::Raster | ImageKind::Ico => {
            let bytes = match sniff(&bytes) {
                Some(_) => bytes,
                None => to_png(&bytes).unwrap_or(bytes),
            };
            let format = sniff(&bytes).ok_or(Refused::NotAnImage)?;
            (format, bytes)
        }
    };
    Ok(Arc::new(Image::from_bytes(format, bytes)))
}

/// Whether GPUI, rendering `svg`, would read a file on this computer. Its
/// renderer follows every image reference: only a fragment, inline data or a
/// web address (never fetched) reads nothing here. An SVG inside the SVG
/// counts too, as deep as [`NESTED`]; one it can't look into does.
pub(crate) fn svg_reads_here(svg: &[u8]) -> bool {
    reads_here(&String::from_utf8_lossy(svg), NESTED)
}

fn reads_here(svg: &str, nested: usize) -> bool {
    for captures in HREF.captures_iter(svg) {
        let value = captures
            .get(1)
            .or_else(|| captures.get(2))
            .map(|value| value.as_str().trim())
            .unwrap_or_default();
        let Some(rest) = value.strip_prefix("data:image/svg+xml") else {
            if reads_nothing(value) {
                continue;
            }
            return true;
        };
        // A data SVG: look inside it. Only base64 is unwrapped; any other
        // encoding could hide a reference from this look.
        let Some(encoded) = rest.strip_prefix(";base64,") else {
            return true;
        };
        let Ok(inner) = BASE64.decode(encoded.trim()) else {
            return true;
        };
        if nested <= 1 || reads_here(&String::from_utf8_lossy(&inner), nested - 1) {
            return true;
        }
    }
    false
}

/// Whether a reference reads no file here: it stays in the document, is
/// inline, or names a web page. Anything else is a path, possibly written
/// with XML entities.
fn reads_nothing(value: &str) -> bool {
    (["#", "data:", "http://", "https://"])
        .iter()
        .any(|start| value.starts_with(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wrapper around `inner`, an SVG document.
    fn svg(inner: &str) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'>{inner}</svg>"
        )
    }

    #[test]
    fn a_reference_to_a_file_here_is_found_however_it_is_written() {
        let hidden = svg("<image href='/etc/hosts'/>");
        let nested = svg(&format!(
            "<image href='data:image/svg+xml;base64,{}'/>",
            BASE64.encode(hidden.as_bytes())
        ));
        for name in [
            "logo.png",
            "../secrets.png",
            "file:///etc/hosts",
            "/dev/zero",
            "\\\\host\\share\\x.png",
            "//host/share/x.png",
            "&#x2F;etc&#x2F;hosts",
            "DATA:IMAGE/SVG+XML,<svg xmlns='http://www.w3.org/2000/svg'/>",
        ] {
            assert!(
                svg_reads_here(svg(&format!("<image href='{name}'/>")).as_bytes()),
                "{name}"
            );
        }
        assert!(svg_reads_here(
            svg("<image xlink:href = 'a.png'/>").as_bytes()
        ));
        assert!(svg_reads_here(svg("<image HREF=\"a.png\"/>").as_bytes()));
        assert!(svg_reads_here(nested.as_bytes()));
    }

    #[test]
    fn references_that_read_nothing_here_pass() {
        for name in [
            "#a",
            "data:image/png;base64,AAAA",
            "https://example.com/a.png",
            "http://example.com",
        ] {
            assert!(
                !svg_reads_here(svg(&format!("<image href='{name}'/>")).as_bytes()),
                "{name}"
            );
        }
        assert!(!svg_reads_here(
            svg("<use href='#a'/><a href='https://example.com/'><text>x</text></a>").as_bytes()
        ));
        let clean = svg("<path d='M0 0'/>");
        let nested = svg(&format!(
            "<image href='data:image/svg+xml;base64,{BASE64}'/>",
            BASE64 = BASE64.encode(clean.as_bytes())
        ));
        assert!(!svg_reads_here(nested.as_bytes()));
    }

    #[test]
    fn a_nested_svg_past_the_limit_is_not_shown() {
        let mut document = svg("<path d='M0 0'/>");
        for _ in 0..NESTED {
            document = svg(&format!(
                "<image href='data:image/svg+xml;base64,{}'/>",
                BASE64.encode(document.as_bytes())
            ));
        }
        assert!(svg_reads_here(document.as_bytes()));
    }
}
