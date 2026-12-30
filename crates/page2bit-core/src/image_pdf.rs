//! Natural image page geometry (DPI/EXIF) and single-page PDF synthesis for
//! the viewer session.
//!
//! Unlike `image_input` (which lays images out on an A4 page for conversion),
//! viewer image pages use their natural size: pixels converted to PDF points
//! using metadata DPI (default 96), with EXIF orientation baked into the page
//! dimensions and pixels.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat};

use crate::error::{PdftoallError, Result};
use crate::image_input::{
    decode_gif, decode_tiff, encode_jpeg, flatten_on_white, image_error, serialize_pdf,
};

const DEFAULT_DPI: f64 = 96.0;
const MIN_DPI: f64 = 1.0;
const MAX_DPI: f64 = 10_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImagePageInfo {
    /// Oriented pixel width (swapped for EXIF orientations 5-8).
    pub width_px: u32,
    /// Oriented pixel height (swapped for EXIF orientations 5-8).
    pub height_px: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub dpi: f64,
    pub orientation: u32,
}

#[derive(Clone, Copy, Debug)]
struct FrameMeta {
    width: u32,
    height: u32,
    orientation: u32,
    dpi: Option<(f64, f64)>,
    /// Component count from the JPEG SOF marker (1 = gray, 3 = YCbCr/RGB,
    /// 4 = CMYK/YCCK); `None` for non-JPEG frames.
    jpeg_components: Option<u8>,
}

#[derive(Clone, Copy, Debug)]
struct TiffFrame {
    width: Option<u32>,
    height: Option<u32>,
    orientation: u32,
    dpi: Option<(f64, f64)>,
}

fn normalize_orientation(orientation: u32) -> u32 {
    if (1..=8).contains(&orientation) {
        orientation
    } else {
        1
    }
}

fn valid_dpi(value: f64) -> bool {
    value.is_finite() && (MIN_DPI..=MAX_DPI).contains(&value)
}

fn resolve_dpi(dpi: Option<(f64, f64)>) -> f64 {
    match dpi {
        Some((x, y)) => match (valid_dpi(x), valid_dpi(y)) {
            (true, true) => (x + y) / 2.0,
            (true, false) => x,
            (false, true) => y,
            (false, false) => DEFAULT_DPI,
        },
        None => DEFAULT_DPI,
    }
}

pub fn resolve_image_geometry(
    width_px: u32,
    height_px: u32,
    orientation: u32,
    dpi: Option<(f64, f64)>,
) -> ImagePageInfo {
    let orientation = normalize_orientation(orientation);
    let swap = (5..=8).contains(&orientation);
    let (width_px, height_px) = if swap {
        (height_px, width_px)
    } else {
        (width_px, height_px)
    };
    let dpi = resolve_dpi(dpi);
    ImagePageInfo {
        width_px,
        height_px,
        width_pt: f64::from(width_px) * 72.0 / dpi,
        height_pt: f64::from(height_px) * 72.0 / dpi,
        dpi,
        orientation,
    }
}

pub(crate) fn read_image_bytes(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).map_err(|err| image_error(err.to_string()))?;
    if raw.is_empty() {
        return Err(image_error("empty file"));
    }
    Ok(raw)
}

pub(crate) fn detect_format(raw: &[u8]) -> Result<ImageFormat> {
    image::guess_format(raw).map_err(|err| image_error(err.to_string()))
}

fn read_u16(data: &[u8], offset: usize, little: bool) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let bytes = data.get(offset..end)?;
    let pair = [bytes[0], bytes[1]];
    Some(if little {
        u16::from_le_bytes(pair)
    } else {
        u16::from_be_bytes(pair)
    })
}

fn read_u32(data: &[u8], offset: usize, little: bool) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes = data.get(offset..end)?;
    let quad = [bytes[0], bytes[1], bytes[2], bytes[3]];
    Some(if little {
        u32::from_le_bytes(quad)
    } else {
        u32::from_be_bytes(quad)
    })
}

