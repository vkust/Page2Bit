//! Core page rendering, text extraction/search, region render and page image
//! export for the viewer session.
//!
//! All in-process PDFium calls happen synchronously on the caller's thread.
//! Coordinates in text bboxes, search hits and render clip rectangles are in
//! final displayed page space (top-left origin, pt, dimensions swapped for
//! 90/270 rotations); `rotation_deg` is the absolute final clockwise rotation
//! applied to the unrotated source page.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, RgbaImage};
use pdfium_render::prelude::{
    PdfDocument, PdfPage, PdfPageRenderRotation, PdfRenderConfig, Pdfium,
};

use crate::error::{PdftoallError, Result};
use crate::image_input::{decode_gif, decode_tiff, encode_jpeg, image_error};
use crate::image_pdf::{image_page_infos, ImagePageInfo};
use crate::page_set::{PageSet, SourceKind};

/// Maximum distance from a line's running baseline for a glyph to join it.
const MAX_LINE_BASELINE_TOLERANCE: f64 = 8.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedPage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PdfGlyph {
    pub text: String,
    pub bbox: [f64; 4],
    pub line: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageText {
    pub text: String,
    pub glyphs: Vec<PdfGlyph>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExportScale {
    Original,
    Dpi(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageExportFormat {
    Png,
    Jpeg,
}

fn normalize_rotation(rotation_deg: i32) -> Result<i32> {
    if rotation_deg % 90 != 0 {
        return Err(PdftoallError::value(format!(
            "page rotation must be a multiple of 90 degrees, got {rotation_deg}"
        )));
    }
    Ok(rotation_deg.rem_euclid(360))
}

fn validate_scale(scale: f32) -> Result<()> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(PdftoallError::value(format!(
            "render scale must be a positive finite number, got {scale}"
        )));
    }
    Ok(())
}

fn pdf_rotation_degrees(rotation: PdfPageRenderRotation) -> i32 {
    match rotation {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 90,
        PdfPageRenderRotation::Degrees180 => 180,
        PdfPageRenderRotation::Degrees270 => 270,
    }
}

fn pdfium_rotation(rotation: i32) -> PdfPageRenderRotation {
    match rotation.rem_euclid(360) {
        90 => PdfPageRenderRotation::Degrees90,
        180 => PdfPageRenderRotation::Degrees180,
        270 => PdfPageRenderRotation::Degrees270,
        _ => PdfPageRenderRotation::None,
    }
}

/// Output pixel size for a pt length: `ceil(size_pt * scale)`, tolerating
/// floating-point noise just above an integer (e.g. DPI round-trips).
fn scaled_dim(size_pt: f64, scale: f32) -> Result<usize> {
    let raw = size_pt * f64::from(scale);
    if !raw.is_finite() || raw <= 0.0 {
        return Err(PdftoallError::value(
            "render size must be positive and finite",
        ));
    }
    let nearest = raw.round();
    let tolerance = 1e-5 * raw.max(1.0);
    let pixels = if (raw - nearest).abs() <= tolerance {
        nearest
    } else {
        raw.ceil()
    };
    if !pixels.is_finite() || pixels <= 0.0 || pixels > f64::from(i32::MAX) {
        return Err(PdftoallError::value(format!(
            "render size {pixels} is out of range"
        )));
    }
    Ok(pixels as usize)
}

fn validate_clip(clip_pt: Option<[f64; 4]>, page_w: f64, page_h: f64) -> Result<Option<[f64; 4]>> {
    let Some(clip) = clip_pt else {
        return Ok(None);
    };
    let [x0, y0, x1, y1] = clip;
    if !clip.iter().all(|value| value.is_finite()) {
        return Err(PdftoallError::value(
            "clip rectangle must have finite coordinates",
        ));
    }
    if x1 <= x0 || y1 <= y0 {
        return Err(PdftoallError::value(format!(
            "invalid clip rectangle [{x0}, {y0}, {x1}, {y1}]"
        )));
    }
    let cx0 = x0.clamp(0.0, page_w);
    let cy0 = y0.clamp(0.0, page_h);
    let cx1 = x1.clamp(0.0, page_w);
    let cy1 = y1.clamp(0.0, page_h);
    if cx1 <= cx0 || cy1 <= cy0 {
        return Err(PdftoallError::value(
            "clip rectangle is empty after clamping to page bounds",
        ));
    }
    Ok(Some([cx0, cy0, cx1, cy1]))
}

/// Rotate a top-left-origin box clockwise around a `width x height` page.
fn rotate_box_cw(rotation: i32, width: f64, height: f64, bbox: [f64; 4]) -> [f64; 4] {
    let [x0, y0, x1, y1] = bbox;
    match rotation {
        90 => [height - y1, x0, height - y0, x1],
        180 => [width - x1, height - y1, width - x0, height - y0],
        270 => [y0, width - x1, y1, width - x0],
        _ => bbox,
    }
}

/// Rotate a top-left-origin point clockwise around a `width x height` page.
fn rotate_point_cw(rotation: i32, width: f64, height: f64, x: f64, y: f64) -> (f64, f64) {
    match rotation {
        90 => (height - y, x),
        180 => (width - x, height - y),
        270 => (y, width - x),
        _ => (x, y),
    }
}

fn crop_rgba(
    rgba: &[u8],
    full_w: usize,
    full_h: usize,
    display_w_pt: f64,
    display_h_pt: f64,
    clip: [f64; 4],
    scale: f32,
) -> Result<RenderedPage> {
    let [cx0, cy0, cx1, cy1] = clip;
    let out_w = scaled_dim(cx1 - cx0, scale)?;
    let out_h = scaled_dim(cy1 - cy0, scale)?;
    let total = out_w
        .checked_mul(out_h)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| PdftoallError::value("clip render size is too large"))?;
    let mut out = vec![255u8; total];
    let ratio_x = full_w as f64 / display_w_pt;
    let ratio_y = full_h as f64 / display_h_pt;
    let start_x = ((cx0 * ratio_x).round() as usize).min(full_w);
    let start_y = ((cy0 * ratio_y).round() as usize).min(full_h);
    let copy_w = out_w.min(full_w.saturating_sub(start_x));
    let copy_h = out_h.min(full_h.saturating_sub(start_y));
    if copy_w > 0 && copy_h > 0 {
        let row_bytes = copy_w * 4;
        for row in 0..copy_h {
            let source_start = ((start_y + row) * full_w + start_x) * 4;
            let target_start = row * out_w * 4;
            out[target_start..target_start + row_bytes]
                .copy_from_slice(&rgba[source_start..source_start + row_bytes]);
        }
    }
    Ok(RenderedPage {
        width: out_w,
        height: out_h,
        rgba: out,
    })
}

struct PdfPageGeometry {
    raw_width: f64,
    raw_height: f64,
    display_width: f64,
    display_height: f64,
    intrinsic: i32,
}

fn pdf_page_geometry(page: &PdfPage<'_>, rotation_deg: i32) -> PdfPageGeometry {
    let intrinsic = page.rotation().map(pdf_rotation_degrees).unwrap_or(0);
    // PDFium reports dimensions with the intrinsic /Rotate already applied.
    let width = f64::from(page.width().value);
    let height = f64::from(page.height().value);
    let (raw_width, raw_height) = if intrinsic == 90 || intrinsic == 270 {
        (height, width)
    } else {
        (width, height)
    };
    let (display_width, display_height) = if rotation_deg == 90 || rotation_deg == 270 {
        (raw_height, raw_width)
    } else {
        (raw_width, raw_height)
    };
    PdfPageGeometry {
        raw_width,
        raw_height,
        display_width,
        display_height,
        intrinsic,
    }
}

fn fetch_pdf_page<'a>(doc: &'a PdfDocument<'_>, page_index: usize) -> Result<PdfPage<'a>> {
    let page_count = doc.pages().len();
    if page_index >= page_count as usize {
        return Err(PdftoallError::value(format!(
            "page index {page_index} out of range ({page_count} pages)"
        )));
    }
    let page_index_i32 = i32::try_from(page_index)
        .map_err(|_| PdftoallError::value(format!("page index {page_index} is out of range")))?;
    doc.pages().get(page_index_i32).map_err(|err| {
        PdftoallError::input(format!("cannot read PDF page {}: {err}", page_index + 1))
    })
}

pub fn render_pdf_page(
    doc: &PdfDocument<'_>,
    page_index: usize,
    rotation_deg: i32,
    scale: f32,
    clip_pt: Option<[f64; 4]>,
) -> Result<RenderedPage> {
    let rotation = normalize_rotation(rotation_deg)?;
    validate_scale(scale)?;
    let page = fetch_pdf_page(doc, page_index)?;
    let geometry = pdf_page_geometry(&page, rotation);
    let clip = validate_clip(clip_pt, geometry.display_width, geometry.display_height)?;
    let full_w = scaled_dim(geometry.display_width, scale)?;
    let full_h = scaled_dim(geometry.display_height, scale)?;
    full_w
        .checked_mul(full_h)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| PdftoallError::value("render size is too large"))?;
    let extra = (rotation - geometry.intrinsic).rem_euclid(360);
    let config = PdfRenderConfig::new()
        .set_fixed_size(full_w as i32, full_h as i32)
        .rotate(pdfium_rotation(extra), false);
    let bitmap = page.render_with_config(&config).map_err(|err| {
        PdftoallError::input(format!("cannot render PDF page {}: {err}", page_index + 1))
    })?;
    let rendered_width = bitmap.width() as usize;
    let rendered_height = bitmap.height() as usize;
    let rgba = bitmap.as_rgba_bytes();
    drop(bitmap);
    if rendered_width != full_w || rendered_height != full_h || rgba.len() != full_w * full_h * 4 {
        return Err(PdftoallError::input(format!(
            "rendered bitmap has unexpected size {rendered_width}x{rendered_height} ({} bytes), expected {full_w}x{full_h}",
            rgba.len()
        )));
    }
    match clip {
        None => Ok(RenderedPage {
            width: full_w,
            height: full_h,
            rgba,
        }),
        Some(clip) => crop_rgba(
            &rgba,
            full_w,
            full_h,
            geometry.display_width,
            geometry.display_height,
            clip,
            scale,
        ),
    }
}

