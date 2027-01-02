//! Pure image-viewer helpers: supported formats, zoom/fit math, and header
//! dimension parsing (no GPUI, no filesystem).

/// Image formats rendered by the in-app file viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Webp,
    Ico,
    Svg,
}

impl ImageKind {
    /// Detect a supported image format from a file extension (case-insensitive).
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            "ico" => Some(Self::Ico),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }

    pub fn is_svg(self) -> bool {
        matches!(self, Self::Svg)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
            Self::Ico => "ICO",
            Self::Svg => "SVG",
        }
    }
}

pub const MIN_ZOOM: f32 = 0.10;
pub const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;

/// Zoom state for the image canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImageZoom {
    /// Scale down if needed so the whole image fits inside the pane; never upscales past 100%.
    Fit,
    /// Explicit zoom factor (`1.0` = 100% actual size).
    Scale(f32),
}

impl ImageZoom {
    pub fn clamp(scale: f32) -> f32 {
        if !scale.is_finite() {
            return 1.0;
        }
        scale.clamp(MIN_ZOOM, MAX_ZOOM)
    }

    /// Effective zoom factor given the current image dimensions and pane viewport.
    pub fn effective(self, image: Option<(u32, u32)>, viewport: (f32, f32), padding: f32) -> f32 {
        match self {
            Self::Fit => image
                .map(|dims| fit_scale(dims, viewport, padding))
                .unwrap_or(1.0),
            Self::Scale(s) => Self::clamp(s),
        }
    }

    pub fn zoom_in(self, current_effective: f32) -> Self {
        Self::Scale(Self::clamp(current_effective * ZOOM_STEP))
    }

    pub fn zoom_out(self, current_effective: f32) -> Self {
        if current_effective <= MIN_ZOOM {
            return self;
        }
        Self::Scale(Self::clamp(current_effective / ZOOM_STEP))
    }

    pub fn scale_by(self, current_effective: f32, factor: f32) -> Self {
        if !factor.is_finite() || factor <= 0.0 {
            return self;
        }
        if factor < 1.0 && current_effective <= MIN_ZOOM {
            return self;
        }
        Self::Scale(Self::clamp(current_effective * factor))
    }

    pub fn display_percent(self, effective: f32) -> u16 {
        let factor = match self {
            Self::Fit => effective,
            Self::Scale(s) => Self::clamp(s),
        };
        (factor * 100.0).round().clamp(1.0, 999.0) as u16
    }
}

/// Scale factor that fits `image` inside `viewport` (minus `padding` on each axis),
/// capped at `1.0` so small images are not blown up when fitting.
pub fn fit_scale(image: (u32, u32), viewport: (f32, f32), padding: f32) -> f32 {
    if image.0 == 0
        || image.1 == 0
        || !viewport.0.is_finite()
        || !viewport.1.is_finite()
        || !padding.is_finite()
    {
        return 1.0;
    }
    let avail_w = (viewport.0 - padding).max(1.0);
    let avail_h = (viewport.1 - padding).max(1.0);
    (avail_w / image.0 as f32)
        .min(avail_h / image.1 as f32)
        .min(1.0)
}

const SMALL_IMAGE_BOX: (f32, f32) = (960.0, 720.0);

pub fn enlarged_size(image: (u32, u32), available: (f32, f32)) -> (f32, f32) {
    let usable = |side: f32| side.is_finite() && side > 0.0;
    if image.0 == 0 || image.1 == 0 || !usable(available.0) || !usable(available.1) {
        return (0.0, 0.0);
    }
    let (width, height) = (image.0 as f32, image.1 as f32);
    let scale_into = |area: (f32, f32)| (area.0 / width).min(area.1 / height);
    let scale = scale_into(available).min(scale_into(SMALL_IMAGE_BOX).max(1.0));
    (width * scale, height * scale)
}

/// Format image dimensions and byte size for the viewer header.
pub fn format_facts(dims: Option<(u32, u32)>, size_bytes: u64) -> String {
    let size = crate::attachments::human_size(size_bytes);
    match dims {
        Some((w, h)) if w > 0 && h > 0 => format!("{w} × {h} · {size}"),
        _ => size,
    }
}

