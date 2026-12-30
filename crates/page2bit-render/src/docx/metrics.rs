//! Font metrics matching Python's PIL `ImageFont.truetype(path, 1000).getlength`
//! used by `_measure_word_width` in `docx_layout.py`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use ttf_parser::{Face, GlyphId};

use super::common::{or_num, or_str, or_str3, round_int};
use crate::model::{cell_visual_lines, is_visual_line_break, Block, TableCell, TextLine, TextRun};

type FontCache = Mutex<HashMap<String, Option<Arc<Vec<u8>>>>>;

static FONT_CACHE: LazyLock<FontCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn font_filename(font_name: &str, bold: bool, italic: bool) -> Option<&'static str> {
    let lower = font_name.to_lowercase();
    let low = lower.trim();
    let pick = |regular: &'static str,
                bold_f: &'static str,
                italic_f: &'static str,
                bold_italic: &'static str| {
        if bold && italic {
            bold_italic
        } else if bold {
            bold_f
        } else if italic {
            italic_f
        } else {
            regular
        }
    };
    if low.contains("times new roman") {
        Some(pick(
            "times.ttf",
            "timesbd.ttf",
            "timesi.ttf",
            "timesbi.ttf",
        ))
    } else if low.contains("arial narrow") {
        Some(pick(
            "arialn.ttf",
            "arialnb.ttf",
            "arialni.ttf",
            "arialnbi.ttf",
        ))
    } else if low.contains("arial") {
        Some(pick(
            "arial.ttf",
            "arialbd.ttf",
            "ariali.ttf",
            "arialbi.ttf",
        ))
    } else if low.contains("courier new") {
        Some(pick("cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"))
    } else if low.contains("calibri") {
        Some(pick(
            "calibri.ttf",
            "calibrib.ttf",
            "calibrii.ttf",
            "calibriz.ttf",
        ))
    } else if low.contains("segoe ui") || low.contains("segoeui") {
        Some(pick(
            "segoeui.ttf",
            "segoeuib.ttf",
            "segoeuii.ttf",
            "segoeuiz.ttf",
        ))
    } else if low.contains("georgia") {
        Some(pick(
            "georgia.ttf",
            "georgiab.ttf",
            "georgiai.ttf",
            "georgiaz.ttf",
        ))
    } else {
        None
    }
}