fn decode_image_frame(path: &Path, page_index: usize) -> Result<(DynamicImage, ImagePageInfo)> {
    let infos = image_page_infos(path)?;
    if page_index >= infos.len() {
        return Err(PdftoallError::value(format!(
            "image page index {page_index} out of range ({} pages)",
            infos.len()
        )));
    }
    let info = infos[page_index];
    let raw = fs::read(path).map_err(|err| image_error(err.to_string()))?;
    if raw.is_empty() {
        return Err(image_error("empty file"));
    }
    let format = image::guess_format(&raw).map_err(|err| image_error(err.to_string()))?;
    let mut frames: Vec<DynamicImage> = match format {
        ImageFormat::Gif => decode_gif(&raw)?,
        ImageFormat::Tiff => decode_tiff(&raw)?,
        _ => {
            let reader = image::ImageReader::new(Cursor::new(&raw))
                .with_guessed_format()
                .map_err(|err| image_error(err.to_string()))?;
            let decoder = reader
                .into_decoder()
                .map_err(|err| image_error(err.to_string()))?;
            let frame =
                DynamicImage::from_decoder(decoder).map_err(|err| image_error(err.to_string()))?;
            vec![frame]
        }
    };
    if page_index >= frames.len() {
        return Err(PdftoallError::value(format!(
            "image page index {page_index} out of range ({} frames)",
            frames.len()
        )));
    }
    let frame = &mut frames[page_index];
    if info.orientation > 1 {
        if let Ok(value) = u8::try_from(info.orientation) {
            if let Some(orientation) = Orientation::from_exif(value) {
                frame.apply_orientation(orientation);
            }
        }
    }
    Ok((frames.swap_remove(page_index), info))
}

