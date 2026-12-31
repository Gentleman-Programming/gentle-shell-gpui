//! The picture the viewer shows for an image file's bytes, and what it
//! refuses to show.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flate2::read::GzDecoder;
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
    /// A picture that decodes to more pixels than [`STILL_PIXELS`], an
    /// animation whose frames add up to more than [`ANIMATED_PIXELS`], or a
    /// gzipped SVG that inflates past [`INFLATED_SVG_BYTES`].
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
            bound_to(&bytes, format, ANIMATED_PIXELS)?;
            (format, bytes)
        }
    };
    Ok(Arc::new(Image::from_bytes(format, bytes)))
}

/// The most pixels one still picture decodes to: 64 megapixels, 256 MiB
/// as RGBA.
const STILL_PIXELS: u64 = 64 * 1024 * 1024;
/// The most pixels an animation's frames (a GIF's or an animated WebP's)
/// add up to: 128 megapixels. GPUI keeps every frame it decodes.
const ANIMATED_PIXELS: u64 = 128 * 1024 * 1024;
/// The most SVGs one inside another that are read. Each is inside its
/// parent's text, so a chain of them costs what its size says, and nothing
/// real goes this deep; past it the SVG is refused, not followed.
const NESTED: usize = 16;
/// The most bytes a gzipped SVG is inflated to before it is read: the size
/// up to which the viewer shows a file (`[gentle_core::preview::FILE]`'s
/// soft limit), so an SVG it shows gzipped inflates to no more than a
/// plain one it shows.
const INFLATED_SVG_BYTES: u64 = gentle_core::preview::FILE.soft;
// The SVGs `inspect_xml` has read inside another one; the tests count.
// Per thread: tests run in parallel, and each counts its own.
#[cfg(test)]
thread_local! {
    static NESTED_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    // The calls of `parse_svg`; the tests count.
    static PARSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    // The payloads handed to usvg's classifier; the tests count.
    static CLASSIFIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `Refused::NotAnImage`, whatever went wrong reading it.
fn not_an_image<E>(_: E) -> Refused {
    Refused::NotAnImage
}

/// What GPUI, rendering `svg`, would do that isn't allowed. Its renderer
/// follows every image reference, so one to a file here refuses the SVG; a
/// fragment, inline data or a web address (never fetched) reads nothing.
/// References are read off the XML itself, on `image` and `feImage` alone,
/// the elements that load what they refer to ([`inspect_xml`]): what the
/// layout keeps decides what usvg resolves, and a group of text alone,
/// having no size without a font, loses its filter and with it a
/// `feImage`'s reference. A gzipped SVG is inflated here, to no more than
/// [`INFLATED_SVG_BYTES`], before anything reads it. usvg then parses it, as
/// GPUI does, for what its parse is needed: each embedded picture, which
/// the renderer decodes at its full size and so gets the raster budget, the
/// way usvg classifies it; one that doesn't decode renders as nothing, which
/// is no reason to hide the SVG around it ([`parse_svg`]). A nested SVG
/// arrives there decoded, and is read the same way; and a refusal found
/// before the parse stops there: nothing reads a payload after it.
fn check_svg(svg: &[u8]) -> Result<(), Refused> {
    let found = Found::default();
    // A gzip SVG inflates here first, to no more than the cap, since usvg
    // would read it whole; the bytes shown stay as they are.
    let xml = if starts_gzip(svg) {
        inflate(svg, INFLATED_SVG_BYTES)?
    } else {
        svg.to_vec()
    };
    inspect_xml(&xml, &found);
    found.refused()?;
    parse_svg(svg, &found).map_err(not_an_image)?;
    found.refused()
}

/// What the checks found and where they are: a refusal, a file reference
/// over a picture past the budget; and how many SVGs are around the
/// payload being read, since usvg's parse of a nested one calls back into
/// [`parse_svg`]'s resolver while it runs.
#[derive(Default)]
struct Found {
    refused: Mutex<Option<Refused>>,
    depth: AtomicUsize,
}

impl Found {
    /// The refusal found, if any.
    fn refused(&self) -> Result<(), Refused> {
        match *self.refused.lock().unwrap() {
            Some(refused) => Err(refused),
            None => Ok(()),
        }
    }
}

/// Reads the references in the XML of `svg`, an SVG with `found.depth` SVGs
/// around it, into `found`: one to a file here is noted. A data URL is left
/// to usvg: it hands the payload, decoded, to [`parse_svg`]'s resolver, which
/// reads it here a level down, so nothing is decoded twice.
fn inspect_xml(svg: &[u8], found: &Found) -> Option<()> {
    use resvg::usvg::roxmltree::{Document, ParsingOptions};

    // As usvg parses it: a document with a DTD in it is an SVG.
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = Document::parse_with_options(std::str::from_utf8(svg).ok()?, options).ok()?;
    let depth = found.depth.load(Ordering::Relaxed);
    // Data that isn't an SVG is a picture's, for usvg to classify.
    if document.root_element().tag_name().name() != "svg" {
        return Some(());
    }
    #[cfg(test)]
    if depth > 0 {
        NESTED_READ.with(|read| read.set(read.get() + 1));
    }
    if depth >= NESTED {
        note(found, Refused::ReadsFiles);
        return Some(());
    }
    for node in document.descendants() {
        // A hyperlink is drawn as a group: nothing loads it.
        if !matches!(node.tag_name().name(), "image" | "feImage") {
            continue;
        }
        if reference_of(node).is_some_and(|href| !reads_nothing(href)) {
            note(found, Refused::ReadsFiles);
        }
    }
    Some(())
}

/// The reference `node` loads: its `href` with no namespace, or else its
/// xlink one, whatever comes first in the document; any other namespace is
/// no reference, to the renderer too. This is how usvg picks it.
fn reference_of<'a>(node: resvg::usvg::roxmltree::Node<'a, '_>) -> Option<&'a str> {
    const XLINK: &str = "http://www.w3.org/1999/xlink";

    let href = node
        .attributes()
        .find(|a| a.name() == "href" && a.namespace().is_none());
    let href = href.or_else(|| {
        node.attributes()
            .find(|a| a.name() == "href" && a.namespace() == Some(XLINK))
    })?;
    Some(href.value())
}

/// Parses `svg` with resolvers that read nothing and note what they're
/// asked for in `found`; `Err` when it doesn't parse. The tree isn't kept:
/// GPUI renders the original bytes.
fn parse_svg(svg: &[u8], found: &Found) -> Result<(), resvg::usvg::Error> {
    use Embedded::{GIF, JPEG, PNG, WEBP};

    #[cfg(test)]
    PARSED.with(|parsed| parsed.set(parsed.get() + 1));
    let classify = ImageHrefResolver::default_data_resolver();
    let options = Options {
        image_href_resolver: ImageHrefResolver {
            // The renderer looks any other string up as a path, relative to
            // where it runs; here nothing is read. A nested SVG's aren't
            // resolved as strings at all: its references were read by
            // [`inspect_xml`], a level down.
            resolve_string: Box::new(move |href, _| {
                if !reads_nothing(href) {
                    note(found, Refused::ReadsFiles);
                }
                None
            }),
            resolve_data: Box::new(move |mime, data: Arc<Vec<u8>>, options| {
                // One more SVG around what's read now, for as long as usvg
                // is inside this payload.
                found.depth.fetch_add(1, Ordering::Relaxed);
                inspect_payload(mime, &data, found);
                // A refused payload stops here: usvg's classifier would
                // inflate a gzip whole, with no cap.
                if found.refused().is_err() {
                    found.depth.fetch_sub(1, Ordering::Relaxed);
                    return None;
                }
                #[cfg(test)]
                CLASSIFIED.with(|count| count.set(count.get() + 1));
                let kind = classify(mime, data, options);
                found.depth.fetch_sub(1, Ordering::Relaxed);
                match &kind {
                    Some(JPEG(bytes)) => note_budget(found, bytes, ImageFormat::Jpeg),
                    Some(PNG(bytes)) => note_budget(found, bytes, ImageFormat::Png),
                    Some(GIF(bytes)) => note_budget(found, bytes, ImageFormat::Gif),
                    Some(WEBP(bytes)) => note_budget(found, bytes, ImageFormat::Webp),
                    // A nested SVG was read by [`inspect_payload`]; one that
                    // isn't an SVG or a picture shows nothing of.
                    Some(Embedded::SVG(_)) | None => {}
                };
                kind
            }),
        },
        ..Options::default()
    };
    Tree::from_data(svg, &options).map(|_| ())
}

/// Reads the payload of a data URL usvg hands over decoded, `mime` its
/// media type, an SVG with `found.depth` SVGs around it: read before usvg
/// classifies it, which would inflate a gzipped one whole. Gzipped, it's
/// inflated under [`INFLATED_SVG_BYTES`] and read; one past the cap is too
/// large, and one that doesn't inflate is a picture that renders as
/// nothing. Else it's read when usvg would take it for an SVG ([`may_be_svg`]).
fn inspect_payload(mime: &str, data: &[u8], found: &Found) {
    if starts_gzip(data) {
        match inflate(data, INFLATED_SVG_BYTES) {
            Ok(xml) => {
                inspect_xml(&xml, found);
            }
            Err(Refused::TooLarge) => note(found, Refused::TooLarge),
            Err(_) => {}
        }
    } else if may_be_svg(mime) {
        inspect_xml(data, found);
    }
}

/// Whether usvg's resolver takes data named `mime` for an SVG: named as
/// one, or as text (a media type it can't read is `text/plain` to it).
/// Anything else it classifies as a picture, or shows nothing of.
fn may_be_svg(mime: &str) -> bool {
    mime.eq_ignore_ascii_case("image/svg+xml") || mime.eq_ignore_ascii_case("text/plain")
}

/// Whether `bytes` are gzip, the way an `.svgz` is written.
fn starts_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1f, 0x8b])
}