fn read_be_u16(data: &[u8], offset: usize) -> Option<u16> {
    read_u16(data, offset, false)
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    read_u32(data, offset, false)
}

fn read_tiff_uint(
    data: &[u8],
    field_offset: usize,
    typ: u16,
    count: u32,
    little: bool,
) -> Option<u32> {
    if count == 0 {
        return None;
    }
    match typ {
        1 => data.get(field_offset).map(|&value| u32::from(value)),
        3 => {
            let offset = if count == 1 {
                field_offset
            } else {
                read_u32(data, field_offset, little)? as usize
            };
            read_u16(data, offset, little).map(u32::from)
        }
        4 => {
            let offset = if count == 1 {
                field_offset
            } else {
                read_u32(data, field_offset, little)? as usize
            };
            read_u32(data, offset, little)
        }
        _ => None,
    }
}

fn read_tiff_rational(
    data: &[u8],
    field_offset: usize,
    typ: u16,
    count: u32,
    little: bool,
) -> Option<f64> {
    if typ != 5 || count == 0 {
        return None;
    }
    let offset = read_u32(data, field_offset, little)? as usize;
    let numerator = read_u32(data, offset, little)?;
    let denominator = read_u32(data, offset.checked_add(4)?, little)?;
    if denominator == 0 {
        return None;
    }
    Some(f64::from(numerator) / f64::from(denominator))
}

fn tiff_dpi(x: Option<f64>, y: Option<f64>, unit: Option<u16>) -> Option<(f64, f64)> {
    if x.is_none() && y.is_none() {
        return None;
    }
    let scale = match unit {
        None | Some(2) => 1.0,
        Some(3) => 2.54,
        _ => return None,
    };
    Some((x.unwrap_or(0.0) * scale, y.unwrap_or(0.0) * scale))
}