/// Extract `(width, height)` from image header bytes without decoding pixels.
pub fn dimensions(kind: ImageKind, bytes: &[u8]) -> Option<(u32, u32)> {
    match kind {
        ImageKind::Png => png_dimensions(bytes),
        ImageKind::Jpeg => jpeg_dimensions(bytes),
        ImageKind::Webp => webp_dimensions(bytes),
        ImageKind::Ico => ico_dimensions(bytes),
        ImageKind::Svg => svg_dimensions(bytes),
    }
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 1 < bytes.len() {
        while i < bytes.len() && bytes[i] != 0xFF {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without length (RST0..7, SOI, EOI, TEM).
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if len < 2 || i + len > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && len >= 7 {
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
        i += len;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 25 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " if bytes.len() >= 30 && &bytes[23..26] == b"\x9d\x01\x2a" => {
            let w = u16::from_le_bytes([bytes[26], bytes[27]]) as u32 & 0x3FFF;
            let h = u16::from_le_bytes([bytes[28], bytes[29]]) as u32 & 0x3FFF;
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2F => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        b"VP8X" if bytes.len() >= 30 => {
            let w = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
            let h = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
            Some((w, h))
        }
        _ => None,
    }
}

fn ico_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 22 || bytes[0..4] != [0, 0, 1, 0] {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 {
        return None;
    }
    let mut best: Option<(u32, u32)> = None;
    for i in 0..count {
        let offset = 6 + i * 16;
        if offset + 16 > bytes.len() {
            break;
        }
        let w = if bytes[offset] == 0 {
            256
        } else {
            u32::from(bytes[offset])
        };
        let h = if bytes[offset + 1] == 0 {
            256
        } else {
            u32::from(bytes[offset + 1])
        };
        if best.is_none_or(|(bw, bh)| w * h > bw * bh) {
            best = Some((w, h));
        }
    }
    best
}

fn svg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(32 * 1024)]);
    let start = find_svg_open_tag(&head)?;
    let end = find_tag_end(&head[start..])? + start;
    let tag = &head[start..=end];
    let width = attr_value(tag, "width").and_then(parse_svg_len);
    let height = attr_value(tag, "height").and_then(parse_svg_len);
    if let (Some(w), Some(h)) = (width, height) {
        return Some((w, h));
    }
    let (vb_w, vb_h) = attr_value(tag, "viewBox")
        .or_else(|| attr_value(tag, "viewbox"))
        .and_then(viewbox_size)?;
    // A single explicit side scales the viewBox, keeping its aspect ratio.
    match (width, height) {
        (Some(w), None) => Some((w, finite_pos_u32(w as f32 * vb_h / vb_w)?)),
        (None, Some(h)) => Some((finite_pos_u32(h as f32 * vb_w / vb_h)?, h)),
        _ => Some((finite_pos_u32(vb_w)?, finite_pos_u32(vb_h)?)),
    }
}

/// Width and height of a `viewBox="min-x min-y width height"` value.
fn viewbox_size(vb: &str) -> Option<(f32, f32)> {
    let mut nums = vb
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f32>().ok());
    let (_, _, w, h) = (nums.next()??, nums.next()??, nums.next()??, nums.next()??);
    if nums.next().is_some() || !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }
    Some((w, h))
}

fn find_svg_open_tag(head: &str) -> Option<usize> {
    let mut offset = 0;
    while offset < head.len() {
        if head[offset..].starts_with("<!--") {
            let close = head[offset + 4..].find("-->")?;
            offset += 4 + close + 3;
            continue;
        }
        if head[offset..].starts_with("<svg") {
            let after = head.get(offset + 4..).and_then(|s| s.chars().next());
            if after.is_some_and(|c| c.is_ascii_whitespace() || c == '>' || c == '/') {
                return Some(offset);
            }
        }
        let next = head[offset..]
            .char_indices()
            .nth(1)
            .map_or(head.len(), |(i, _)| offset + i);
        offset = next;
    }
    None
}

fn find_tag_end(tag_slice: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &b) in tag_slice.as_bytes().iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag.strip_prefix("<svg")?;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if rest.is_empty() || rest.starts_with('>') || rest.starts_with("/>") {
            return None;
        }
        let name_end = rest
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '=' | '>' | '/'))
            .unwrap_or(rest.len());
        let attr_name = &rest[..name_end];
        rest = &rest[name_end..];
        if attr_name.is_empty() {
            rest = &rest[1..];
            continue;
        }
        let after_ws = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(after_eq) = after_ws.strip_prefix('=') else {
            rest = after_ws;
            continue;
        };
        let val_start = after_eq.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let (val, next) =
            if let Some(quote) = val_start.chars().next().filter(|&c| c == '"' || c == '\'') {
                let inner = &val_start[1..];
                let close = inner.find(quote)?;
                (&inner[..close], &inner[close + 1..])
            } else {
                let end = val_start
                    .find(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '/'))
                    .unwrap_or(val_start.len());
                (&val_start[..end], &val_start[end..])
            };
        if attr_name == name {
            return Some(val);
        }
        rest = next;
    }
}