fn load_font(filename: &str) -> Option<Arc<Vec<u8>>> {
    let mut cache = FONT_CACHE.lock().ok()?;
    if let Some(entry) = cache.get(filename) {
        return entry.clone();
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let path: PathBuf = PathBuf::from(windir).join("Fonts").join(filename);
    let data = std::fs::read(path).ok().map(Arc::new);
    cache.insert(filename.to_string(), data.clone());
    data
}

struct KernSubtable {
    pairs_offset: usize,
    pair_count: usize,
}

/// Parse OpenType `kern` version 0 format-0 horizontal subtables, clamping the
/// pair count to the declared subtable length (FreeType does the same, which
/// matters for fonts such as Calibri whose subtable length is smaller than
/// `nPairs` implies).
fn parse_kern_subtables(data: &[u8]) -> (bool, Vec<KernSubtable>) {
    let Some(num_tables) = data.get(4..6).map(|b| u16::from_be_bytes([b[0], b[1]])) else {
        return (false, Vec::new());
    };
    let mut kern_offset = None;
    let mut kern_length = 0usize;
    for index in 0..num_tables as usize {
        let rec = 12 + 16 * index;
        let Some(slice) = data.get(rec..rec + 16) else {
            break;
        };
        if &slice[0..4] != b"kern" {
            continue;
        }
        let offset = u32::from_be_bytes([slice[8], slice[9], slice[10], slice[11]]) as usize;
        let length = u32::from_be_bytes([slice[12], slice[13], slice[14], slice[15]]) as usize;
        kern_offset = Some(offset);
        kern_length = length;
        break;
    }
    let Some(offset) = kern_offset else {
        return (true, Vec::new());
    };
    if data.len() < offset + 4 || kern_length < 4 {
        return (true, Vec::new());
    }
    let version = u16::from_be_bytes([data[offset], data[offset + 1]]);
    if version != 0 {
        return (false, Vec::new());
    }
    let subtable_count = u16::from_be_bytes([data[offset + 2], data[offset + 3]]) as usize;
    let table_end = (offset + kern_length).min(data.len());
    let mut pos = offset + 4;
    let mut subtables = Vec::new();
    for _ in 0..subtable_count {
        if pos + 6 > table_end {
            break;
        }
        let sub_length = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
        let coverage = u16::from_be_bytes([data[pos + 4], data[pos + 5]]);
        if sub_length < 6 {
            break;
        }
        let horizontal = coverage & 1 != 0;
        let format = coverage >> 8;
        if horizontal && format == 0 && sub_length >= 14 && pos + 14 <= table_end {
            let declared_pairs = u16::from_be_bytes([data[pos + 6], data[pos + 7]]) as usize;
            let max_pairs = (sub_length - 14) / 6;
            let pair_count = declared_pairs.min(max_pairs);
            let pairs_offset = pos + 14;
            if pairs_offset + pair_count * 6 <= table_end {
                subtables.push(KernSubtable {
                    pairs_offset,
                    pair_count,
                });
            }
        }
        pos += sub_length;
    }
    (true, subtables)
}

fn lookup_kern(data: &[u8], subtables: &[KernSubtable], left: u16, right: u16) -> i32 {
    let needle = (u32::from(left) << 16) | u32::from(right);
    let mut total = 0i32;
    for sub in subtables {
        let mut lo = 0usize;
        let mut hi = sub.pair_count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let base = sub.pairs_offset + mid * 6;
            let key =
                u32::from_be_bytes([data[base], data[base + 1], data[base + 2], data[base + 3]]);
            if key == needle {
                total += i16::from_be_bytes([data[base + 4], data[base + 5]]) as i32;
                break;
            }
            if key < needle {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
    }
    total
}

/// PIL `ImageFont.truetype(path, 1000).getlength(text)` for a TTF face.
fn getlength_1000(face: &Face<'_>, data: &[u8], text: &str) -> f64 {
    let upem = face.units_per_em() as f64;
    let (use_kern_table, kern_subtables) = parse_kern_subtables(data);
    let mut total = 0.0_f64;
    let mut prev: Option<GlyphId> = None;
    for ch in text.chars() {
        let gid = face.glyph_index(ch).unwrap_or(GlyphId(0));
        let advance = face.glyph_hor_advance(gid).unwrap_or(0) as f64;
        // FreeType computes the 26.6 fixed-point advance first, then Pillow
        // rounds it to an integer pixel advance: `(fixed + 32) >> 6`.
        let fixed = (advance * 1000.0 * 64.0 / upem).round();
        total += ((fixed as i64 + 32) >> 6) as f64;
        if let Some(prev_gid) = prev {
            let kern = if use_kern_table {
                lookup_kern(data, &kern_subtables, prev_gid.0, gid.0)
            } else {
                let mut fallback = 0i32;
                if let Some(kern_table) = face.tables().kern {
                    for subtable in kern_table.subtables {
                        if subtable.horizontal {
                            if let Some(value) = subtable.glyphs_kerning(prev_gid, gid) {
                                fallback += value as i32;
                            }
                        }
                    }
                }
                fallback
            };
            if kern != 0 {
                total += (kern as f64 * 1000.0 / upem).round() / 64.0;
            }
        }
        prev = Some(gid);
    }
    total
}

/// `_measure_word_width` from `docx_layout.py`.
pub fn measure_word_width(
    text: &str,
    font_name: &str,
    size: f64,
    bold: bool,
    italic: bool,
) -> Option<f64> {
    if text.is_empty() || !cfg!(windows) {
        return None;
    }
    let filename = font_filename(font_name, bold, italic)?;
    let data = load_font(filename)?;
    let face = Face::parse(&data, 0).ok()?;
    let word_size = round_int(size * 2.0) as f64 / 2.0;
    let length = getlength_1000(&face, &data, text);
    Some(length * word_size / 1000.0)
}

/// `_measure_line_width` from `docx_layout.py`.
pub fn measure_line_width(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
) -> f64 {
    let fallback_runs;
    let runs: &[TextRun] = if !line.runs.is_empty() {
        &line.runs
    } else {
        fallback_runs = [TextRun {
            text: line.text.clone(),
            font_name: line.font_name.clone(),
            font_size: line.font_size,
            bold: line.bold,
            italic: line.italic,
            color: line.color.clone(),
            ..TextRun::default()
        }];
        &fallback_runs
    };
    let mut total = 0.0_f64;
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let font = if !run.font_name.is_empty() {
            run.font_name.as_str()
        } else if !line.font_name.is_empty() {
            line.font_name.as_str()
        } else if !block.font_name.is_empty() {
            block.font_name.as_str()
        } else {
            default_font
        };
        let size = if run.font_size != 0.0 {
            run.font_size
        } else if line.font_size != 0.0 {
            line.font_size
        } else if block.font_size != 0.0 {
            block.font_size
        } else {
            body_size
        };
        let bold = run.bold || line.bold || block.bold;
        let italic = run.italic || line.italic || block.italic;
        let measured = match measure_word_width(&run.text, font, size, bold, italic) {
            Some(value) => value,
            None => {
                let fallback_size = if run.font_size != 0.0 {
                    run.font_size
                } else if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    body_size
                };
                let units: f64 = run
                    .text
                    .chars()
                    .map(|ch| if ch.is_whitespace() { 0.25 } else { 0.5 })
                    .sum();
                units * fallback_size
            }
        };
        total += measured;
    }
    total
}