fn parse_tiff_frames(data: &[u8]) -> Option<Vec<TiffFrame>> {
    if data.len() < 8 {
        return None;
    }
    let little = match &data[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_u16(data, 2, little)? != 42 {
        return None;
    }
    let mut offset = read_u32(data, 4, little)? as usize;
    let mut frames = Vec::new();
    let mut guard = 0usize;
    while offset != 0 {
        guard += 1;
        if guard > 10_000 {
            return None;
        }
        let count = usize::from(read_u16(data, offset, little)?);
        let entries = offset.checked_add(2)?;
        let next_field = entries.checked_add(count.checked_mul(12)?)?;
        let _ = read_u32(data, next_field, little)?;
        let mut width = None;
        let mut height = None;
        let mut orientation = 1u32;
        let mut x_resolution = None;
        let mut y_resolution = None;
        let mut resolution_unit = None;
        for index in 0..count {
            let entry = entries.checked_add(index.checked_mul(12)?)?;
            let tag = read_u16(data, entry, little)?;
            let typ = read_u16(data, entry.checked_add(2)?, little)?;
            let value_count = read_u32(data, entry.checked_add(4)?, little)?;
            let field = entry.checked_add(8)?;
            match tag {
                256 => width = read_tiff_uint(data, field, typ, value_count, little),
                257 => height = read_tiff_uint(data, field, typ, value_count, little),
                274 => {
                    orientation = normalize_orientation(
                        read_tiff_uint(data, field, typ, value_count, little).unwrap_or(1),
                    )
                }
                282 => x_resolution = read_tiff_rational(data, field, typ, value_count, little),
                283 => y_resolution = read_tiff_rational(data, field, typ, value_count, little),
                296 => {
                    resolution_unit = read_tiff_uint(data, field, typ, value_count, little)
                        .and_then(|value| u16::try_from(value).ok())
                }
                _ => {}
            }
        }
        frames.push(TiffFrame {
            width,
            height,
            orientation,
            dpi: tiff_dpi(x_resolution, y_resolution, resolution_unit),
        });
        offset = read_u32(data, next_field, little)? as usize;
    }
    if frames.is_empty() {
        None
    } else {
        Some(frames)
    }
}

fn strip_exif_prefix(data: &[u8]) -> &[u8] {
    data.strip_prefix(b"Exif\0\0").unwrap_or(data)
}

fn parse_png_meta(raw: &[u8]) -> Option<FrameMeta> {
    if !raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut pos = 8usize;
    let mut width = None;
    let mut height = None;
    let mut orientation = 1u32;
    let mut dpi = None;
    while pos.checked_add(8)? <= raw.len() {
        let len = read_be_u32(raw, pos)? as usize;
        let kind = raw.get(pos.checked_add(4)?..pos.checked_add(8)?)?;
        let data_start = pos.checked_add(8)?;
        let data_end = data_start.checked_add(len)?;
        let chunk_end = data_end.checked_add(4)?;
        if chunk_end > raw.len() {
            break;
        }
        let chunk = &raw[data_start..data_end];
        match kind {
            b"IHDR" if chunk.len() >= 8 => {
                width = read_be_u32(chunk, 0);
                height = read_be_u32(chunk, 4);
            }
            b"pHYs" if chunk.len() >= 9 && chunk[8] == 1 => {
                let x = f64::from(read_be_u32(chunk, 0)?) * 0.0254;
                let y = f64::from(read_be_u32(chunk, 4)?) * 0.0254;
                dpi = Some((x, y));
            }
            b"eXIf" => {
                if let Some(frame) = parse_tiff_frames(strip_exif_prefix(chunk))
                    .and_then(|frames| frames.into_iter().next())
                {
                    orientation = frame.orientation;
                    if dpi.is_none() {
                        dpi = frame.dpi;
                    }
                }
            }
            b"IEND" => break,
            _ => {}
        }
        pos = chunk_end;
    }
    let width = width?;
    let height = height?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(FrameMeta {
        width,
        height,
        orientation,
        dpi,
        jpeg_components: None,
    })
}

fn parse_jpeg_meta(raw: &[u8]) -> Option<FrameMeta> {
    if raw.len() < 4 || raw[0] != 0xFF || raw[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    let mut width = None;
    let mut height = None;
    let mut components = None;
    let mut jfif_dpi = None;
    let mut exif_seen = false;
    let mut exif_orientation = 1u32;
    let mut exif_dpi = None;
    while pos < raw.len() {
        if raw[pos] != 0xFF {
            return None;
        }
        while pos < raw.len() && raw[pos] == 0xFF {
            pos += 1;
        }
        if pos >= raw.len() {
            break;
        }
        let marker = raw[pos];
        pos += 1;
        match marker {
            0xD9 | 0xDA => break,
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            _ => {}
        }
        let len = usize::from(read_be_u16(raw, pos)?);
        if len < 2 {
            return None;
        }
        let payload_start = pos.checked_add(2)?;
        let segment_end = pos.checked_add(len)?;
        if segment_end > raw.len() {
            return None;
        }
        let payload = &raw[payload_start..segment_end];
        match marker {
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                if payload.len() >= 6 {
                    height = Some(u32::from(u16::from_be_bytes([payload[1], payload[2]])));
                    width = Some(u32::from(u16::from_be_bytes([payload[3], payload[4]])));
                    components = Some(payload[5]);
                }
            }
            0xE0 if payload.len() >= 12 && payload.starts_with(b"JFIF\0") => {
                let units = payload[7];
                let x = f64::from(u16::from_be_bytes([payload[8], payload[9]]));
                let y = f64::from(u16::from_be_bytes([payload[10], payload[11]]));
                let candidate = match units {
                    1 => Some((x, y)),
                    2 => Some((x * 2.54, y * 2.54)),
                    _ => None,
                };
                if jfif_dpi.is_none() {
                    jfif_dpi = candidate;
                }
            }
            0xE1 if !exif_seen && payload.starts_with(b"Exif\0\0") => {
                exif_seen = true;
                if let Some(frame) =
                    parse_tiff_frames(&payload[6..]).and_then(|frames| frames.into_iter().next())
                {
                    exif_orientation = frame.orientation;
                    exif_dpi = frame.dpi;
                }
            }
            _ => {}
        }
        pos = segment_end;
    }
    let width = width?;
    let height = height?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(FrameMeta {
        width,
        height,
        orientation: exif_orientation,
        dpi: exif_dpi.or(jfif_dpi),
        jpeg_components: components,
    })
}

fn generic_meta(raw: &[u8]) -> Result<FrameMeta> {
    let reader = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|err| image_error(err.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| image_error(err.to_string()))?;
    let (width, height) = decoder.dimensions();
    let orientation = decoder
        .orientation()
        .unwrap_or(Orientation::NoTransforms)
        .to_exif() as u32;
    Ok(FrameMeta {
        width,
        height,
        orientation: normalize_orientation(orientation),
        dpi: None,
        jpeg_components: None,
    })
}

fn frame_metas(raw: &[u8], format: ImageFormat) -> Result<Vec<FrameMeta>> {
    match format {
        ImageFormat::Png => {
            if let Some(meta) = parse_png_meta(raw) {
                Ok(vec![meta])
            } else {
                Ok(vec![generic_meta(raw)?])
            }
        }
        ImageFormat::Jpeg => {
            if let Some(meta) = parse_jpeg_meta(raw) {
                Ok(vec![meta])
            } else {
                Ok(vec![generic_meta(raw)?])
            }
        }
        ImageFormat::Tiff => {
            if let Some(frames) = parse_tiff_frames(raw) {
                let mut metas = Vec::with_capacity(frames.len());
                let mut valid = true;
                for frame in frames {
                    match (frame.width, frame.height) {
                        (Some(width), Some(height)) if width > 0 && height > 0 => {
                            metas.push(FrameMeta {
                                width,
                                height,
                                orientation: frame.orientation,
                                dpi: frame.dpi,
                                jpeg_components: None,
                            });
                        }
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
                if valid && !metas.is_empty() {
                    return Ok(metas);
                }
            }
            let frames = decode_tiff(raw)?;
            if frames.is_empty() {
                return Err(image_error("no frames found"));
            }
            Ok(frames
                .iter()
                .map(|frame| FrameMeta {
                    width: frame.width(),
                    height: frame.height(),
                    orientation: 1,
                    dpi: None,
                    jpeg_components: None,
                })
                .collect())
        }
        ImageFormat::Gif => {
            let frames = decode_gif(raw)?;
            if frames.is_empty() {
                return Err(image_error("no frames found"));
            }
            Ok(frames
                .iter()
                .map(|frame| FrameMeta {
                    width: frame.width(),
                    height: frame.height(),
                    orientation: 1,
                    dpi: None,
                    jpeg_components: None,
                })
                .collect())
        }
        _ => Ok(vec![generic_meta(raw)?]),
    }
}

/// Decode every frame without applying EXIF orientation; callers apply the
/// orientation from `ImagePageInfo`/`FrameMeta` once via `apply_exif_orientation`.
pub(crate) fn decode_frames_raw(raw: &[u8], format: ImageFormat) -> Result<Vec<DynamicImage>> {
    match format {
        ImageFormat::Gif => decode_gif(raw),
        ImageFormat::Tiff => decode_tiff(raw),
        _ => {
            let reader = image::ImageReader::new(Cursor::new(raw))
                .with_guessed_format()
                .map_err(|err| image_error(err.to_string()))?;
            let decoder = reader
                .into_decoder()
                .map_err(|err| image_error(err.to_string()))?;
            let frame =
                DynamicImage::from_decoder(decoder).map_err(|err| image_error(err.to_string()))?;
            Ok(vec![frame])
        }
    }
}

pub(crate) fn apply_exif_orientation(frame: &mut DynamicImage, orientation: u32) {
    if orientation <= 1 {
        return;
    }
    if let Ok(value) = u8::try_from(orientation) {
        if let Some(parsed) = Orientation::from_exif(value) {
            frame.apply_orientation(parsed);
        }
    }
}

pub fn image_page_infos(path: &Path) -> Result<Vec<ImagePageInfo>> {
    let raw = read_image_bytes(path)?;
    let format = detect_format(&raw)?;
    let metas = frame_metas(&raw, format)?;
    if metas.is_empty() {
        return Err(image_error("no frames found"));
    }
    Ok(metas
        .into_iter()
        .map(|meta| resolve_image_geometry(meta.width, meta.height, meta.orientation, meta.dpi))
        .collect())
}

fn single_page_pdf(
    jpeg: &[u8],
    color_space: &str,
    image_width: u32,
    image_height: u32,
    width_pt: f64,
    height_pt: f64,
) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::with_capacity(5);
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    objects.push(
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt:.4} {height_pt:.4}] \
             /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>"
        )
        .into_bytes(),
    );
    let content = format!("q {width_pt:.4} 0 0 {height_pt:.4} 0 0 cm /Im0 Do Q");
    objects.push(
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
        .into_bytes(),
    );
    let mut image = format!(
        "<< /Type /XObject /Subtype /Image /Width {image_width} /Height {image_height} \
         /ColorSpace {color_space} /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpeg.len()
    )
    .into_bytes();
    image.extend_from_slice(jpeg);
    image.extend_from_slice(b"\nendstream");
    objects.push(image);

    serialize_pdf(&objects)
}