pub fn render_image_page(
    path: &Path,
    page_index: usize,
    rotation_deg: i32,
    scale: f32,
    clip_pt: Option<[f64; 4]>,
) -> Result<RenderedPage> {
    let rotation = normalize_rotation(rotation_deg)?;
    validate_scale(scale)?;
    let (frame, info) = decode_image_frame(path, page_index)?;
    let (display_w, display_h) = if rotation == 90 || rotation == 270 {
        (info.height_pt, info.width_pt)
    } else {
        (info.width_pt, info.height_pt)
    };
    let clip = validate_clip(clip_pt, display_w, display_h)?;
    let base_w = scaled_dim(info.width_pt, scale)?;
    let base_h = scaled_dim(info.height_pt, scale)?;
    base_w
        .checked_mul(base_h)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| PdftoallError::value("render size is too large"))?;
    let rgba_frame = frame.to_rgba8();
    let resized = if rgba_frame.width() as usize == base_w && rgba_frame.height() as usize == base_h
    {
        rgba_frame
    } else {
        image::imageops::resize(
            &rgba_frame,
            base_w as u32,
            base_h as u32,
            image::imageops::FilterType::Triangle,
        )
    };
    let rotated = match rotation {
        90 => image::imageops::rotate90(&resized),
        180 => image::imageops::rotate180(&resized),
        270 => image::imageops::rotate270(&resized),
        _ => resized,
    };
    let full_w = rotated.width() as usize;
    let full_h = rotated.height() as usize;
    let expected_w = scaled_dim(display_w, scale)?;
    let expected_h = scaled_dim(display_h, scale)?;
    if full_w != expected_w || full_h != expected_h {
        return Err(PdftoallError::input(format!(
            "rendered image size {full_w}x{full_h} does not match expected {expected_w}x{expected_h}"
        )));
    }
    let rgba = rotated.into_raw();
    match clip {
        None => Ok(RenderedPage {
            width: full_w,
            height: full_h,
            rgba,
        }),
        Some(clip) => crop_rgba(&rgba, full_w, full_h, display_w, display_h, clip, scale),
    }
}

