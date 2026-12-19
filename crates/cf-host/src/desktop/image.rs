//! Bounded, metadata-stripped PNG screenshot revalidation and frame geometry parsing
//! (`T-1929` §3.4).

use base64::Engine as _;
use cf_proto::{
    DesktopActionDisposition, DesktopErrorCode, DesktopImage, DesktopImageMime, DESKTOP_IMAGE_MAX_EDGE,
    DESKTOP_IMAGE_MAX_RAW_BYTES,
};
use serde_json::Value;

use super::DesktopEngineError;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// Upper bound on base64 payload bytes for a 320 KiB raw PNG (`ceil(327680 / 3) * 4`).
pub const MAX_SCREENSHOT_BASE64_BYTES: usize = 436_908;

/// Validated window screenshot ready to bind a single-use `HandleKind::Frame`.
#[derive(Debug, Clone)]
pub struct ValidatedScreenshot {
    pub image: DesktopImage,
    pub width: u16,
    pub height: u16,
    pub window_x: f64,
    pub window_y: f64,
    pub window_width: f64,
    pub window_height: f64,
    pub scale_factor: f64,
}

/// Strictly validates a helper `screenshot` JSON payload (`T-1929` §3.4):
/// - checks `format == "png"` and base64 length `<= MAX_SCREENSHOT_BASE64_BYTES`;
/// - decodes base64 and verifies raw bytes `<= DESKTOP_IMAGE_MAX_RAW_BYTES` (320 KiB);
/// - verifies PNG magic, IHDR chunk dimensions (`1..=1600` on both edges) matching declared
///   `width`/`height`, valid chunk framing terminating in `IEND`, NO metadata chunks
///   (`tEXt`/`zTXt`/`iTXt`/`eXIf`), and NO animated/multi-frame `acTL` chunk;
/// - parses verified finite `window_bounds` and `scale_factor`.
pub fn parse_and_validate_screenshot(payload: &Value) -> Result<ValidatedScreenshot, DesktopEngineError> {
    let format = payload.get("format").and_then(Value::as_str).unwrap_or("");
    if !format.eq_ignore_ascii_case("png") {
        return Err(invalid_image("Desktop screenshot returned an unsupported image format."));
    }
    let data_b64 = payload
        .get("data")
        .or_else(|| payload.get("dataBase64"))
        .or_else(|| payload.get("data_base64"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_image("Desktop screenshot omitted PNG image data."))?;
    if data_b64.is_empty() || data_b64.len() > MAX_SCREENSHOT_BASE64_BYTES {
        return Err(invalid_image("Desktop screenshot image payload exceeded the 320 KiB safety bound."));
    }

    let raw = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(|_| invalid_image("Desktop screenshot returned invalid base64 image data."))?;
    if raw.len() < 33 || raw.len() > DESKTOP_IMAGE_MAX_RAW_BYTES {
        return Err(invalid_image("Desktop screenshot PNG exceeded the 320 KiB safety bound."));
    }

    let (ihdr_w, ihdr_h) = validate_png_bytes(&raw)?;

    let declared_w = payload.get("width").and_then(Value::as_u64).and_then(|v| u16::try_from(v).ok());
    let declared_h = payload.get("height").and_then(Value::as_u64).and_then(|v| u16::try_from(v).ok());
    if declared_w != Some(ihdr_w) || declared_h != Some(ihdr_h) {
        return Err(invalid_image("Desktop screenshot reported dimensions that do not match the PNG header."));
    }

    let scale_factor = payload
        .get("scale_factor")
        .or_else(|| payload.get("scaleFactor"))
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0 && *s <= 8.0)
        .ok_or_else(|| invalid_image("Desktop screenshot returned an invalid display scale factor."))?;

    let bounds = payload
        .get("window_bounds")
        .or_else(|| payload.get("windowBounds"))
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_image("Desktop screenshot omitted verified window frame bounds."))?;
    let win_x = bounds.get("x").and_then(Value::as_f64).filter(|v| v.is_finite());
    let win_y = bounds.get("y").and_then(Value::as_f64).filter(|v| v.is_finite());
    let win_w = bounds.get("width").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
    let win_h = bounds.get("height").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
    let (Some(window_x), Some(window_y), Some(window_width), Some(window_height)) = (win_x, win_y, win_w, win_h) else {
        return Err(invalid_image("Desktop screenshot returned invalid window frame geometry."));
    };

    // Allow one output pixel of rounding per axis after resampling.
    let x_scale = f64::from(ihdr_w) / window_width;
    let y_scale = f64::from(ihdr_h) / window_height;
    if (x_scale - y_scale).abs() > 1.0 / window_width + 1.0 / window_height
        || f64::from(ihdr_w) > window_width * scale_factor + 1.
        || f64::from(ihdr_h) > window_height * scale_factor + 1.
    {
        return Err(invalid_image("Desktop frame dimensions disagree with the target window."));
    }
    Ok(ValidatedScreenshot {
        image: DesktopImage { mime_type: DesktopImageMime::ImagePng, data_base64: data_b64.to_owned() },
        width: ihdr_w,
        height: ihdr_h,
        window_x,
        window_y,
        window_width,
        window_height,
        scale_factor,
    })
}

