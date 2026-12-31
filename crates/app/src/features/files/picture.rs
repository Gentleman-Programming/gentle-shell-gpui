//! The picture the viewer shows for an image file's bytes, and what it
//! refuses to show.

use std::sync::{Arc, Mutex};

use gpui_kit::{Image, ImageFormat};
use resvg::usvg::ImageKind as Embedded;
use resvg::usvg::{ImageHrefResolver, Options, Tree};

use super::ImageKind;
use crate::features::session::attachments::{sniff, to_png};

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
/// taken as it is, by its name alone, unless it doesn't parse, refers to
/// files here or holds a picture past the budget ([`check_svg`]); a format
/// GPUI takes is kept; BMP, TIFF and ICO become PNG, as an attachment's BMP
/// and TIFF do. Call it off the UI thread.
pub(crate) fn decode(bytes: Vec<u8>, kind: ImageKind) -> Result<Arc<Image>, Refused> {
    let (format, bytes) = match kind {
        ImageKind::Svg => {
            check_svg(&bytes)?;
            (ImageFormat::Svg, bytes)
        }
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

/// What GPUI, rendering `svg`, would do that isn't allowed, found by parsing
/// it with usvg, as GPUI does. Its renderer follows every image reference,
/// so one to a file here refuses the SVG; a fragment, inline data or a web
/// address (never fetched) reads nothing. It decodes an embedded picture at
/// its full size, so each gets the raster budget, the way usvg classifies
/// it; one that doesn't decode renders as nothing, which is no reason to
/// hide the SVG around it. An SVG inside the SVG is checked the same way,
/// its file references refused too, although usvg itself ignores them.
fn check_svg(svg: &[u8]) -> Result<(), Refused> {
    let found = Mutex::new(None);
    parse_svg(svg, &found).map_err(not_an_image)?;
    match found.into_inner().unwrap() {
        Some(refused) => Err(refused),
        None => Ok(()),
    }
}

/// Parses `svg` with resolvers that read nothing and note what they're
/// asked for in `found`; `Err` when it doesn't parse. The tree isn't kept:
/// GPUI renders the original bytes.
fn parse_svg(svg: &[u8], found: &Mutex<Option<Refused>>) -> Result<(), resvg::usvg::Error> {
    use Embedded::{GIF, JPEG, PNG, WEBP};

    let classify = ImageHrefResolver::default_data_resolver();
    let options = Options {
        image_href_resolver: ImageHrefResolver {
            // The renderer looks any other string up as a path, relative to
            // where it runs; here nothing is read.
            resolve_string: Box::new(move |href, _| {
                if !reads_nothing(href) {
                    note(found, Refused::ReadsFiles);
                }
                None
            }),
            resolve_data: Box::new(move |mime, data, options| {
                let bytes = Arc::clone(&data);
                let kind = classify(mime, data, options);
                match &kind {
                    Some(JPEG(bytes)) => note_budget(found, bytes, ImageFormat::Jpeg),
                    Some(PNG(bytes)) => note_budget(found, bytes, ImageFormat::Png),
                    Some(GIF(bytes)) => note_budget(found, bytes, ImageFormat::Gif),
                    Some(WEBP(bytes)) => note_budget(found, bytes, ImageFormat::Webp),
                    // Checked here too: usvg's own parse of it ignores file
                    // references. One that doesn't parse renders as nothing.
                    Some(Embedded::SVG(_)) => {
                        parse_svg(&bytes, found).ok();
                    }
                    None => {}
                };
                kind
            }),
        },
        ..Options::default()
    };
    Tree::from_data(svg, &options).map(|_| ())
}

/// Notes a picture past the budget ([`Refused::TooLarge`]).
fn note_budget(found: &Mutex<Option<Refused>>, bytes: &[u8], format: ImageFormat) {
    if bound(bytes, format) == Err(Refused::TooLarge) {
        note(found, Refused::TooLarge);
    }
}

/// Notes what was found, a file reference over a picture past the budget.
fn note(found: &Mutex<Option<Refused>>, refused: Refused) {
    let mut found = found.lock().unwrap();
    if refused == Refused::ReadsFiles || found.is_none() {
        *found = Some(refused);
    }
}

/// Whether a reference reads no file here: it stays in the document, or
/// names a web page. Anything else is a path to the renderer.
fn reads_nothing(href: &str) -> bool {
    ["#", "http://", "https://"]
        .iter()
        .any(|start| href.starts_with(start))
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

/// Base64, for the pictures the tests embed.
#[cfg(test)]
use base64::Engine as _;
#[cfg(test)]
use base64::engine::general_purpose::STANDARD as BASE64;

#[cfg(test)]
mod tests {
    use super::*;

    /// A wrapper around `inner`, an SVG document.
    fn svg(inner: &str) -> String {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'>{inner}</svg>"
        )
    }

    /// The SVG `svg` as the viewer shows it, or why it doesn't.
    fn shown(svg: &[u8]) -> Result<Arc<Image>, Refused> {
        decode(svg.to_vec(), ImageKind::Svg)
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
    fn a_reference_to_a_file_here_is_found_however_it_is_written() {
        for name in [
            "logo.png",
            "../secrets.png",
            "file:///etc/hosts",
            "/dev/zero",
            "\\\\host\\share\\x.png",
            "//host/share/x.png",
            "&#x2F;etc&#x2F;hosts",
        ] {
            assert_eq!(
                shown(svg(&format!("<image href='{name}'/>")).as_bytes()),
                Err(Refused::ReadsFiles),
                "{name}"
            );
        }
        assert_eq!(
            shown(svg("<image xlink:href = 'a.png'/>").as_bytes()),
            Err(Refused::ReadsFiles)
        );
        // XML is case-sensitive: `HREF` is no reference, to the renderer too.
        assert!(shown(svg("<image HREF=\"a.png\"/>").as_bytes()).is_ok());
    }

    /// A decoy that only looks like a reference must not hide the one after
    /// it: the parser finds references, where a pattern over the text can
    /// pair the decoy's quote with a later one.
    #[test]
    fn a_decoy_reference_does_not_hide_a_real_one() {
        for decoy in [r##"<text>href="#</text>"##, r##"<!-- href="# -->"##] {
            let document = svg(&format!(
                r#"{decoy}<image href='/dev/zero'/><tspan font-size="12"/>"#
            ));
            assert_eq!(
                shown(document.as_bytes()),
                Err(Refused::ReadsFiles),
                "{decoy}"
            );
        }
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
                shown(svg(&format!("<image href='{name}'/>")).as_bytes()).is_ok(),
                "{name}"
            );
        }
        // Not base64: percent-encoded.
        assert!(shown(
            svg(
                r#"<image href="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'/%3E"/>"#
            )
            .as_bytes()
        )
        .is_ok());
        assert!(
            shown(
                svg("<use href='#a'/><a href='https://example.com/'><text>x</text></a>").as_bytes()
            )
            .is_ok()
        );
        let clean = svg("<path d='M0 0'/>");
        let nested = svg(&format!(
            "<image href='data:image/svg+xml;base64,{}'/>",
            BASE64.encode(clean.as_bytes())
        ));
        assert!(shown(nested.as_bytes()).is_ok());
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

    /// `text`, gzipped as a tool writes an `.svgz`.
    fn gzipped(text: &str) -> Vec<u8> {
        use std::io::Write;

        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    /// An SVG with `bytes` embedded as a picture of the media `mime`.
    fn embedding(mime: &str, bytes: &[u8]) -> Vec<u8> {
        embedding_encoded(mime, &BASE64.encode(bytes))
    }

    /// An SVG with `encoded`, the base64 of a picture, embedded as a
    /// picture of the media `kind`.
    fn embedding_encoded(kind: &str, encoded: &str) -> Vec<u8> {
        svg(&format!("<image href='data:{kind};base64,{encoded}'/>")).into_bytes()
    }

    /// A gzip SVG is decompressed and checked like any other, nested too:
    /// one that refers to a file here isn't shown.
    #[test]
    fn a_gzip_svg_is_checked_like_any_other() {
        assert_eq!(
            shown(&gzipped(&svg("<image href='/dev/zero'/>"))),
            Err(Refused::ReadsFiles)
        );
        assert!(shown(&gzipped(&svg("<path d='M0 0'/>"))).is_ok());
        assert_eq!(
            shown(&embedding(
                "svg+xml",
                &gzipped(&svg("<image href='/dev/zero'/>"))
            )),
            Err(Refused::ReadsFiles)
        );
    }

    /// A picture inside an SVG is decoded by GPUI at its full size, so it
    /// gets the same pixel budget as a picture on its own.
    #[test]
    fn a_raster_inside_an_svg_is_within_the_pixel_budget() {
        assert_eq!(
            shown(&embedding("jpeg", &jpeg_saying(20_000, 4_000))),
            Err(Refused::TooLarge)
        );
        let small = embedding("png", &picture(image::ImageFormat::Png));
        assert!(shown(&small).is_ok());
        // A broken embedded picture renders as nothing; that's no reason to
        // hide the whole SVG.
        let broken = embedding("png", b"\x89PNG\r\n\x1a\n");
        assert!(shown(&broken).is_ok());
    }

    /// The parser classifies an embedded picture itself, by the media type
    /// it's given (parameters dropped) and by the bytes when it's `text`;
    /// each way of naming it gets the same checks.
    #[test]
    fn an_embedded_picture_is_checked_whatever_its_media_type() {
        let big = jpeg_saying(20_000, 4_000);
        assert_eq!(shown(&embedding("jpg", &big)), Err(Refused::TooLarge));
        assert_eq!(
            shown(&embedding("text/plain", &big)),
            Err(Refused::TooLarge)
        );
        let nested = embedding("jpeg", &big);
        assert_eq!(
            shown(&embedding("svg+xml;charset=utf-8", &nested)),
            Err(Refused::TooLarge)
        );
    }

    /// A payload is decoded as the renderer decodes it, not stricter: a line
    /// break or no padding doesn't turn a picture into a refusal.
    #[test]
    fn an_embedded_picture_is_decoded_as_the_renderer_decodes_it() {
        for written in [image::ImageFormat::Png, image::ImageFormat::WebP] {
            let encoded = BASE64.encode(picture(written));
            let (head, tail) = encoded.split_at(encoded.len() / 2);
            assert!(
                shown(&embedding_encoded("png", &format!("{head}\n{tail}"))).is_ok(),
                "{written:?} with a line break"
            );
        }
        let padded: Vec<String> = [image::ImageFormat::Png, image::ImageFormat::Jpeg]
            .iter()
            .map(|format| BASE64.encode(picture(*format)))
            .filter(|encoded| encoded.ends_with('='))
            .collect();
        assert!(!padded.is_empty(), "no format writes padding");
        for encoded in padded {
            assert!(
                shown(&embedding_encoded(
                    "text/plain",
                    encoded.trim_end_matches('=')
                ))
                .is_ok(),
                "{encoded}"
            );
        }
        let big = BASE64.encode(jpeg_saying(20_000, 4_000));
        let (head, tail) = big.split_at(big.len() / 2);
        assert_eq!(
            shown(&embedding_encoded("png", &format!("{head}\n{tail}"))),
            Err(Refused::TooLarge)
        );
    }

    /// Text is parsed without a font database: no glyph is found, nothing is
    /// refused.
    #[test]
    fn text_is_not_a_reason_to_refuse() {
        assert!(shown(svg("<text x='4' y='12' font-family='serif'>hi</text>").as_bytes()).is_ok());
    }

    /// An SVG inside the SVG doesn't get its file references past the
    /// check, at any depth, nor named as plain text.
    #[test]
    fn a_nested_svg_is_checked_too() {
        let mut document = svg("<image href='/dev/zero'/>");
        for _ in 0..5 {
            document = svg(&format!(
                "<image href='data:image/svg+xml;base64,{}'/>",
                BASE64.encode(document.as_bytes())
            ));
        }
        assert_eq!(shown(document.as_bytes()), Err(Refused::ReadsFiles));
        assert_eq!(
            shown(&embedding(
                "text/plain",
                svg("<image href='/dev/zero'/>").as_bytes()
            )),
            Err(Refused::ReadsFiles)
        );
    }
}