struct RawGlyph {
    text: String,
    bbox: [f64; 4],
    baseline_x: f64,
    baseline_y: f64,
    size: f64,
    angle: i32,
}

struct DisplayedGlyph {
    text: String,
    bbox: [f64; 4],
}

fn snap_angle(angle: f64) -> i32 {
    if !angle.is_finite() {
        return 0;
    }
    let normalized = angle.rem_euclid(360.0);
    let snapped = (normalized / 90.0).round() * 90.0;
    if (normalized - snapped).abs() <= 20.0 {
        (snapped as i32).rem_euclid(360)
    } else {
        90
    }
}

fn extract_raw_glyphs(page: &PdfPage<'_>, raw_height: f64) -> Result<Vec<RawGlyph>> {
    let text = page
        .text()
        .map_err(|err| PdftoallError::input(format!("cannot extract page text: {err}")))?;
    let mut glyphs = Vec::new();
    for ch in text.chars().iter() {
        let Some(unicode) = ch.unicode_char() else {
            continue;
        };
        if matches!(unicode, '\r' | '\n' | '\0') {
            continue;
        }
        let Ok(rect) = ch.loose_bounds().or_else(|_| ch.tight_bounds()) else {
            continue;
        };
        let left = f64::from(rect.left().value);
        let right = f64::from(rect.right().value);
        let bottom = f64::from(rect.bottom().value);
        let top = f64::from(rect.top().value);
        if ![left, right, bottom, top]
            .iter()
            .all(|value| value.is_finite())
        {
            continue;
        }
        let x0 = left.min(right);
        let x1 = left.max(right);
        let y0 = raw_height - top.max(bottom);
        let y1 = raw_height - top.min(bottom);
        let mut size = f64::from(ch.scaled_font_size().value);
        if !size.is_finite() || size <= 0.0 {
            size = (y1 - y0).max(1.0);
        }
        let (origin_x, origin_y) = match ch.origin() {
            Ok((x, y)) => (f64::from(x.value), f64::from(y.value)),
            Err(_) => (f64::NAN, f64::NAN),
        };
        let margin = 4.0 * size + 4.0;
        let origin_valid = origin_x.is_finite()
            && origin_y.is_finite()
            && origin_x >= x0 - margin
            && origin_x <= x1 + margin
            && origin_y >= y0 - margin
            && origin_y <= y1 + margin;
        let (baseline_x, baseline_y) = if origin_valid {
            (origin_x, raw_height - origin_y)
        } else {
            (x0, y1 - 0.2 * size)
        };
        let angle = ch
            .angle_degrees()
            .map(|value| snap_angle(f64::from(value)))
            .unwrap_or(0);
        glyphs.push(RawGlyph {
            text: unicode.to_string(),
            bbox: [x0, y0, x1, y1],
            baseline_x,
            baseline_y,
            size,
            angle,
        });
    }
    Ok(glyphs)
}