/// `_fit_line_spacing` from `docx_layout.py`.
pub fn fit_line_spacing(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
    target_width: f64,
) -> i32 {
    let text_len: usize = if !line.runs.is_empty() {
        line.runs.iter().map(|run| run.text.chars().count()).sum()
    } else {
        line.text.chars().count()
    };
    if text_len < 2 || target_width <= 0.0 {
        return 0;
    }
    let measured = measure_line_width(line, block, default_font, body_size);
    let delta = target_width - measured;
    if delta.abs() < 0.25 {
        return 0;
    }
    let spacing = round_int(delta * 20.0 / text_len as f64);
    if spacing > 8 {
        return 0;
    }
    spacing.clamp(-80, 8) as i32
}

/// `_line_stretch_amount` from `docx_layout.py`.
pub fn line_stretch_amount(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
) -> f64 {
    let width = line.bbox[2] - line.bbox[0];
    let measured = measure_line_width(line, block, default_font, body_size);
    width - measured
}

/// `_fit_cell_font_size` from `docx_layout.py`.
pub fn fit_cell_font_size(
    cell: &TableCell,
    fallback_font: &str,
    fallback_size: f64,
    max_width: Option<f64>,
) -> Option<f64> {
    let max_width = max_width?;
    if max_width <= 0.0 {
        return None;
    }
    let lines = cell_visual_lines(cell);
    if lines.is_empty() {
        return None;
    }
    let mut run_sizes: Vec<f64> = lines
        .iter()
        .flat_map(|line| line.iter())
        .filter(|run| run.font_size > 0.0)
        .map(|run| run.font_size)
        .collect();
    let base = if cell.font_size != 0.0 {
        cell.font_size
    } else if !run_sizes.is_empty() {
        run_sizes
            .drain(..)
            .fold(f64::NEG_INFINITY, |acc, value| acc.max(value))
    } else {
        fallback_size
    };
    if base <= 0.0 {
        return None;
    }
    let start_half = 8.max((base * 2.0).ceil() as i32);
    let floor_half = 8.max((base * 1.3).floor() as i32);
    let text: String = lines
        .iter()
        .flat_map(|line| line.iter())
        .filter(|run| !run.text.is_empty())
        .map(|run| run.text.as_str())
        .collect();
    if text.trim().is_empty() {
        return None;
    }
    for half in (floor_half..=start_half).rev() {
        let size = half as f64 / 2.0;
        let mut widest = 0.0_f64;
        let mut measurable = true;
        for line in &lines {
            let mut line_width = 0.0_f64;
            for run in line {
                if is_visual_line_break(run) || run.text.is_empty() {
                    continue;
                }
                let width = measure_word_width(
                    &run.text,
                    or_str3(&run.font_name, &cell.font_name, fallback_font),
                    size,
                    run.bold || cell.bold,
                    run.italic || cell.italic,
                );
                match width {
                    Some(width) => line_width += width,
                    None => {
                        measurable = false;
                        break;
                    }
                }
            }
            if !measurable {
                break;
            }
            widest = widest.max(line_width);
        }
        if !measurable {
            return None;
        }
        if widest <= max_width - 0.5 {
            return Some(size);
        }
    }
    Some(floor_half as f64 / 2.0)
}