/// What the gzip `bytes` inflate to, read no further than `cap` bytes: a
/// byte more is [`Refused::TooLarge`], so a bomb costs the cap to refuse
/// and never its size; a stream that doesn't inflate is
/// [`Refused::NotAnImage`].
fn inflate(bytes: &[u8], cap: u64) -> Result<Vec<u8>, Refused> {
    use std::io::Read;

    let mut inflated = Vec::new();
    GzDecoder::new(bytes)
        .take(cap.saturating_add(1))
        .read_to_end(&mut inflated)
        .map_err(not_an_image)?;
    match inflated.len() as u64 > cap {
        true => Err(Refused::TooLarge),
        false => Ok(inflated),
    }
}

/// Notes a picture past the budget ([`Refused::TooLarge`]).
fn note_budget(found: &Found, bytes: &[u8], format: ImageFormat) {
    if bound_to(bytes, format, ANIMATED_PIXELS) == Err(Refused::TooLarge) {
        note(found, Refused::TooLarge);
    }
}

/// Notes what was found, a file reference over a picture past the budget.
fn note(found: &Found, refused: Refused) {
    let mut found = found.refused.lock().unwrap();
    if refused == Refused::ReadsFiles || found.is_none() {
        *found = Some(refused);
    }
}

/// Whether a reference reads no file here: it stays in the document, is
/// data of the document's own or names a web page. Anything else is a path
/// to the renderer.
fn reads_nothing(href: &str) -> bool {
    ["#", "data:", "http://", "https://"]
        .iter()
        .any(|start| href.starts_with(start))
}