struct TextLine {
    baseline: f64,
    max_size: f64,
    glyphs: Vec<RawGlyph>,
}

fn line_tolerance(size: f64) -> f64 {
    if size.is_finite() && size > 0.0 {
        (size * 0.35).clamp(2.0, MAX_LINE_BASELINE_TOLERANCE)
    } else {
        2.0
    }
}

fn group_horizontal_lines(mut glyphs: Vec<RawGlyph>) -> Vec<Vec<RawGlyph>> {
    glyphs.sort_by(|a, b| {
        a.baseline_y
            .partial_cmp(&b.baseline_y)
            .unwrap_or(Ordering::Equal)
            .then(a.bbox[0].partial_cmp(&b.bbox[0]).unwrap_or(Ordering::Equal))
    });
    let mut lines: Vec<TextLine> = Vec::new();
    for glyph in glyphs {
        if let Some(last) = lines.last_mut() {
            let tolerance = line_tolerance(last.max_size.max(glyph.size));
            if (glyph.baseline_y - last.baseline).abs() <= tolerance {
                let count = last.glyphs.len() as f64;
                last.baseline = (last.baseline * count + glyph.baseline_y) / (count + 1.0);
                last.max_size = last.max_size.max(glyph.size);
                last.glyphs.push(glyph);
                continue;
            }
        }
        lines.push(TextLine {
            baseline: glyph.baseline_y,
            max_size: glyph.size,
            glyphs: vec![glyph],
        });
    }
    lines
        .into_iter()
        .map(|mut line| {
            let reverse = line
                .glyphs
                .iter()
                .find(|glyph| !glyph.text.trim().is_empty())
                .map(|glyph| glyph.angle == 180)
                .unwrap_or(false);
            if reverse {
                line.glyphs
                    .sort_by(|a, b| b.bbox[0].partial_cmp(&a.bbox[0]).unwrap_or(Ordering::Equal));
            } else {
                line.glyphs
                    .sort_by(|a, b| a.bbox[0].partial_cmp(&b.bbox[0]).unwrap_or(Ordering::Equal));
            }
            line.glyphs
        })
        .collect()
}

