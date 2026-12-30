//! Background decoration analysis/erasure for flow DOCX.
#![allow(clippy::chunks_exact_to_as_chunks)]

use std::io::Cursor;

use super::super::package::{anchored_picture_run_xml, DocxBuilder};
use crate::model::Page;

#[derive(Clone, Debug)]
pub(crate) struct BackgroundRule {
    pub x0: f64,
    pub x1: f64,
    pub y: f64,
    pub thickness: f64,
    pub color: String,
}

fn decode_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let width = info.width;
    let height = info.height;
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    let pixels = (width as usize).checked_mul(height as usize)?;
    if buf.len() < pixels * channels {
        return None;
    }
    let mut rgba = Vec::with_capacity(pixels * 4);
    for i in 0..pixels {
        let base = i * channels;
        match info.color_type {
            png::ColorType::Grayscale => {
                let g = buf[base];
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
            png::ColorType::GrayscaleAlpha => {
                let g = buf[base];
                rgba.extend_from_slice(&[g, g, g, buf[base + 1]]);
            }
            png::ColorType::Rgb => {
                rgba.extend_from_slice(&[buf[base], buf[base + 1], buf[base + 2], 255]);
            }
            png::ColorType::Rgba => {
                rgba.extend_from_slice(&buf[base..base + 4]);
            }
            png::ColorType::Indexed => return None,
        }
    }
    Some((width, height, rgba))
}