/// Whether `bytes` in `format` are a picture this shows: one that decodes,
/// Whether `bytes` in `format` are a picture this shows: one that decodes,
/// within the pixel budgets. The size is read from the header first, so a
/// big one is refused before a pixel is decoded. An animation's frames may
/// add up to `animated_pixels`. Call it off the UI thread.
fn bound_to(bytes: &[u8], format: ImageFormat, animated_pixels: u64) -> Result<(), Refused> {
    header_within_budget(bytes)?;
    let canvas = canvas_of(bytes).unwrap_or_default();
    use image::AnimationDecoder as _;
    // A GIF's frames are all canvas-sized, and the frames `image` yields
    // from an animated WebP are composites of its canvas, whatever each
    // frame's own rectangle: both are counted as `canvas` pixels each. They
    // are decoded one at a time, and the count stops at the first frame
    // past the budget, so a bomb costs the budget to refuse, never its
    // frames. A still WebP is decoded whole, below.
    let animation = match format {
        ImageFormat::Gif => Some(
            image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes))
                .map_err(not_an_image)?
                .into_frames(),
        ),
        ImageFormat::Webp => {
            let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes))
                .map_err(not_an_image)?;
            decoder.has_animation().then(|| decoder.into_frames())
        }
        _ => None,
    };
    match animation {
        Some(frames) => frames.enumerate().try_for_each(|(frames, frame)| {
            frame.map_err(not_an_image)?;
            if canvas * (frames as u64 + 1) > animated_pixels {
                Err(Refused::TooLarge)
            } else {
                Ok(())
            }
        }),
        None => image::load_from_memory(bytes)
            .map(|_| ())
            .map_err(not_an_image),
    }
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

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD_PAD_INDIFFERENT as BASE64;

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

    /// A RIFF chunk: its fourcc, `payload`'s size and `payload`, padded to
    /// an even length.
    fn riff_chunk(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut chunk = fourcc.to_vec();
        chunk.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        chunk.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    /// `value`, at most 24 bits, as the three bytes little-endian a WebP
    /// header writes a size or an offset in.
    fn three_bytes(value: u32) -> [u8; 3] {
        let bytes = value.to_le_bytes();
        [bytes[0], bytes[1], bytes[2]]
    }

    /// An animated WebP of `frames` 2×2 frames on a 2×2 canvas, written by
    /// hand: `image`'s `WebPEncoder` writes still pictures only (lossless
    /// VP8L). Each frame's data is the VP8L chunk of a still 2×2 picture
    /// [`picture`] writes.
    fn animated_webp(frames: usize) -> Vec<u8> {
        let still = picture(image::ImageFormat::WebP);
        let size = u32::from_le_bytes(still[16..20].try_into().unwrap()) as usize;
        let lossless = &still[12..20 + size];

        // The canvas: 2 × 2, and the animation flag.
        let mut extended = vec![0x02, 0, 0, 0];
        extended.extend_from_slice(&three_bytes(1));
        extended.extend_from_slice(&three_bytes(1));
        // The background color and the loop count (0: forever).
        let mut bytes = riff_chunk(b"VP8X", &extended);
        bytes.extend_from_slice(&riff_chunk(b"ANIM", &[0; 6]));
        for _ in 0..frames {
            // A frame at the canvas's corner, 2 × 2, shown for a millisecond.
            let mut frame = vec![0; 6];
            frame.extend_from_slice(&three_bytes(1));
            frame.extend_from_slice(&three_bytes(1));
            frame.extend_from_slice(&three_bytes(1));
            frame.push(0);
            frame.extend_from_slice(lossless);
            bytes.extend_from_slice(&riff_chunk(b"ANMF", &frame));
        }
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&((bytes.len() + 4) as u32).to_le_bytes());
        file.extend_from_slice(b"WEBP");
        file.extend_from_slice(&bytes);
        file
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

    /// An animated WebP's frames are counted against the animation's
    /// budget, as a GIF's are: one past it is too large, a small one shows,
    /// and one that doesn't decode is no image.
    #[test]
    fn an_animated_webp_is_counted_against_the_animation_budget() {
        // A still WebP keeps its path.
        assert!(decode(picture(image::ImageFormat::WebP), ImageKind::Raster).is_ok());
        let shown = decode(animated_webp(3), ImageKind::Raster).expect("a small animation");
        assert_eq!(shown.format, ImageFormat::Webp);

        // Counted at a budget small enough to be quick: each frame here is
        // 2 × 2, so three of them are 12 pixels and a fourth is past it.
        let count = |file: &[u8]| bound_to(file, ImageFormat::Webp, 3 * 2 * 2);
        assert_eq!(count(&animated_webp(3)), Ok(()));
        assert_eq!(count(&animated_webp(4)), Err(Refused::TooLarge));
        // The same count for a GIF.
        assert_eq!(
            bound_to(&animated(4), ImageFormat::Gif, 3 * 2 * 2),
            Err(Refused::TooLarge)
        );

        // A frame cut short doesn't decode.
        let mut cut = animated_webp(3);
        cut.truncate(cut.len() - 10);
        assert_eq!(decode(cut, ImageKind::Raster), Err(Refused::NotAnImage));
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

    /// An SVG whose text is `fill` repeated past what `cap` holds, gzipped:
    /// small to keep, as a bomb is.
    fn bomb(fill: char, cap: u64) -> Vec<u8> {
        let spaces: String = std::iter::repeat_n(fill, cap as usize * 3).collect();
        gzipped(&svg(&format!("<!--{spaces}-->")))
    }

    /// A gzip SVG is inflated here, to no more than the cap, before any
    /// parse reads it: one past it is refused as too large, a stream that
    /// doesn't decode as no image, and the bytes shown stay compressed.
    #[test]
    fn a_gzip_svg_inflating_past_the_cap_is_refused() {
        // A bomb costs no more than the cap to read: a few times it is
        // enough to prove it, at a cap small enough to be quick.
        let small = bomb(' ', 64 * 1024);
        assert!(small.len() < 1024);
        assert_eq!(inflate(&small, 64 * 1024), Err(Refused::TooLarge));
        // The cap itself is within it; one byte more isn't.
        let edge = gzipped(&" ".repeat(64 * 1024));
        assert_eq!(
            inflate(&edge, 64 * 1024).map(|bytes| bytes.len()),
            Ok(64 * 1024)
        );
        assert_eq!(inflate(&edge, 64 * 1024 - 1), Err(Refused::TooLarge));
        assert!(inflate(&small, INFLATED_SVG_BYTES).is_ok());

        // The same through the viewer, at the cap it uses.
        let bomb = bomb(' ', INFLATED_SVG_BYTES);
        assert!(bomb.len() < INFLATED_SVG_BYTES as usize / 100);
        assert_eq!(shown(&bomb), Err(Refused::TooLarge));

        // Within the cap, compressed previews load, as SVG still.
        let small = gzipped(&svg("<path d='M0 0'/>"));
        let image = shown(&small).expect("a compressed SVG");
        assert_eq!(image.format, ImageFormat::Svg);
        assert_eq!(image.bytes(), small.as_slice());
    }

    /// A gzip stream cut short inflates to nothing: no image.
    #[test]
    fn a_truncated_gzip_svg_is_no_image() {
        let whole = bomb(' ', 64 * 1024);
        let cut = &whole[..whole.len() / 2];
        assert_eq!(inflate(cut, 1 << 20), Err(Refused::NotAnImage));
        assert_eq!(shown(cut), Err(Refused::NotAnImage));
    }

    /// A nested SVG gzipped is inflated under the same cap and its
    /// references read; one past the cap is too large, one that doesn't
    /// decode is a picture that shows nothing.
    #[test]
    fn a_nested_svg_gzipped_is_checked_under_the_cap() {
        assert!(shown(&chain(&gzipped(&svg("<path d='M0 0'/>")), 1)).is_ok());
        assert_eq!(
            shown(&chain(&gzipped(&svg("<image href='/dev/zero'/>")), 1)),
            Err(Refused::ReadsFiles)
        );
        assert_eq!(
            shown(&embedding("svg+xml", &bomb(' ', INFLATED_SVG_BYTES))),
            Err(Refused::TooLarge)
        );
        // A file reference wins over a picture past the budget.
        let both = svg(&format!(
            "<image href='/dev/zero'/><image href='data:image/svg+xml;base64,{}'/>",
            BASE64.encode(bomb(' ', INFLATED_SVG_BYTES))
        ));
        assert_eq!(shown(both.as_bytes()), Err(Refused::ReadsFiles));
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

    /// An SVG with a viewport, a group of text alone and its filter, `units`
    /// being the filter's primitive and subunits its ones: a filter is laid
    /// out, so its references are found only if the group has a size.
    fn with_text_filter(href: &str, units: &str, subunits: &str) -> Vec<u8> {
        svg(&format!(
            "<g filter='url(#f)'><text x='4' y='12'>hi</text></g>\
             <filter id='f' {units}><feImage href='{href}' {subunits}/></filter>"
        ))
        .replace("<svg ", "<svg width='100' height='100' ")
        .into_bytes()
    }

    /// A filter hangs on its group's box, and text alone has none without a
    /// font: the parser drops the filter, with its reference, before it's
    /// resolved. The reference is in the XML all the same.
    #[test]
    fn a_reference_the_layout_drops_is_still_found() {
        for (units, subunits) in [
            ("", ""),
            (
                "filterUnits='objectBoundingBox' primitiveUnits='userSpaceOnUse'",
                "",
            ),
            (
                "filterUnits='userSpaceOnUse' primitiveUnits='objectBoundingBox'",
                "x='10%' y='10%' width='80%' height='80%'",
            ),
        ] {
            assert_eq!(
                shown(&with_text_filter("/dev/zero", units, subunits)),
                Err(Refused::ReadsFiles),
                "{units} {subunits}"
            );
        }
        let fragment = shown(&with_text_filter("#a", "", "")).unwrap();
        assert_eq!(fragment.bytes(), with_text_filter("#a", "", "").as_slice());
    }

    /// An SVG with `document` inside it `levels` times, each as a picture
    /// named as SVG, the way one SVG embeds another.
    fn chain(document: &[u8], levels: usize) -> Vec<u8> {
        let mut document = document.to_vec();
        for _ in 0..levels {
            document = embedding("svg+xml", &document);
        }
        document
    }

    /// The SVGs read inside another one up to now, for the test that counts.
    fn nested_read() -> usize {
        NESTED_READ.with(|read| read.replace(0))
    }

    /// An SVG inside the SVG is read once, whatever it holds, as deep as
    /// [`NESTED`]; a chain past that is refused, not followed.
    #[test]
    fn a_nested_svg_is_read_once_as_deep_as_the_cap() {
        let file = svg("<image href='/dev/zero'/>");
        assert_eq!(shown(&chain(file.as_bytes(), 3)), Err(Refused::ReadsFiles));
        assert!(shown(&chain(b"<svg xmlns='http://www.w3.org/2000/svg'/>", 3)).is_ok());
        assert_eq!(
            shown(&chain(
                b"<svg xmlns='http://www.w3.org/2000/svg'/>",
                NESTED + 1
            )),
            Err(Refused::ReadsFiles)
        );

        // Twelve levels read as twelve, not as each level's children again.
        nested_read();
        let deep = chain(b"<svg xmlns='http://www.w3.org/2000/svg'/>", 12);
        assert!(shown(&deep).is_ok());
        assert_eq!(nested_read(), 12);
    }

    /// A payload is read as the renderer reads it, inside an SVG that's
    /// inside one too: a line break in its base64 hides no reference.
    #[test]
    fn a_nested_svg_with_a_line_break_is_read() {
        let file = svg("<image href='/dev/zero'/>").into_bytes();
        let encoded = BASE64.encode(&file);
        let (head, tail) = encoded.split_at(encoded.len() / 2);
        assert_eq!(
            shown(&chain(
                embedding_encoded("svg+xml", &format!("{head}\n{tail}")).as_slice(),
                2
            )),
            Err(Refused::ReadsFiles)
        );
        let clean = svg("<path d='M0 0'/>");
        assert!(shown(&chain(clean.as_bytes(), 2)).is_ok());
    }

    /// A nested gzip stream that decodes to nothing shows nothing, and
    /// isn't a reason to hide the SVG around it.
    #[test]
    fn a_broken_nested_gzip_shows_nothing() {
        let cut = &bomb(' ', 64 * 1024)[..20];
        assert!(shown(&chain(cut, 1)).is_ok());
        assert!(shown(&embedding("svg+xml", cut)).is_ok());
        // Only an SVG's payload is read here: a picture that starts the
        // same way, gzip or not, is usvg's to classify, and a broken one is
        // no reason to hide the SVG around it. The inflate finds nothing
        // and moves on.
        let gzip = b"\x1f\x8b\x08\x00not really gzip";
        assert!(shown(&embedding("image/png", gzip)).is_ok());
    }

    /// The parses of the SVG up to now, for the test that counts.
    fn parsed() -> usize {
        PARSED.with(|parsed| parsed.replace(0))
    }

    /// The payloads handed to usvg's classifier up to now, for the test
    /// that counts.
    fn classified() -> usize {
        CLASSIFIED.with(|count| count.replace(0))
    }

    /// An SVG with a picture of the media `mime` in its `href` as written,
    /// `encoded` being what follows `base64,`.
    fn with_payload(mime: &str, encoded: &str) -> Vec<u8> {
        svg(&format!("<image href='data:{mime};base64,{encoded}'/>")).into_bytes()
    }

    /// A refusal found before the parse stops there: with a reference to a
    /// file here, the parse doesn't run to read a nested payload, a gzip
    /// bomb, at all; and one nested gzip bomb, past the cap, is too large
    /// however clean the payload next to it is. The parse inflates nothing
    /// uncapped: a nested gzip is read under the cap before usvg sees it.
    #[test]
    fn a_refusal_in_a_nested_payload_stops_before_the_parse() {
        let clean = BASE64.encode(svg("<path d='M0 0'/>").as_bytes());
        let bomb = BASE64.encode(bomb(' ', INFLATED_SVG_BYTES));
        let nested = svg(&format!(
            "<image href='data:image/svg+xml;base64,{clean}'/>\
             <image href='data:image/svg+xml;base64,{bomb}'/>"
        ));
        assert_eq!(shown(nested.as_bytes()), Err(Refused::TooLarge));

        parsed();
        let file = svg(&format!(
            "<image href='/dev/zero'/>\
             <image href='data:image/svg+xml;base64,{bomb}'/>"
        ));
        assert_eq!(shown(file.as_bytes()), Err(Refused::ReadsFiles));
        assert_eq!(parsed(), 0, "the SVG was parsed after a refusal");
        // With nothing refused, it is parsed once.
        assert!(shown(&chain(svg("<path d='M0 0'/>").as_bytes(), 1)).is_ok());
        assert_eq!(parsed(), 1);
    }

    /// The XML is read with the parser's own options: a document with a
    /// DTD in it parses, for usvg too, so its references are read. The one
    /// to a file is inside another SVG, where usvg's own parse resolves no
    /// string: this pass alone reads it.
    #[test]
    fn an_svg_with_a_dtd_is_read() {
        let dtd = "<!DOCTYPE svg [<!ENTITY unused \"x\">]>";
        let with = |inner: &str| format!("{dtd}{}", svg(inner)).into_bytes();
        assert_eq!(
            shown(&chain(&with("<image href='/etc/hosts'/>"), 1)),
            Err(Refused::ReadsFiles)
        );
        assert!(shown(&with("<path d='M0 0'/>")).is_ok());
    }

    /// The reference read is the one usvg resolves: the `href` with no
    /// namespace, else the xlink one; one in any other namespace is no
    /// reference to the renderer. Each is inside another SVG, where only
    /// this pass reads it: usvg's own parse of a nested one loads no string.
    #[test]
    fn the_reference_read_is_the_one_usvg_resolves() {
        let nested = |inner: &str| chain(svg(inner).as_bytes(), 1);
        let foreign = "xmlns:foo='urn:foo'";
        assert_eq!(
            shown(&nested(&format!(
                "<image foo:href='#a' href='/dev/zero' {foreign}/>"
            ))),
            Err(Refused::ReadsFiles)
        );
        assert_eq!(
            shown(&nested("<image xlink:href='#a' href='/dev/zero'/>")),
            Err(Refused::ReadsFiles)
        );
        assert!(shown(&nested("<image href='#a' xlink:href='/dev/zero'/>")).is_ok());
    }

    /// Only `image` and `feImage` load what they refer to: a hyperlink on
    /// any other element is no reference the renderer reads.
    #[test]
    fn only_an_image_loads_its_reference() {
        assert!(shown(svg("<a href='details.html'><text>x</text></a>").as_bytes()).is_ok());
        assert_eq!(
            shown(svg("<image href='details.html'/>").as_bytes()),
            Err(Refused::ReadsFiles)
        );
        assert_eq!(
            shown(&with_text_filter("/etc/hosts", "", "")),
            Err(Refused::ReadsFiles)
        );
    }

    /// A data URL with a fragment appended is read as the renderer reads
    /// it, the fragment dropped: its payload is checked like any other's.
    #[test]
    fn a_data_url_with_a_fragment_is_read() {
        let bomb = BASE64.encode(bomb(' ', INFLATED_SVG_BYTES));
        assert_eq!(
            shown(&with_payload("image/svg+xml", &format!("{bomb}#x"))),
            Err(Refused::TooLarge)
        );
        let file = BASE64.encode(svg("<image href='/dev/zero'/>").as_bytes());
        assert_eq!(
            shown(&with_payload("image/svg+xml", &format!("{file}#x"))),
            Err(Refused::ReadsFiles)
        );
    }

    /// A payload the inspection refuses is never handed to usvg's
    /// classifier: it inflates a gzip whole, with no cap, so a nested bomb
    /// must stop at the refusal.
    #[test]
    fn a_refused_payload_is_never_classified() {
        let bomb = BASE64.encode(bomb(' ', INFLATED_SVG_BYTES));
        classified();
        assert_eq!(
            shown(&with_payload("image/svg+xml", &bomb)),
            Err(Refused::TooLarge)
        );
        assert_eq!(classified(), 0);
        // One within the cap is classified, as a picture or an SVG.
        let small = BASE64.encode(svg("<path d='M0 0'/>").as_bytes());
        assert!(shown(&with_payload("image/svg+xml", &small)).is_ok());
        assert_eq!(classified(), 1);
    }
}
