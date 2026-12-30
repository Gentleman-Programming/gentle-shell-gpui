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
    /// A picture that decodes to more pixels than [`STILL_PIXELS`], or an
    /// animation whose frames add up to more than [`ANIMATED_PIXELS`].
    TooLarge,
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
            bound(&bytes, format)?;
            (format, bytes)
        }
    };
    Ok(Arc::new(Image::from_bytes(format, bytes)))
}

/// The most pixels one still picture decodes to: 64 megapixels, 256 MiB
/// as RGBA.
const STILL_PIXELS: u64 = 64 * 1024 * 1024;
/// The most pixels an animation's frames add up to: 128 megapixels. GPUI
/// keeps every frame it decodes.
const ANIMATED_PIXELS: u64 = 128 * 1024 * 1024;

/// `Refused::NotAnImage`, whatever went wrong reading it.
fn not_an_image<E>(_: E) -> Refused {
    Refused::NotAnImage
}

/// Whether `bytes` in `format` are a picture this shows: one that decodes,
/// within the pixel budgets. The size is read from the header first, so a
/// big one is refused before a pixel is decoded. Call it off the UI thread.
fn bound(bytes: &[u8], format: ImageFormat) -> Result<(), Refused> {
    use image::ImageDecoder;

    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(not_an_image)?;
    let decoder = reader.into_decoder().map_err(not_an_image)?;
    let (width, height) = decoder.dimensions();
    let canvas = u64::from(width) * u64::from(height);
    if too_many_pixels(canvas, 1) {
        return Err(Refused::TooLarge);
    }
    if format == ImageFormat::Gif {
        // Frames are decoded one at a time to count them; the count stops at
        // the first frame past the budget.
        use image::AnimationDecoder as _;
        let animation = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes))
            .map_err(not_an_image)?;
        for (frames, frame) in animation.into_frames().enumerate() {
            frame.map_err(not_an_image)?;
            if too_many_pixels(canvas, frames as u64 + 1) {
                return Err(Refused::TooLarge);
            }
        }
    } else {
        image::load_from_memory(bytes).map_err(not_an_image)?;
    }
    Ok(())
}

/// Whether a `canvas`-pixel picture, or an animation of `frames` of them,
/// decodes past its budget.
fn too_many_pixels(canvas: u64, frames: u64) -> bool {
    canvas * frames
        > if frames > 1 {
            ANIMATED_PIXELS
        } else {
            STILL_PIXELS
        }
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

    /// A 2×2 picture in `format`, as the `image` crate writes it.
    fn picture(format: image::ImageFormat) -> Vec<u8> {
        use std::io::Cursor;

        let pixel = image::RgbaImage::from_pixel(2, 2, image::Rgba([90, 160, 220, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixel)
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    /// A JPEG whose header says `width` × `height`; its pixels aren't read,
    /// since the size alone refuses it.
    fn jpeg_saying(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = picture(image::ImageFormat::Jpeg);
        let at = bytes
            .windows(2)
            .position(|pair| pair == [0xFF, 0xC0])
            .expect("a baseline JPEG");
        bytes[at + 5..at + 7].copy_from_slice(&height.to_be_bytes());
        bytes[at + 7..at + 9].copy_from_slice(&width.to_be_bytes());
        bytes
    }

    /// A GIF of `frames` 2×2 frames.
    fn animated(frames: usize) -> Vec<u8> {
        use image::{Frame, codecs::gif::GifEncoder};
        use std::io::Cursor;

        let mut bytes = Cursor::new(Vec::new());
        let mut encoder = GifEncoder::new(&mut bytes);
        for _ in 0..frames {
            encoder
                .encode_frame(Frame::new(image::RgbaImage::from_pixel(
                    2,
                    2,
                    image::Rgba([1, 2, 3, 255]),
                )))
                .unwrap();
        }
        drop(encoder);
        bytes.into_inner()
    }

    #[test]
    fn a_small_picture_decodes_whatever_its_format() {
        for written in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::WebP,
            image::ImageFormat::Bmp,
            image::ImageFormat::Tiff,
            image::ImageFormat::Ico,
        ] {
            assert!(
                decode(picture(written), ImageKind::Raster).is_ok(),
                "{written:?}"
            );
        }
        let shown = decode(animated(3), ImageKind::Raster).expect("a small animation");
        assert_eq!(shown.format, ImageFormat::Gif);
    }

    #[test]
    fn bytes_that_only_look_like_an_image_are_not_one() {
        for (head, kind) in [
            (&b"\x89PNG\r\n\x1a\n"[..], ImageKind::Raster),
            (&b"GIF89a"[..], ImageKind::Raster),
            (&b"\xFF\xD8\xFF"[..], ImageKind::Raster),
        ] {
            assert_eq!(decode(head.to_vec(), kind), Err(Refused::NotAnImage));
        }
        // The header is a picture's but nothing follows it.
        let mut cut = picture(image::ImageFormat::Png);
        cut.truncate(40);
        assert_eq!(decode(cut, ImageKind::Raster), Err(Refused::NotAnImage));
    }

    #[test]
    fn a_picture_too_big_to_decode_is_refused_before_it_decodes() {
        assert_eq!(
            decode(jpeg_saying(20_000, 4_000), ImageKind::Raster),
            Err(Refused::TooLarge)
        );
        // A real GIF whose header says an 8224 × 8224 canvas.
        let mut gif = animated(1);
        gif[6..10].copy_from_slice(&[0x20, 0x20, 0x20, 0x20]);
        assert_eq!(decode(gif, ImageKind::Raster), Err(Refused::TooLarge));
        assert!(!too_many_pixels(1920 * 1080, 60));
        assert!(too_many_pixels(8192 * 8192, 32));
        assert!(too_many_pixels(4096 * 4096, 9));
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