fn encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
        writer.finish().ok()?;
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// `_background_horizontal_rules` from docx.py.
pub(crate) fn background_horizontal_rules(page: &Page) -> Option<Vec<BackgroundRule>> {
    let background = page.background.as_ref()?;
    if background.data.is_empty() {
        return Some(Vec::new());
    }
    let (width, height, rgba) = decode_rgba(&background.data)?;
    if width == 0 || height == 0 {
        return Some(Vec::new());
    }
    let w = width as usize;
    let h = height as usize;
    let mut strong: i64 = 0;
    for pixel in rgba.chunks_exact(4) {
        if pixel[3] >= 33 {
            strong += 1;
        }
    }
    if strong == 0 {
        return Some(Vec::new());
    }
    if strong > 40000 {
        return None;
    }
    let mut min_x = usize::MAX;
    let mut min_y = usize::MAX;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut any = false;
    for y in 0..h {
        for x in 0..w {
            if rgba[(y * w + x) * 4 + 3] > 32 {
                any = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !any {
        return Some(Vec::new());
    }
    let (left, top, right, bottom) = (
        min_x as i64,
        min_y as i64,
        max_x as i64 + 1,
        max_y as i64 + 1,
    );

    #[derive(Clone, Debug)]
    struct Component {
        x0: i64,
        x1: i64,
        y0: i64,
        y1: i64,
        count: i64,
    }

    let mut components: Vec<Component> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let mut covered: i64 = 0;
    for y in top..bottom {
        let mut runs: Vec<(i64, i64)> = Vec::new();
        let mut x = left;
        while x < right {
            let alpha = rgba[(y as usize * w + x as usize) * 4 + 3];
            if alpha > 32 {
                let x0 = x;
                let mut xx = x;
                while xx + 1 < right && rgba[(y as usize * w + (xx + 1) as usize) * 4 + 3] > 32 {
                    xx += 1;
                }
                runs.push((x0, xx));
                covered += xx - x0 + 1;
                x = xx + 1;
            } else {
                x += 1;
            }
        }
        let mut next_active: Vec<usize> = Vec::new();
        for (x0, x1) in runs {
            let mut matched: Option<usize> = None;
            for &idx in &active {
                let comp = &components[idx];
                if comp.y1 == y - 1 && comp.x0 <= x1 + 1 && x0 <= comp.x1 + 1 {
                    matched = Some(idx);
                    break;
                }
            }
            if let Some(idx) = matched {
                let comp = &mut components[idx];
                comp.x0 = comp.x0.min(x0);
                comp.x1 = comp.x1.max(x1);
                comp.y1 = y;
                comp.count += x1 - x0 + 1;
                next_active.push(idx);
            } else {
                let idx = components.len();
                components.push(Component {
                    x0,
                    x1,
                    y0: y,
                    y1: y,
                    count: x1 - x0 + 1,
                });
                next_active.push(idx);
            }
        }
        active = next_active;
    }
    if covered != strong {
        return None;
    }
    let mut rules: Vec<BackgroundRule> = Vec::new();
    for comp in &components {
        let x0 = comp.x0;
        let x1 = comp.x1;
        let y0 = comp.y0;
        let y1 = comp.y1;
        let line_height = y1 - y0 + 1;
        let line_width = x1 - x0 + 1;
        if line_height > 4 {
            return None;
        }
        if line_width < 20.max(line_height * 5) {
            return None;
        }
        if (comp.count as f64) < 0.85 * line_width as f64 * line_height as f64 {
            return None;
        }
        let (mut red, mut green, mut blue, mut total) = (0i64, 0i64, 0i64, 0i64);
        for yy in y0..=y1 {
            for xx in x0..=x1 {
                let base = (yy as usize * w + xx as usize) * 4;
                if rgba[base + 3] > 32 {
                    red += rgba[base] as i64;
                    green += rgba[base + 1] as i64;
                    blue += rgba[base + 2] as i64;
                    total += 1;
                }
            }
        }
        if total == 0 {
            return None;
        }
        let page_w = if page.width != 0.0 {
            page.width
        } else {
            width as f64
        };
        let page_h = if page.height != 0.0 {
            page.height
        } else {
            height as f64
        };
        rules.push(BackgroundRule {
            x0: x0 as f64 * page_w / width as f64,
            x1: (x1 + 1) as f64 * page_w / width as f64,
            y: ((y0 + y1 + 1) as f64 / 2.0) * page_h / height as f64,
            thickness: (line_height as f64 * page_h / height as f64).max(0.25),
            color: format!(
                "{:02X}{:02X}{:02X}",
                red / total,
                green / total,
                blue / total
            ),
        });
    }
    rules.sort_by(|a, b| a.y.total_cmp(&b.y));
    Some(rules)
}

/// `_flow_background_png` from docx.py.
pub(crate) fn flow_background_png(page: &Page) -> Option<Vec<u8>> {
    let background = page.background.as_ref()?;
    if background.data.is_empty() {
        return None;
    }
    let page_w = if page.width > 0.0 { page.width } else { 0.0 };
    let page_h = if page.height > 0.0 { page.height } else { 0.0 };
    let mut tables: Vec<(f64, f64, f64, f64)> = Vec::new();
    for block in &page.blocks {
        if block.kind != "table" {
            continue;
        }
        let bbox = block.bbox;
        if bbox.len() != 4 {
            continue;
        }
        let (x0, top, x1, bottom) = (bbox[0], bbox[1], bbox[2], bbox[3]);
        if x1 > x0 && bottom > top {
            tables.push((x0, top, x1, bottom));
        }
    }
    if tables.is_empty() || page_w <= 0.0 || page_h <= 0.0 {
        return Some(background.data.clone());
    }
    let Some((width, height, mut rgba)) = decode_rgba(&background.data) else {
        return Some(background.data.clone());
    };
    let sx = width as f64 / page_w;
    let sy = height as f64 / page_h;
    let w = width as usize;
    let h = height as usize;
    for (x0, top, x1, bottom) in tables {
        let left = (((x0 - 1.0) * sx).floor() as i64).max(0) as usize;
        let upper = (((top - 1.0) * sy).floor() as i64).max(0) as usize;
        let right = (((x1 + 1.0) * sx).ceil() as i64).min(w as i64).max(0) as usize;
        let lower = (((bottom + 1.0) * sy).ceil() as i64).min(h as i64).max(0) as usize;
        if right > left && lower > upper {
            for yy in upper..lower {
                for xx in left..right {
                    let base = (yy * w + xx) * 4;
                    rgba[base..base + 4].copy_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
    }
    if !rgba.chunks_exact(4).any(|pixel| pixel[3] != 0) {
        return None;
    }
    match encode_rgba(width, height, &rgba) {
        Some(data) if !data.is_empty() => Some(data),
        _ => Some(background.data.clone()),
    }
}

/// `_add_page_background_anchor` from docx.py.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_page_background_anchor(
    builder: &mut DocxBuilder,
    page: &Page,
    page_w: f64,
    page_h: f64,
    rel_height: i64,
    runs: &mut String,
) -> bool {
    let Some(data) = flow_background_png(page) else {
        return false;
    };
    if data.is_empty() {
        return false;
    }
    let ext_hint = page
        .background
        .as_ref()
        .map(|bg| bg.ext.as_str())
        .unwrap_or("png");
    let (rel_id, ext) = builder.add_image(&data, ext_hint);
    let doc_pr_id = builder.next_picture_id();
    runs.push_str(&anchored_picture_run_xml(
        &rel_id, &ext, doc_pr_id, 0.0, 0.0, page_w, page_h, rel_height, true,
    ));
    true
}
