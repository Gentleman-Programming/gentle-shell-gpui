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
/// The first bytes of a gzip stream, which GPUI decompresses before parsing.
const GZIP: &[u8] = &[0x1f, 0x8b];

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
/// taken as it is, by its name alone, unless it refers to files here or holds
/// a picture past the budget ([`find_in_svg`]); a format GPUI takes is kept;
/// BMP, TIFF and ICO become PNG, as an attachment's BMP and TIFF do.
pub(crate) fn decode(bytes: Vec<u8>, kind: ImageKind) -> Result<Arc<Image>, Refused> {
    let (format, bytes) = match kind {
        ImageKind::Svg => match find_in_svg(&bytes, NESTED) {
            Found::Nothing => (ImageFormat::Svg, bytes),
            Found::TooLarge => return Err(Refused::TooLarge),
            // Compressed: not the text its name says, and its references can't
            // be checked in these bytes.
            Found::ReadsFiles if bytes.starts_with(GZIP) => return Err(Refused::NotAnImage),
            Found::ReadsFiles => return Err(Refused::ReadsFiles),
        },
        ImageKind::Raster | ImageKind::Ico => {
            let bytes = match sniff(&bytes) {
                Some(_) => bytes,
                None => {
                    header_within_budget(&bytes)?;
                    to_png(&bytes).unwrap_or(bytes)
                }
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
    header_within_budget(bytes)?;
    let canvas = canvas_of(bytes).unwrap_or_default();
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

/// The size `bytes`' header declares, as a count of pixels; `None` for
/// bytes no picture's header starts.
fn canvas_of(bytes: &[u8]) -> Option<u64> {
    use image::ImageDecoder;

    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    Some(u64::from(width) * u64::from(height))
}

/// Whether the picture `bytes`' header declares is within [`STILL_PIXELS`],
/// read without decoding: the check to make before any expensive work on
/// it. Bytes no picture's header starts pass here; what reads them later
/// says they're no picture.
fn header_within_budget(bytes: &[u8]) -> Result<(), Refused> {
    match canvas_of(bytes) {
        Some(canvas) if too_many_pixels(canvas, 1) => Err(Refused::TooLarge),
        _ => Ok(()),
    }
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

/// What looking inside an SVG finds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Found {
    /// Nothing that reads a file here or decodes past the budget.
    Nothing,
    /// A reference to a file on this computer.
    ReadsFiles,
    /// A picture past [`STILL_PIXELS`].
    TooLarge,
}

/// What GPUI, rendering `svg`, would do that isn't allowed. Its renderer
/// follows every image reference, so only a fragment, inline data or a web
/// address (never fetched) reads nothing here. It decodes an embedded
/// picture at its full size, so each gets the raster budget. An SVG inside
/// the SVG counts too, as deep as [`NESTED`]; one this can't look into does.
fn find_in_svg(svg: &[u8], nested: usize) -> Found {
    if svg.starts_with(GZIP) {
        // GPUI decompresses it before parsing: its references can't be
        // checked in these bytes.
        return Found::ReadsFiles;
    }
    let text = String::from_utf8_lossy(svg);
    for captures in HREF.captures_iter(&text) {
        let value = captures
            .get(1)
            .or_else(|| captures.get(2))
            .map(|value| value.as_str().trim())
            .unwrap_or_default();
        let verdict = match value.strip_prefix("data:") {
            Some(data) => embedded(data, nested),
            None if reads_nothing(value) => Found::Nothing,
            None => Found::ReadsFiles,
        };
        if verdict != Found::Nothing {
            return verdict;
        }
    }
    Found::Nothing
}

/// What an inline `data:` image does: an SVG inside is looked into (only
/// base64 is unwrapped; any other encoding could hide a reference), a
/// picture gets the raster budget. A broken one renders as nothing, which
/// is no reason to hide the SVG around it.
fn embedded(data: &str, nested: usize) -> Found {
    let Some((kind, encoded)) = data.split_once(',') else {
        return Found::ReadsFiles;
    };
    let Some(kind) = kind.strip_suffix(";base64") else {
        return Found::ReadsFiles;
    };
    let Ok(bytes) = BASE64.decode(encoded.trim()) else {
        return Found::ReadsFiles;
    };
    let Some(subtype) = kind.strip_prefix("image/") else {
        return Found::Nothing;
    };
    if subtype == "svg+xml" {
        if nested <= 1 {
            return Found::ReadsFiles;
        }
        return find_in_svg(&bytes, nested - 1);
    }
    let Some(format) = ["png", "jpeg", "gif", "webp"]
        .iter()
        .find(|name| **name == subtype)
        .map(|name| match *name {
            "png" => ImageFormat::Png,
            "jpeg" => ImageFormat::Jpeg,
            "gif" => ImageFormat::Gif,
            _ => ImageFormat::Webp,
        })
    else {
        return Found::Nothing;
    };
    match bound(&bytes, format) {
        Err(Refused::TooLarge) => Found::TooLarge,
        _ => Found::Nothing,
    }
}

/// Whether GPUI, rendering `svg`, would read a file on this computer
/// ([`Found::ReadsFiles`]).
#[cfg(test)]
pub(crate) fn svg_reads_here(svg: &[u8]) -> bool {
    find_in_svg(svg, NESTED) == Found::ReadsFiles
}

/// Whether a reference reads no file here: it stays in the document, is
/// inline, or names a web page. Anything else is a path, possibly written
/// with XML entities.
fn reads_nothing(value: &str) -> bool {
    (["#", "http://", "https://"])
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

    /// A gzip stream's first bytes: what a tool writes before an SVG's text.
    fn gzipped(rest: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x1f, 0x8b, 0x08, 0];
        bytes.extend_from_slice(rest);
        bytes
    }

    /// An SVG with `bytes` embedded as a `mime` picture.
    fn embedding(mime: &str, bytes: &[u8]) -> Vec<u8> {
        svg(&format!(
            "<image href='data:image/{mime};base64,{}'/>",
            BASE64.encode(bytes)
        ))
        .into_bytes()
    }

    /// GPUI decompresses a gzip SVG before parsing it, so its references
    /// can't be checked in the file's bytes: it isn't shown, at any depth.
    #[test]
    fn a_gzip_svg_is_not_shown() {
        let gzip = gzipped(svg("<image href='/dev/zero'/>").as_bytes());
        assert_eq!(
            decode(gzip.clone(), ImageKind::Svg),
            Err(Refused::NotAnImage)
        );
        let nested = svg(&format!(
            "<image href='data:image/svg+xml;base64,{}'/>",
            BASE64.encode(&gzip)
        ));
        assert!(
            svg_reads_here(nested.as_bytes()),
            "not looked inside either"
        );
    }

    /// A picture inside an SVG is decoded by GPUI at its full size, so it
    /// gets the same pixel budget as a picture on its own.
    #[test]
    fn a_raster_inside_an_svg_is_within_the_pixel_budget() {
        assert_eq!(
            decode(
                embedding("jpeg", &jpeg_saying(20_000, 4_000)),
                ImageKind::Svg
            ),
            Err(Refused::TooLarge)
        );
        let small = embedding("png", &picture(image::ImageFormat::Png));
        assert!(decode(small, ImageKind::Svg).is_ok());
        // A broken embedded picture renders as nothing; that's no reason to
        // hide the whole SVG.
        let broken = embedding("png", b"\x89PNG\r\n\x1a\n");
        assert!(decode(broken, ImageKind::Svg).is_ok());
    }

    /// A BMP whose header says `width` × `height`; its pixels aren't read,
    /// since the size alone refuses it.
    fn bmp_saying(width: i32, height: i32) -> Vec<u8> {
        let mut bytes = picture(image::ImageFormat::Bmp);
        bytes[18..22].copy_from_slice(&width.to_le_bytes());
        bytes[22..26].copy_from_slice(&height.to_le_bytes());
        bytes
    }

    /// BMP, TIFF and ICO become PNG first. A big one is refused by its own
    /// header, before that conversion decodes it.
    #[test]
    fn a_picture_too_big_is_refused_before_it_is_converted() {
        assert_eq!(
            decode(bmp_saying(20_000, 4_000), ImageKind::Raster),
            Err(Refused::TooLarge)
        );
        assert!(decode(bmp_saying(2, 2), ImageKind::Raster).is_ok());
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