fn verbatim_jpeg_color_space(
    format: ImageFormat,
    single_frame: bool,
    orientation: u32,
    meta: FrameMeta,
    frame: &DynamicImage,
) -> Option<&'static str> {
    if format != ImageFormat::Jpeg || !single_frame || orientation != 1 {
        return None;
    }
    // `image` converts 4-component CMYK/YCCK JPEGs to RGB8 during decoding,
    // but the raw stream remains 4-component CMYK. Only 1- and 3-component
    // JPEGs may be embedded verbatim with DeviceGray/DeviceRGB; other streams
    // are re-encoded from the decoded RGB pixels.
    match meta.jpeg_components {
        Some(1) if matches!(frame, DynamicImage::ImageLuma8(_)) => Some("/DeviceGray"),
        Some(3) if matches!(frame, DynamicImage::ImageRgb8(_)) => Some("/DeviceRGB"),
        _ => None,
    }
}

pub fn image_page_to_pdf(path: &Path, page_index: usize, out: &Path) -> Result<()> {
    let raw = read_image_bytes(path)?;
    let format = detect_format(&raw)?;
    let metas = frame_metas(&raw, format)?;
    let mut frames = decode_frames_raw(&raw, format)?;
    if page_index >= frames.len() || page_index >= metas.len() {
        return Err(PdftoallError::input(format!(
            "image frame index {page_index} out of range ({} frames)",
            frames.len()
        )));
    }
    let meta = metas[page_index];
    let orientation = normalize_orientation(meta.orientation);
    let single_frame = frames.len() == 1;
    let frame = &mut frames[page_index];
    let info = resolve_image_geometry(frame.width(), frame.height(), orientation, meta.dpi);

    let verbatim_color_space =
        verbatim_jpeg_color_space(format, single_frame, orientation, meta, frame);
    let (data, color_space, image_width, image_height) =
        if let Some(color_space) = verbatim_color_space {
            (raw.clone(), color_space, info.width_px, info.height_px)
        } else {
            apply_exif_orientation(frame, orientation);
            let image_width = frame.width();
            let image_height = frame.height();
            let rgb = flatten_on_white(frame);
            let jpeg = encode_jpeg(&rgb, 95)?;
            (jpeg, "/DeviceRGB", image_width, image_height)
        };
    let pdf = single_page_pdf(
        &data,
        color_space,
        image_width,
        image_height,
        info.width_pt,
        info.height_pt,
    );
    fs::write(out, pdf)
        .map_err(|err| PdftoallError::io(format!("cannot write image PDF: {err}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn png_crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
                crc = (crc >> 1) ^ mask;
            }
        }
        !crc
    }

    fn png_with_phys(width: u32, height: u32, ppu_x: u32, ppu_y: u32, unit: u8) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb([10, 20, 30]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        let mut png = cursor.into_inner();
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&9u32.to_be_bytes());
        chunk.extend_from_slice(b"pHYs");
        chunk.extend_from_slice(&ppu_x.to_be_bytes());
        chunk.extend_from_slice(&ppu_y.to_be_bytes());
        chunk.push(unit);
        let crc = png_crc32(&chunk[4..]);
        chunk.extend_from_slice(&crc.to_be_bytes());
        let insert_at = 8 + 4 + 4 + 13 + 4;
        png.splice(insert_at..insert_at, chunk);
        png
    }

    fn jpeg_with_dpi(width: u32, height: u32, dpi_x: u16, dpi_y: u16) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb([20, 140, 80]));
        let mut raw = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw, 90);
        encoder.encode_image(&image).unwrap();
        let mut payload = Vec::new();
        payload.extend_from_slice(b"JFIF\0");
        payload.push(1);
        payload.push(1);
        payload.push(1); // units: dots per inch
        payload.extend_from_slice(&dpi_x.to_be_bytes());
        payload.extend_from_slice(&dpi_y.to_be_bytes());
        payload.push(0);
        payload.push(0);
        let mut segment = Vec::new();
        segment.extend_from_slice(&[0xFF, 0xE0]);
        segment.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        segment.extend_from_slice(&payload);
        let mut out = Vec::with_capacity(raw.len() + segment.len());
        out.extend_from_slice(&raw[..2]);
        out.extend_from_slice(&segment);
        out.extend_from_slice(&raw[2..]);
        out
    }

    #[test]
    fn resolve_image_geometry_swaps_oriented_dimensions() {
        let info = resolve_image_geometry(320, 160, 6, Some((200.0, 200.0)));
        assert_eq!((info.width_px, info.height_px), (160, 320));
        assert!((info.width_pt - 57.6).abs() < 1e-9);
        assert!((info.height_pt - 115.2).abs() < 1e-9);
        assert!((info.dpi - 200.0).abs() < 1e-9);
        assert_eq!(info.orientation, 6);
    }

    #[test]
    fn resolve_image_geometry_falls_back_to_96_dpi() {
        assert_eq!(resolve_image_geometry(100, 50, 1, None).dpi, 96.0);
        assert_eq!(
            resolve_image_geometry(100, 50, 1, Some((0.0, 0.0))).dpi,
            96.0
        );
        assert_eq!(
            resolve_image_geometry(100, 50, 1, Some((f64::NAN, -3.0))).dpi,
            96.0
        );
        assert_eq!(
            resolve_image_geometry(100, 50, 1, Some((20000.0, 20000.0))).dpi,
            96.0
        );
        assert!((resolve_image_geometry(100, 50, 1, Some((144.0, 72.0))).dpi - 108.0).abs() < 1e-9);
    }

    #[test]
    fn image_page_infos_reads_png_phys_dpi() {
        let tmp = tempfile::tempdir().unwrap();
        let png = tmp.path().join("dpi.png");
        fs::write(&png, png_with_phys(64, 32, 5669, 5669, 1)).unwrap();
        let infos = image_page_infos(&png).unwrap();
        assert_eq!(infos.len(), 1);
        let info = &infos[0];
        assert!(
            (info.dpi - 5669.0 * 0.0254).abs() < 1e-6,
            "dpi {}",
            info.dpi
        );
        assert!((info.dpi - 144.0).abs() < 0.05, "dpi {}", info.dpi);
        assert!((info.width_pt - 64.0 * 72.0 / info.dpi).abs() < 1e-6);
        assert!((info.height_pt - 32.0 * 72.0 / info.dpi).abs() < 1e-6);
    }

    #[test]
    fn image_page_infos_reads_jpeg_jfif_dpi() {
        let tmp = tempfile::tempdir().unwrap();
        let jpg = tmp.path().join("dpi.jpg");
        fs::write(&jpg, jpeg_with_dpi(80, 40, 300, 300)).unwrap();
        let infos = image_page_infos(&jpg).unwrap();
        assert_eq!(infos.len(), 1);
        let info = &infos[0];
        assert!((info.dpi - 300.0).abs() < 1e-9, "dpi {}", info.dpi);
        assert!((info.width_pt - 19.2).abs() < 1e-6);
        assert!((info.height_pt - 9.6).abs() < 1e-6);
    }

    #[test]
    fn image_page_infos_reads_tiff_resolution_dpi() {
        let tmp = tempfile::tempdir().unwrap();
        let tif = tmp.path().join("dpi.tiff");
        {
            let file = fs::File::create(&tif).unwrap();
            let mut encoder = tiff::encoder::TiffEncoder::new(file).unwrap();
            let mut image = encoder
                .new_image::<tiff::encoder::colortype::RGB8>(100, 50)
                .unwrap();
            image.resolution(
                tiff::tags::ResolutionUnit::Inch,
                tiff::encoder::Rational { n: 200, d: 1 },
            );
            let pixels = vec![255u8; 100 * 50 * 3];
            image.write_data(&pixels).unwrap();
        }
        let infos = image_page_infos(&tif).unwrap();
        assert_eq!(infos.len(), 1);
        let info = &infos[0];
        assert!((info.dpi - 200.0).abs() < 1e-9, "dpi {}", info.dpi);
        assert!((info.width_pt - 36.0).abs() < 1e-6);
        assert!((info.height_pt - 18.0).abs() < 1e-6);
    }

    fn minimal_jpeg_header(components: u8, width: u16, height: u16) -> Vec<u8> {
        let payload_len = 6 + 3 * usize::from(components);
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xC0];
        out.extend_from_slice(&((payload_len + 2) as u16).to_be_bytes());
        out.push(8);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.push(components);
        out.extend(std::iter::repeat_n(0u8, 3 * usize::from(components)));
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    #[test]
    fn parse_jpeg_meta_records_sof_component_count() {
        for components in [1u8, 3, 4] {
            let meta = parse_jpeg_meta(&minimal_jpeg_header(components, 120, 80)).unwrap();
            assert_eq!(meta.width, 120);
            assert_eq!(meta.height, 80);
            assert_eq!(meta.jpeg_components, Some(components));
        }
        assert!(parse_jpeg_meta(&minimal_jpeg_header(3, 0, 80)).is_none());
    }

    #[test]
    fn verbatim_jpeg_allows_only_1_or_3_sof_components() {
        let rgb = DynamicImage::ImageRgb8(image::RgbImage::new(2, 2));
        let gray = DynamicImage::ImageLuma8(image::GrayImage::new(2, 2));
        let meta_with = |components: Option<u8>| FrameMeta {
            width: 2,
            height: 2,
            orientation: 1,
            dpi: None,
            jpeg_components: components,
        };
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 1, meta_with(Some(3)), &rgb),
            Some("/DeviceRGB")
        );
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 1, meta_with(Some(1)), &gray),
            Some("/DeviceGray")
        );
        // 4-component CMYK/YCCK decoded to RGB must be re-encoded, not embedded
        // as DeviceRGB over a 4-component stream.
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 1, meta_with(Some(4)), &rgb),
            None
        );
        // Missing SOF component count, rotation, multi-frame, non-JPEG, or a
        // decoded color that does not match the SOF count also disallow it.
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 1, meta_with(None), &rgb),
            None
        );
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 6, meta_with(Some(3)), &rgb),
            None
        );
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, false, 1, meta_with(Some(3)), &rgb),
            None
        );
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Png, true, 1, meta_with(Some(3)), &rgb),
            None
        );
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 1, meta_with(Some(1)), &rgb),
            None
        );
        assert_eq!(
            verbatim_jpeg_color_space(ImageFormat::Jpeg, true, 1, meta_with(Some(3)), &gray),
            None
        );
    }
}