fn build_displayed_lines(
    raw: Vec<RawGlyph>,
    rotation: i32,
    raw_w: f64,
    raw_h: f64,
) -> Vec<Vec<DisplayedGlyph>> {
    if raw.is_empty() {
        return Vec::new();
    }
    let horizontal_count = raw
        .iter()
        .filter(|glyph| !glyph.text.trim().is_empty() && matches!(glyph.angle, 0 | 180))
        .count();
    let vertical_count = raw
        .iter()
        .filter(|glyph| !glyph.text.trim().is_empty() && matches!(glyph.angle, 90 | 270))
        .count();
    if horizontal_count >= vertical_count {
        // Group in the unrotated page frame so text lines stay readable for
        // any view rotation, then map glyph boxes into displayed coordinates.
        group_horizontal_lines(raw)
            .into_iter()
            .map(|line| {
                line.into_iter()
                    .map(|glyph| DisplayedGlyph {
                        text: glyph.text,
                        bbox: rotate_box_cw(rotation, raw_w, raw_h, glyph.bbox),
                    })
                    .collect()
            })
            .collect()
    } else {
        // Text authored sideways (typical /Rotate pages): rotate glyphs into
        // displayed space first, where they become horizontal lines.
        let mapped: Vec<RawGlyph> = raw
            .into_iter()
            .map(|glyph| {
                let bbox = rotate_box_cw(rotation, raw_w, raw_h, glyph.bbox);
                let (baseline_x, baseline_y) =
                    rotate_point_cw(rotation, raw_w, raw_h, glyph.baseline_x, glyph.baseline_y);
                RawGlyph {
                    text: glyph.text,
                    bbox,
                    baseline_x,
                    baseline_y,
                    size: glyph.size,
                    angle: 0,
                }
            })
            .collect();
        group_horizontal_lines(mapped)
            .into_iter()
            .map(|line| {
                line.into_iter()
                    .map(|glyph| DisplayedGlyph {
                        text: glyph.text,
                        bbox: glyph.bbox,
                    })
                    .collect()
            })
            .collect()
    }
}

pub fn page_text(doc: &PdfDocument<'_>, page_index: usize, rotation_deg: i32) -> Result<PageText> {
    let rotation = normalize_rotation(rotation_deg)?;
    let page = fetch_pdf_page(doc, page_index)?;
    let geometry = pdf_page_geometry(&page, rotation);
    let raw = extract_raw_glyphs(&page, geometry.raw_height)?;
    drop(page);
    let lines = build_displayed_lines(raw, rotation, geometry.raw_width, geometry.raw_height);
    let mut text_lines = Vec::with_capacity(lines.len());
    let mut glyphs = Vec::new();
    for (line_index, line) in lines.into_iter().enumerate() {
        let mut line_text = String::new();
        for glyph in line {
            line_text.push_str(&glyph.text);
            glyphs.push(PdfGlyph {
                text: glyph.text,
                bbox: glyph.bbox,
                line: line_index,
            });
        }
        text_lines.push(line_text);
    }
    Ok(PageText {
        text: text_lines.join("\n"),
        glyphs,
    })
}

pub fn search_page(text: &PageText, query: &str, case_sensitive: bool) -> Vec<[f64; 4]> {
    if query.is_empty() {
        return Vec::new();
    }
    let fold = |value: &str| -> Vec<char> {
        if case_sensitive {
            value.chars().collect()
        } else {
            value.to_lowercase().chars().collect()
        }
    };
    let query_chars = fold(query);
    if query_chars.is_empty() {
        return Vec::new();
    }
    let mut lines: BTreeMap<usize, Vec<&PdfGlyph>> = BTreeMap::new();
    for glyph in &text.glyphs {
        lines.entry(glyph.line).or_default().push(glyph);
    }
    let mut hits = Vec::new();
    for glyphs in lines.values() {
        let mut chars: Vec<char> = Vec::new();
        let mut owners: Vec<usize> = Vec::new();
        for (index, glyph) in glyphs.iter().enumerate() {
            for ch in fold(&glyph.text) {
                chars.push(ch);
                owners.push(index);
            }
        }
        if query_chars.len() > chars.len() {
            continue;
        }
        let mut position = 0usize;
        while position + query_chars.len() <= chars.len() {
            if chars[position..position + query_chars.len()] == query_chars[..] {
                let mut bbox = [
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ];
                for &owner in &owners[position..position + query_chars.len()] {
                    let glyph_bbox = glyphs[owner].bbox;
                    bbox[0] = bbox[0].min(glyph_bbox[0]);
                    bbox[1] = bbox[1].min(glyph_bbox[1]);
                    bbox[2] = bbox[2].max(glyph_bbox[2]);
                    bbox[3] = bbox[3].max(glyph_bbox[3]);
                }
                if bbox.iter().all(|value| value.is_finite()) {
                    hits.push(bbox);
                }
                position += query_chars.len();
            } else {
                position += 1;
            }
        }
    }
    hits
}