fn finite_pos_u32(val: f32) -> Option<u32> {
    if !val.is_finite() || val <= 0.0 || val >= u32::MAX as f32 {
        return None;
    }
    let rounded = val.round() as u32;
    (rounded > 0).then_some(rounded)
}

fn parse_svg_len(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.ends_with('%') {
        return None;
    }
    let (num, scale) = if let Some(n) = trimmed.strip_suffix("px") {
        (n, 1.0_f32)
    } else if let Some(n) = trimmed.strip_suffix("pt") {
        (n, 96.0 / 72.0)
    } else if let Some(n) = trimmed.strip_suffix("pc") {
        (n, 16.0)
    } else if let Some(n) = trimmed.strip_suffix("in") {
        (n, 96.0)
    } else if let Some(n) = trimmed.strip_suffix("cm") {
        (n, 96.0 / 2.54)
    } else if let Some(n) = trimmed.strip_suffix("mm") {
        (n, 96.0 / 25.4)
    } else {
        (trimmed, 1.0)
    };
    let val = num.trim().parse::<f32>().ok()?;
    finite_pos_u32(val * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_extensions() {
        assert_eq!(ImageKind::from_extension("png"), Some(ImageKind::Png));
        assert_eq!(ImageKind::from_extension("JPG"), Some(ImageKind::Jpeg));
        assert_eq!(ImageKind::from_extension("jpeg"), Some(ImageKind::Jpeg));
        assert_eq!(ImageKind::from_extension("WebP"), Some(ImageKind::Webp));
        assert_eq!(ImageKind::from_extension("ICO"), Some(ImageKind::Ico));
        assert_eq!(ImageKind::from_extension("svg"), Some(ImageKind::Svg));
        assert_eq!(ImageKind::from_extension("rs"), None);
        assert!(ImageKind::Svg.is_svg());
        assert!(!ImageKind::Png.is_svg());
    }

    #[test]
    fn fits_and_steps_zoom_within_bounds() {
        assert_eq!(fit_scale((1000, 500), (540.0, 540.0), 40.0), 0.5);
        assert_eq!(fit_scale((100, 100), (800.0, 800.0), 40.0), 1.0);
        let z = ImageZoom::Fit.zoom_in(1.0);
        assert_eq!(z, ImageZoom::Scale(1.25));
        assert_eq!(z.display_percent(1.25), 125);
        assert_eq!(z.scale_by(1.25, 2.0), ImageZoom::Scale(2.5));
        assert_eq!(z.scale_by(1.25, -1.0), z);
        assert_eq!(
            ImageZoom::Scale(99.0).effective(None, (100.0, 100.0), 0.0),
            MAX_ZOOM
        );
        assert_eq!(
            ImageZoom::Scale(0.01).effective(None, (100.0, 100.0), 0.0),
            MIN_ZOOM
        );
        let small_fit = fit_scale((4000, 3000), (300.0, 300.0), 40.0);
        assert!((small_fit - 0.065).abs() < 1e-6);
        assert_eq!(
            ImageZoom::Fit.effective(Some((4000, 3000)), (300.0, 300.0), 40.0),
            small_fit
        );
        assert_eq!(ImageZoom::Fit.zoom_out(small_fit), ImageZoom::Fit);
        assert_eq!(ImageZoom::Fit.scale_by(small_fit, 0.8), ImageZoom::Fit);
        assert_eq!(ImageZoom::Fit.display_percent(small_fit), 7);
        assert_eq!(ImageZoom::Fit.display_percent(0.002), 1);
    }

    #[test]
    fn enlarges_within_the_window_and_the_small_image_box() {
        let window = (1200.0, 800.0);
        assert_eq!(enlarged_size((2400, 1200), window), (1200.0, 600.0));
        assert_eq!(enlarged_size((1000, 750), window), (1000.0, 750.0));
        assert_eq!(enlarged_size((96, 48), window), (960.0, 480.0));
        assert_eq!(enlarged_size((96, 48), (300.0, 200.0)), (300.0, 150.0));
        assert_eq!(enlarged_size((100, 8000), window), (10.0, 800.0));
    }

    #[test]
    fn enlarging_without_a_usable_size_gives_nothing() {
        for (image, available) in [
            ((0, 10), (800.0, 600.0)),
            ((10, 0), (800.0, 600.0)),
            ((10, 10), (0.0, 600.0)),
            ((10, 10), (800.0, -5.0)),
            ((10, 10), (f32::NAN, 600.0)),
            ((10, 10), (800.0, f32::INFINITY)),
        ] {
            assert_eq!(enlarged_size(image, available), (0.0, 0.0));
        }
    }

    #[test]
    fn parses_png_jpeg_webp_and_svg_dimensions() {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&320u32.to_be_bytes());
        png[20..24].copy_from_slice(&240u32.to_be_bytes());
        assert_eq!(dimensions(ImageKind::Png, &png), Some((320, 240)));

        let jpg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01,
            0xE0, 0x02, 0x80, 0x03, 0x01, 0x11, 0x00,
        ];
        assert_eq!(dimensions(ImageKind::Jpeg, &jpg), Some((640, 480)));

        let mut webp_vp8x = vec![0u8; 30];
        webp_vp8x[0..4].copy_from_slice(b"RIFF");
        webp_vp8x[8..12].copy_from_slice(b"WEBP");
        webp_vp8x[12..16].copy_from_slice(b"VP8X");
        // width - 1 = 799 (0x031F), height - 1 = 599 (0x0257)
        webp_vp8x[24..27].copy_from_slice(&[0x1F, 0x03, 0x00]);
        webp_vp8x[27..30].copy_from_slice(&[0x57, 0x02, 0x00]);
        assert_eq!(dimensions(ImageKind::Webp, &webp_vp8x), Some((800, 600)));

        let mut webp_vp8 = vec![0u8; 30];
        webp_vp8[0..4].copy_from_slice(b"RIFF");
        webp_vp8[8..12].copy_from_slice(b"WEBP");
        webp_vp8[12..16].copy_from_slice(b"VP8 ");
        webp_vp8[23..26].copy_from_slice(b"\x9d\x01\x2a");
        webp_vp8[26..28].copy_from_slice(&1024u16.to_le_bytes());
        webp_vp8[28..30].copy_from_slice(&768u16.to_le_bytes());
        assert_eq!(dimensions(ImageKind::Webp, &webp_vp8), Some((1024, 768)));

        let mut webp_vp8l = vec![0u8; 25];
        webp_vp8l[0..4].copy_from_slice(b"RIFF");
        webp_vp8l[8..12].copy_from_slice(b"WEBP");
        webp_vp8l[12..16].copy_from_slice(b"VP8L");
        webp_vp8l[20] = 0x2F;
        let packed = (511u32) | ((255u32) << 14);
        webp_vp8l[21..25].copy_from_slice(&packed.to_le_bytes());
        assert_eq!(dimensions(ImageKind::Webp, &webp_vp8l), Some((512, 256)));

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 60"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg), Some((120, 60)));

        let svg_px = br#"<svg width="48px" height="24"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg_px), Some((48, 24)));

        let svg_explicit = br#"<svg stroke-width="2" data-x="width='9' >" width="800" height="400" viewBox="0 0 80 40"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg_explicit), Some((800, 400)));

        let svg_commented =
            br#"<!-- <svg width="1" height="1"> --><svg width="64pt" height="32"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg_commented), Some((85, 32)));

        let svg_pct_fallback = br#"<svg width="100%" height="100%" viewBox="0 0 120 60"></svg>"#;
        assert_eq!(
            dimensions(ImageKind::Svg, svg_pct_fallback),
            Some((120, 60))
        );

        let svg_width_only = br#"<svg width="100" viewBox="0 0 50 25"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg_width_only), Some((100, 50)));

        let svg_height_only = br#"<svg height="10mm" viewBox="0,0,200,100"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg_height_only), Some((76, 38)));

        let svg_pct_width = br#"<svg width="50%" height="30" viewBox="0 0 120 60"></svg>"#;
        assert_eq!(dimensions(ImageKind::Svg, svg_pct_width), Some((60, 30)));

        let mut ico = vec![0u8; 6 + 32];
        ico[0..4].copy_from_slice(&[0, 0, 1, 0]);
        ico[4..6].copy_from_slice(&2u16.to_le_bytes());
        ico[6] = 16;
        ico[7] = 16;
        ico[22] = 0;
        ico[23] = 0;
        assert_eq!(dimensions(ImageKind::Ico, &ico), Some((256, 256)));
    }

    #[test]
    fn rejects_truncated_and_malformed_headers() {
        for kind in [
            ImageKind::Png,
            ImageKind::Jpeg,
            ImageKind::Webp,
            ImageKind::Ico,
            ImageKind::Svg,
        ] {
            assert_eq!(dimensions(kind, b""), None);
            assert_eq!(dimensions(kind, b"tiny"), None);
        }

        let mut bad_png = vec![0u8; 24];
        bad_png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert_eq!(dimensions(ImageKind::Png, &bad_png), None);

        let bad_jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01, 0x00];
        assert_eq!(dimensions(ImageKind::Jpeg, &bad_jpg), None);

        let mut bad_vp8 = vec![0u8; 30];
        bad_vp8[0..4].copy_from_slice(b"RIFF");
        bad_vp8[8..12].copy_from_slice(b"WEBP");
        bad_vp8[12..16].copy_from_slice(b"VP8 ");
        assert_eq!(dimensions(ImageKind::Webp, &bad_vp8), None);

        let mut bad_vp8l = vec![0u8; 25];
        bad_vp8l[0..4].copy_from_slice(b"RIFF");
        bad_vp8l[8..12].copy_from_slice(b"WEBP");
        bad_vp8l[12..16].copy_from_slice(b"VP8L");
        assert_eq!(dimensions(ImageKind::Webp, &bad_vp8l), None);

        let bad_ico = [
            0u8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(dimensions(ImageKind::Ico, &bad_ico), None);

        assert_eq!(
            dimensions(ImageKind::Svg, b"<svgfoo width=\"10\" height=\"10\">"),
            None
        );
        assert_eq!(
            dimensions(ImageKind::Svg, b"<svg width=\"0\" height=\"10\"></svg>"),
            None
        );
        assert_eq!(
            dimensions(ImageKind::Svg, b"<svg width=\"0.2\" height=\"0.2\"></svg>"),
            None
        );
        assert_eq!(
            dimensions(ImageKind::Svg, b"<svg width=\"inf\" height=\"1e20\"></svg>"),
            None
        );
        assert_eq!(
            dimensions(
                ImageKind::Svg,
                b"<svg width=\"100%\" height=\"100%\"></svg>"
            ),
            None
        );
    }

    #[test]
    fn every_truncation_of_a_valid_header_is_handled_without_panicking() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 2]);
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 11, 8, 0, 2, 0, 4, 1, 1, 0x11, 0,
        ];
        let mut vp8 = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a".to_vec();
        vp8.extend_from_slice(&[4, 0, 2, 0]);
        let mut vp8l = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        vp8l.extend_from_slice(&[3, 0x40, 0, 0]);
        let mut vp8x = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        vp8x.extend_from_slice(&[0; 8]);
        vp8x.extend_from_slice(&[3, 0, 0, 1, 0, 0]);
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        ico.extend_from_slice(&[4, 2]);
        ico.extend_from_slice(&[0; 30]);
        let svgs: [&[u8]; 4] = [
            "<!-- é --><svg width=\"4\" viewBox=\"0 0 2 1\"/>".as_bytes(),
            b"<svg / =x width='4' height=\"2\">",
            b"<svg viewBox=\"0 0 4 2\" width=\"0\">",
            b"<svg height=\"2\" viewBox=\"0 0 4 2 9\">",
        ];
        let cases = [
            (ImageKind::Png, png.as_slice(), Some((4, 2))),
            (ImageKind::Jpeg, jpeg.as_slice(), Some((4, 2))),
            (ImageKind::Webp, vp8.as_slice(), Some((4, 2))),
            (ImageKind::Webp, vp8l.as_slice(), Some((4, 2))),
            (ImageKind::Webp, vp8x.as_slice(), Some((4, 2))),
            (ImageKind::Ico, &ico, Some((256, 256))),
            (ImageKind::Svg, svgs[0], Some((4, 2))),
            (ImageKind::Svg, svgs[1], Some((4, 2))),
            (ImageKind::Svg, svgs[2], Some((4, 2))),
            (ImageKind::Svg, svgs[3], None),
        ];
        for (kind, bytes, expected) in cases {
            assert_eq!(dimensions(kind, bytes), expected, "{kind:?} full header");
            for cut in 0..bytes.len() {
                // Any outcome is acceptable for a prefix; it just must not panic.
                let _ = dimensions(kind, &bytes[..cut]);
            }
        }
    }
}