/// Decode exactly one bounded frame. A plausible IHDR alone cannot establish
/// that the zlib stream, chunk CRCs and final image are valid.
fn validate_png_bytes(raw: &[u8]) -> Result<(u16, u16), DesktopEngineError> {
    let bad = || invalid_image("Desktop screenshot did not contain a valid bounded PNG.");
    if raw.len() > DESKTOP_IMAGE_MAX_RAW_BYTES || !raw.starts_with(PNG_MAGIC) {
        return Err(bad());
    }
    let mut rest = &raw[PNG_MAGIC.len()..];
    loop {
        if rest.len() < 12 {
            return Err(bad());
        }
        let length = u32::from_be_bytes(rest[..4].try_into().map_err(|_| bad())?) as usize;
        let kind = &rest[4..8];
        rest = rest.get(length.checked_add(12).ok_or_else(bad)?..).ok_or_else(bad)?;
        match kind {
            b"IHDR" | b"IDAT" | b"sRGB" | b"gAMA" | b"cHRM" | b"pHYs" => {}
            b"IEND" if rest.is_empty() && length == 0 => break,
            _ => return Err(bad()),
        }
    }

    let mut decoder = png::Decoder::new(std::io::Cursor::new(raw));
    decoder.set_limits(png::Limits { bytes: 16 * 1024 * 1024 });
    let mut reader = decoder.read_info().map_err(|_| bad())?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    if w.max(h) > u32::from(DESKTOP_IMAGE_MAX_EDGE)
        || w.min(h) == 0
        || info.bit_depth != png::BitDepth::Eight
        || !matches!(info.color_type, png::ColorType::Rgba | png::ColorType::Rgb)
    {
        return Err(bad());
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(bad)?];
    reader.next_frame(&mut pixels).map_err(|_| bad())?;
    reader.finish().map_err(|_| bad())?;
    Ok((w as u16, h as u16))
}

fn invalid_image(msg: impl Into<String>) -> DesktopEngineError {
    DesktopEngineError::new(DesktopErrorCode::InvalidRequest, DesktopActionDisposition::NotDelivered, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_png(width: u32, height: u32, extra_chunk: Option<(&[u8; 4], &[u8])>) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            let mut writer = encoder.write_header().unwrap();
            if let Some((kind, data)) = extra_chunk {
                writer.write_chunk(png::chunk::ChunkType(*kind), data).unwrap();
            }
            writer.write_image_data(&vec![0; width as usize * height as usize * 4]).unwrap();
        }
        out
    }

    #[test]
    fn validates_clean_png_and_rejects_oversized_metadata_and_multiframe() {
        let clean = synthetic_png(800, 600, None);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&clean);
        let payload = serde_json::json!({
            "format": "png",
            "data": b64,
            "width": 800,
            "height": 600,
            "scale_factor": 2.0,
            "window_bounds": { "x": 10.0, "y": 20.0, "width": 400.0, "height": 300.0 }
        });
        let validated = parse_and_validate_screenshot(&payload).unwrap();
        assert_eq!((validated.width, validated.height), (800, 600));
        assert_eq!(validated.window_width, 400.0);

        let mut corrupt = clean.clone();
        let mid = corrupt.len() / 2;
        corrupt[mid] ^= 0x80;
        assert!(validate_png_bytes(&corrupt).is_err());
        assert!(validate_png_bytes(&clean[..clean.len() - 1]).is_err());

        // Reject >1600px edge
        let too_wide = synthetic_png(1601, 600, None);
        assert!(validate_png_bytes(&too_wide).is_err());

        // ImageIO can emit an EXIF block even when no properties were supplied.
        // Generate real PNG chunks with valid CRCs, including an empty TIFF directory.
        let text = synthetic_png(400, 300, Some((b"tEXt", b"Author\0secret")));
        assert!(validate_png_bytes(&text).is_err());
        let exif = synthetic_png(400, 300, Some((b"eXIf", b"II*\0\x08\0\0\0\0\0\0\0\0\0")));
        assert!(validate_png_bytes(&exif).is_err());

        // Reject animated multi-frame PNG (`acTL`)
        let animated = synthetic_png(400, 300, Some((b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0])));
        assert!(validate_png_bytes(&animated).is_err());

        // Reject declared dimension mismatch
        let bad_dims = serde_json::json!({
            "format": "png",
            "data": b64,
            "width": 640,
            "height": 480,
            "scale_factor": 2.0,
            "window_bounds": { "x": 10.0, "y": 20.0, "width": 400.0, "height": 300.0 }
        });
        assert!(parse_and_validate_screenshot(&bad_dims).is_err());
    }
}