fn export_extension(format: ImageExportFormat) -> &'static str {
    match format {
        ImageExportFormat::Png => "png",
        ImageExportFormat::Jpeg => "jpg",
    }
}

/// Substitute `{name}` and `{n}` in a single pass so tokens inside the source
/// stem are not expanded a second time.
fn apply_export_pattern(pattern: &str, name: &str, n: usize) -> String {
    let mut out = String::with_capacity(pattern.len() + name.len());
    let mut rest = pattern;
    while let Some(index) = rest.find('{') {
        out.push_str(&rest[..index]);
        let after = &rest[index..];
        if let Some(remaining) = after.strip_prefix("{name}") {
            out.push_str(name);
            rest = remaining;
        } else if let Some(remaining) = after.strip_prefix("{n}") {
            out.push_str(&n.to_string());
            rest = remaining;
        } else {
            out.push('{');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Returns `None` for `Original`, or the fixed pixels-per-pt factor for `Dpi`.
fn export_scale_factor(scale: ExportScale) -> Result<Option<f32>> {
    match scale {
        ExportScale::Original => Ok(None),
        ExportScale::Dpi(dpi) => {
            if !dpi.is_finite() || !(72.0..=600.0).contains(&dpi) {
                return Err(PdftoallError::value(format!(
                    "export DPI must be between 72 and 600, got {dpi}"
                )));
            }
            Ok(Some(dpi / 72.0))
        }
    }
}

fn encode_png(rendered: &RenderedPage) -> Result<Vec<u8>> {
    let width = u32::try_from(rendered.width)
        .map_err(|_| PdftoallError::value("rendered image is too large"))?;
    let height = u32::try_from(rendered.height)
        .map_err(|_| PdftoallError::value("rendered image is too large"))?;
    let image = RgbaImage::from_raw(width, height, rendered.rgba.clone())
        .ok_or_else(|| PdftoallError::io("rendered page buffer size mismatch"))?;
    let mut cursor = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|err| PdftoallError::io(format!("cannot encode PNG: {err}")))?;
    Ok(cursor.into_inner())
}

fn encode_jpeg_rendered(rendered: &RenderedPage) -> Result<Vec<u8>> {
    let mut rgb = Vec::with_capacity(rendered.width * rendered.height * 3);
    for pixel in rendered.rgba.as_chunks::<4>().0 {
        let alpha = u32::from(pixel[3]);
        let blend = |channel: u8| -> u8 {
            ((u32::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8
        };
        rgb.push(blend(pixel[0]));
        rgb.push(blend(pixel[1]));
        rgb.push(blend(pixel[2]));
    }
    let width = u32::try_from(rendered.width)
        .map_err(|_| PdftoallError::value("rendered image is too large"))?;
    let height = u32::try_from(rendered.height)
        .map_err(|_| PdftoallError::value("rendered image is too large"))?;
    let image = image::RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| PdftoallError::io("rendered page buffer size mismatch"))?;
    encode_jpeg(&image, 90)
}

fn write_export_temp(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::Builder::new()
        .prefix(".page2bit-export-")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|err| {
            PdftoallError::io(format!(
                "cannot create temporary file in {}: {err}",
                dir.display()
            ))
        })?;
    temp.write_all(bytes)
        .map_err(|err| PdftoallError::io(format!("cannot write image export: {err}")))?;
    temp.flush()
        .map_err(|err| PdftoallError::io(format!("cannot write image export: {err}")))?;
    temp.as_file()
        .sync_all()
        .map_err(|err| PdftoallError::io(format!("cannot flush image export: {err}")))?;
    Ok(temp)
}

pub fn export_page_images(
    set: &PageSet,
    indices: &[usize],
    scale: ExportScale,
    format: ImageExportFormat,
    out_dir: &Path,
    pattern: &str,
) -> Result<Vec<PathBuf>> {
    if indices.is_empty() {
        return Err(PdftoallError::value("page selection is empty"));
    }
    let fixed_scale = export_scale_factor(scale)?;
    if pattern.trim().is_empty() {
        return Err(PdftoallError::value("export file name pattern is empty"));
    }
    for &index in indices {
        if index >= set.page_count() {
            return Err(PdftoallError::value(format!(
                "page index {index} out of range ({} pages)",
                set.page_count()
            )));
        }
    }
    if !out_dir.is_dir() {
        return Err(PdftoallError::io(format!(
            "destination directory does not exist: {}",
            out_dir.display()
        )));
    }

    let extension = export_extension(format);
    let mut pdfium_instance: Option<&'static Pdfium> = None;
    let mut documents: HashMap<PathBuf, PdfDocument<'static>> = HashMap::new();
    let mut staged: Vec<(tempfile::NamedTempFile, PathBuf)> = Vec::with_capacity(indices.len());

    for (order, &index) in indices.iter().enumerate() {
        let page = set.pages()[index];
        let source = set
            .sources()
            .iter()
            .find(|source| source.id == page.source)
            .ok_or_else(|| {
                PdftoallError::value(format!("page references missing source {}", page.source.0))
            })?;
        let (path, rendered) = match &source.info.kind {
            SourceKind::Pdf(path) => {
                let pdfium = match pdfium_instance {
                    Some(pdfium) => pdfium,
                    None => {
                        let pdfium = crate::pdfium::pdfium()
                            .ok_or_else(|| PdftoallError::input("PDFium library not found"))?;
                        pdfium_instance = Some(pdfium);
                        pdfium
                    }
                };
                if !documents.contains_key(path) {
                    let document = pdfium.load_pdf_from_file(path, None).map_err(|err| {
                        PdftoallError::input(format!("cannot open PDF {}: {err}", path.display()))
                    })?;
                    documents.insert(path.clone(), document);
                }
                let document = documents.get(path).ok_or_else(|| {
                    PdftoallError::input(format!("PDF source was not loaded: {}", path.display()))
                })?;
                let page_scale = fixed_scale.unwrap_or(1.0);
                let rendered =
                    render_pdf_page(document, page.index, page.rotation, page_scale, None)?;
                (path, rendered)
            }
            SourceKind::Image(path) => {
                let page_scale = match fixed_scale {
                    Some(scale) => scale,
                    None => {
                        let infos = image_page_infos(path)?;
                        let info = infos.get(page.index).ok_or_else(|| {
                            PdftoallError::value(format!(
                                "image page index {} out of range ({} pages)",
                                page.index,
                                infos.len()
                            ))
                        })?;
                        (info.dpi / 72.0) as f32
                    }
                };
                let rendered =
                    render_image_page(path, page.index, page.rotation, page_scale, None)?;
                (path, rendered)
            }
        };
        let bytes = match format {
            ImageExportFormat::Png => encode_png(&rendered)?,
            ImageExportFormat::Jpeg => encode_jpeg_rendered(&rendered)?,
        };
        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
            .unwrap_or("page");
        let file_name = apply_export_pattern(pattern, stem, order + 1);
        let destination = out_dir.join(format!("{file_name}.{extension}"));
        let temp = write_export_temp(out_dir, &bytes)?;
        staged.push((temp, destination));
    }

    let mut paths = Vec::with_capacity(staged.len());
    for (temp, destination) in staged {
        temp.persist(&destination).map_err(|err| {
            PdftoallError::io(format!(
                "cannot write {}: {}",
                destination.display(),
                err.error
            ))
        })?;
        paths.push(destination);
    }
    Ok(paths)
}