/// `_line_specs` from docx.py (used by flow renderers).
pub fn flow_line_specs(line: &TextLine, block: &Block) -> Vec<TextRun> {
    if !line.runs.is_empty() {
        let specs: Vec<TextRun> = line
            .runs
            .iter()
            .filter(|run| !run.text.is_empty())
            .cloned()
            .collect();
        if !specs.is_empty() {
            return specs;
        }
    }
    vec![TextRun {
        text: line.text.clone(),
        font_name: or_str(&line.font_name, &block.font_name).to_string(),
        font_size: or_num(line.font_size, block.font_size),
        bold: line.bold || block.bold,
        italic: line.italic || block.italic,
        color: or_str(&line.color, &block.color).to_string(),
        ..TextRun::default()
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_latin_and_cyrillic_like_pillow() {
        if !cfg!(windows) {
            return;
        }
        let hello = measure_word_width("Hello world", "Arial", 10.0, false, false).unwrap();
        assert!((hello - 49.45).abs() < 1e-9, "hello={hello}");
        let avatar = measure_word_width("AVATAR", "Arial", 10.0, false, false).unwrap();
        assert!((avatar - 39.96375).abs() < 1e-9, "avatar={avatar}");
        let cyr = "\u{043e}\u{0431}\u{044f}\u{0437}\u{0430}\u{0442}\u{0435}\u{043b}\u{044c}\u{043d}\u{043e}\u{0433}\u{043e}";
        let width = measure_word_width(cyr, "Arial", 10.0, false, false).unwrap();
        assert!((width - 68.3228125).abs() < 1e-9, "cyr={width}");
        let times =
            measure_word_width("Hello world", "Times New Roman", 10.0, false, false).unwrap();
        assert!((times - 48.05).abs() < 1e-9, "times={times}");
        let calibri = measure_word_width("Hello world", "Calibri", 10.0, false, false).unwrap();
        assert!((calibri - 46.8).abs() < 1e-9, "calibri={calibri}");
    }

    #[test]
    fn rounds_font_size_to_half_points_and_handles_unknown_fonts() {
        if !cfg!(windows) {
            return;
        }
        let base = measure_word_width("Hello world", "Arial", 10.0, false, false).unwrap();
        let rounded = measure_word_width("Hello world", "Arial", 10.24, false, false).unwrap();
        assert!((rounded - base).abs() < 1e-9);
        let up = measure_word_width("Hello world", "Arial", 10.3, false, false).unwrap();
        assert!((up - base * 1.05).abs() < 1e-9);
        assert!(measure_word_width("text", "Unknown Font", 10.0, false, false).is_none());
        assert!(measure_word_width("", "Arial", 10.0, false, false).is_none());
    }
}
