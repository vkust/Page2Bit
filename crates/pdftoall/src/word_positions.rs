//! Attach source-PDF token x-extents to model lines (port of
//! `ingest.attach_word_positions`).
//!
//! UniDoc does not expose per-word geometry; matching its lines with PDFium
//! characters lets the flow renderer reproduce uneven justification gaps,
//! restore compressed spaces and attach superscript/subscript rises. PDFium is
//! loaded dynamically from `PDFIUM_PATH`, next to `unidoc-engine`, or from the
//! UniDoc pack directory; without it this pass is a no-op.

use std::cmp::Ordering;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use pdfium_render::prelude::{PdfPage, PdfPageRenderRotation, Pdfium};
use pdftoall_render::model::{cell_visual_lines, sanitize_text, Document, Page, TextLine, TextRun};

static PDFIUM: OnceLock<Pdfium> = OnceLock::new();

fn library_name() -> &'static str {
    if cfg!(windows) {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    }
}

fn find_pdfium() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("PDFIUM_PATH") {
        let explicit = explicit.trim();
        if !explicit.is_empty() {
            let path = PathBuf::from(explicit);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let name = library_name();
    if let Some(binary) = crate::unidoc::unidoc_bin() {
        if let Some(dir) = binary.parent() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let pack = crate::unidoc_pack::unidoc_pack_dir().join(name);
    if pack.is_file() {
        return Some(pack);
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn pdfium() -> Option<&'static Pdfium> {
    if let Some(bound) = PDFIUM.get() {
        return Some(bound);
    }
    // Do not cache a failed lookup: the UniDoc pack (and its pdfium.dll) can be
    // installed after this process has started.
    let path = find_pdfium()?;
    let bindings = Pdfium::bind_to_library(&path).ok()?;
    let _ = PDFIUM.set(Pdfium::new(bindings));
    PDFIUM.get()
}

/// True when a PDFium shared library was found and bound.
pub fn pdfium_available() -> bool {
    pdfium().is_some()
}

#[derive(Clone, Debug)]
struct Char {
    text: String,
    x0: f64,
    x1: f64,
    loose_x1: f64,
    top: f64,
    bottom: f64,
    baseline: f64,
    size: f64,
    rotation: f64,
    font: String,
    generated: bool,
}

fn char_text(value: &str) -> String {
    match value {
        "(cid:127)" | "\x7f" => "\u{2022}".to_string(),
        "\u{2217}" => "*".to_string(),
        other => other.to_string(),
    }
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round_ties_even() / 10.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round_ties_even() / 100.0
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let len = sorted.len();
    if len % 2 == 1 {
        sorted[len / 2]
    } else {
        (sorted[len / 2 - 1] + sorted[len / 2]) / 2.0
    }
}

fn snap_pdfium_angle(angle: f64) -> f64 {
    if !angle.is_finite() {
        return 0.0;
    }
    let mut degrees = angle % 360.0;
    if degrees < 0.0 {
        degrees += 360.0;
    }
    let snapped = (degrees / 90.0).round() * 90.0;
    if (degrees - snapped).abs() <= 20.0 {
        snapped.rem_euclid(360.0)
    } else {
        90.0
    }
}

fn extract_chars(page: &PdfPage<'_>, page_height: f64) -> Vec<Char> {
    let Ok(text) = page.text() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ch in text.chars().iter() {
        let Some(unicode) = ch.unicode_char() else {
            continue;
        };
        let rect = match ch.loose_bounds().or_else(|_| ch.tight_bounds()) {
            Ok(rect) => rect,
            Err(_) => continue,
        };
        let left = rect.left().value as f64;
        let right = rect.right().value as f64;
        let bottom = rect.bottom().value as f64;
        let top = rect.top().value as f64;
        let loose_x0 = left.min(right);
        let loose_x1 = left.max(right);
        let high = top.max(bottom);
        let low = top.min(bottom);
        let y_top = page_height - high;
        let y_bottom = page_height - low;
        let mut size = ch.scaled_font_size().value as f64;
        if size.is_nan() || size <= 0.0 {
            size = (y_bottom - y_top).max(0.0);
        }
        let angle = ch.angle_degrees().map(f64::from).unwrap_or(0.0);
        let rotation = snap_pdfium_angle(angle);
        let origin = ch.origin().ok();
        let origin_x = origin
            .map(|(x, _)| x.value as f64)
            .filter(|value| value.is_finite())
            .unwrap_or(loose_x0);
        let baseline = origin
            .map(|(_, y)| page_height - y.value as f64)
            .filter(|value| value.is_finite())
            .unwrap_or((y_top + y_bottom) / 2.0);
        let x0 = if rotation == 0.0 { origin_x } else { loose_x0 };
        out.push(Char {
            text: unicode.to_string(),
            x0,
            x1: loose_x1,
            loose_x1,
            top: y_top,
            bottom: y_bottom,
            baseline,
            size,
            rotation,
            font: ch.font_name().to_lowercase(),
            generated: ch.is_generated().unwrap_or(false),
        });
    }
    refine_char_extents(&mut out);
    out
}

/// Replace the loose glyph-box right edge with the next character origin on
/// the same line. PDFium's loose box includes the glyph's side bearings (some
/// letters like `r` or `f` extend past the advance), while pdfminer/pdfplumber
/// character boxes end at the advance/kerning boundary; the next glyph origin
/// matches that boundary for adjacent text.
fn refine_char_extents(chars: &mut [Char]) {
    let sources: Vec<(f64, f64, f64, f64, bool)> = chars
        .iter()
        .map(|ch| (ch.x0, ch.loose_x1, ch.baseline, ch.size, ch.generated))
        .collect();
    for (index, ch) in chars.iter_mut().enumerate() {
        if ch.rotation != 0.0 || ch.generated {
            continue;
        }
        let (x0, loose_x1, baseline, size, _) = sources[index];
        let tolerance = 0.5 + size * 0.05;
        let mut next_origin: Option<f64> = None;
        for (other_index, &(other_x0, _, other_baseline, other_size, other_generated)) in
            sources.iter().enumerate()
        {
            if other_index == index || other_generated {
                continue;
            }
            if other_x0 <= x0 + 1e-6 {
                continue;
            }
            if other_x0 > loose_x1 + tolerance {
                continue;
            }
            if (other_baseline - baseline).abs() > 0.6 * size.max(other_size) {
                continue;
            }
            // A generated space marks stretched justification between glyphs:
            // the next origin is not this glyph's advance boundary.
            if sources
                .iter()
                .any(|&(gen_x0, _, gen_baseline, gen_size, generated)| {
                    generated
                        && (gen_baseline - baseline).abs() <= 0.6 * size.max(gen_size)
                        && gen_x0 > x0 + 1e-6
                        && gen_x0 < other_x0 - 1e-6
                })
            {
                continue;
            }
            if next_origin.map(|value| other_x0 < value).unwrap_or(true) {
                next_origin = Some(other_x0);
            }
        }
        ch.x1 = next_origin.unwrap_or(loose_x1);
    }
}

fn has_space_glyph_between(prev: &Char, ch: &Char, space_chars: &[&Char]) -> bool {
    if space_chars.is_empty() {
        return false;
    }
    let size = prev.size.min(ch.size);
    let size = if size == 0.0 { 1.0 } else { size };
    let tol = 1.2f64.max(size * 0.25);
    let mid_y = (prev.top + prev.bottom + ch.top + ch.bottom) / 4.0;
    for space in space_chars {
        if ((space.top + space.bottom) / 2.0 - mid_y).abs() > 3.0f64.max(size * 0.8) {
            continue;
        }
        if (space.x0 - prev.x1).abs() <= tol && space.x1 <= ch.x0 + tol {
            return true;
        }
    }
    false
}

fn line_space_flags(text: &str, compact_len: usize) -> Vec<bool> {
    let mut flags: Vec<bool> = Vec::new();
    let mut had_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !flags.is_empty() {
                had_space = true;
            }
        } else {
            flags.push(had_space);
            had_space = false;
        }
    }
    if flags.len() != compact_len {
        return Vec::new();
    }
    flags
}

fn run_style(run: &TextRun) -> TextRun {
    TextRun {
        text: String::new(),
        font_name: run.font_name.clone(),
        font_size: run.font_size,
        bold: run.bold,
        italic: run.italic,
        underline: run.underline,
        color: run.color.clone(),
        rise: run.rise,
    }
}

fn rebuild_line_runs_with_spaces(line: &mut TextLine, compact: &str, new_text: &str) -> bool {
    let runs = if line.runs.is_empty() {
        vec![TextRun {
            text: line.text.clone(),
            font_name: line.font_name.clone(),
            font_size: line.font_size,
            bold: line.bold,
            italic: line.italic,
            underline: false,
            color: line.color.clone(),
            rise: 0.0,
        }]
    } else {
        line.runs.clone()
    };
    let mut styles: Vec<TextRun> = Vec::new();
    let mut chars = String::new();
    for run in &runs {
        let style = run_style(run);
        for ch in run.text.chars() {
            if ch.is_whitespace() {
                continue;
            }
            chars.push(ch);
            styles.push(style.clone());
        }
    }
    if chars != compact {
        return false;
    }
    let mut rebuilt: Vec<TextRun> = Vec::new();
    let mut index = 0usize;
    let mut prev_style = styles
        .first()
        .cloned()
        .unwrap_or_else(|| run_style(&runs[0]));
    for ch in new_text.chars() {
        let style = if ch.is_whitespace() {
            prev_style.clone()
        } else {
            if index >= styles.len() {
                return false;
            }
            let style = styles[index].clone();
            prev_style = style.clone();
            index += 1;
            style
        };
        if let Some(last) = rebuilt.last_mut() {
            if run_style(last) == style {
                last.text.push(ch);
                continue;
            }
        }
        let mut item = style;
        item.text.push(ch);
        rebuilt.push(item);
    }
    if index != styles.len() {
        return false;
    }
    line.text = new_text.to_string();
    line.runs = rebuilt;
    true
}

fn apply_char_rises_to_runs(line: &mut TextLine, non_space: &[&Char], char_texts: &[String]) {
    if line.runs.is_empty() || non_space.is_empty() {
        return;
    }
    let baselines: Vec<f64> = non_space
        .iter()
        .map(|ch| ch.bottom - 0.2 * ch.size)
        .collect();
    let baseline = median(&baselines);
    let mut expanded: Vec<f64> = Vec::new();
    for (ch, text) in non_space.iter().zip(char_texts.iter()) {
        let raw_rise = baseline - (ch.bottom - 0.2 * ch.size);
        let rise = if raw_rise.abs() >= 0.5 {
            round1(raw_rise)
        } else {
            0.0
        };
        for _ in text.chars() {
            expanded.push(rise);
        }
    }
    let compact_chars: String = line
        .runs
        .iter()
        .flat_map(|run| run.text.chars().filter(|ch| !ch.is_whitespace()))
        .collect();
    let expected: String = char_texts.concat();
    if compact_chars.chars().count() != expanded.len() || compact_chars != expected {
        return;
    }
    let mut rebuilt: Vec<TextRun> = Vec::new();
    let mut rise_index = 0usize;
    for run in &line.runs {
        let mut style = run_style(run);
        for ch in run.text.chars() {
            let rise = if ch.is_whitespace() {
                0.0
            } else {
                let rise = expanded[rise_index];
                rise_index += 1;
                rise
            };
            style.rise = rise;
            if let Some(last) = rebuilt.last_mut() {
                if !last.text.is_empty() && run_style(last) == style {
                    last.text.push(ch);
                    continue;
                }
            }
            let mut item = style.clone();
            item.text.push(ch);
            rebuilt.push(item);
        }
    }
    if rise_index == expanded.len() {
        line.runs = rebuilt;
    }
}

fn enrich_line_from_chars(line: &mut TextLine, chars: &[Char], spaces: &[&Char]) -> bool {
    let mut non_space: Vec<&Char> = chars
        .iter()
        .filter(|ch| !ch.text.trim().is_empty() && ch.rotation == 0.0)
        .collect();
    if non_space.is_empty() {
        return false;
    }
    non_space.sort_by(|a, b| {
        a.x0.partial_cmp(&b.x0)
            .unwrap_or(Ordering::Equal)
            .then(a.top.partial_cmp(&b.top).unwrap_or(Ordering::Equal))
    });
    let char_texts: Vec<String> = non_space
        .iter()
        .map(|ch| sanitize_text(&char_text(&ch.text)))
        .collect();
    let compact: String = char_texts.concat();
    let original_compact: String = line.text.split_whitespace().collect();
    if compact.is_empty() || compact != original_compact {
        return false;
    }
    let space_flags = line_space_flags(&line.text, char_texts.len());
    if space_flags.is_empty() {
        return false;
    }
    let local_spaces: Vec<&Char> = chars
        .iter()
        .filter(|ch| ch.text.trim().is_empty() && ch.rotation == 0.0 && !ch.generated)
        .collect();
    let space_chars: Vec<&Char> = if local_spaces.is_empty() {
        spaces
            .iter()
            .copied()
            .filter(|ch| ch.rotation == 0.0)
            .collect()
    } else {
        local_spaces
    };
    let mut tokens: Vec<(String, f64, f64)> = Vec::new();
    let mut start = 0usize;
    for index in 1..non_space.len() {
        let prev = non_space[index - 1];
        let cur = non_space[index];
        let split = *space_flags.get(index).unwrap_or(&false)
            || has_space_glyph_between(prev, cur, &space_chars);
        if !split {
            continue;
        }
        let token_text: String = char_texts[start..index].concat();
        if !token_text.is_empty() {
            tokens.push((token_text, non_space[start].x0, prev.x1));
        }
        start = index;
    }
    let token_text: String = char_texts[start..].concat();
    if !token_text.is_empty() {
        tokens.push((
            token_text,
            non_space[start].x0,
            non_space.last().map(|ch| ch.x1).unwrap_or(0.0),
        ));
    }
    if tokens.is_empty() || tokens.iter().map(|t| t.0.as_str()).collect::<String>() != compact {
        return false;
    }
    let token_texts: Vec<&str> = tokens.iter().map(|t| t.0.as_str()).collect();
    let line_words: Vec<&str> = line.text.split_whitespace().collect();
    if token_texts != line_words {
        let new_text = token_texts.join(" ");
        if !rebuild_line_runs_with_spaces(line, &compact, &new_text) {
            return false;
        }
    }
    if line.text.split_whitespace().collect::<Vec<_>>() != token_texts {
        return false;
    }
    line.word_boxes = tokens.iter().map(|token| [token.1, token.2]).collect();
    apply_char_rises_to_runs(line, &non_space, &char_texts);
    true
}

struct CharLine {
    text: String,
    x0: f64,
    top: f64,
    words: Vec<(String, f64, f64)>,
    rotation: f64,
}

fn line_from_chars(row: &[&Char], space_chars: &[&Char]) -> Option<CharLine> {
    let mut row: Vec<&Char> = row
        .iter()
        .copied()
        .filter(|ch| !ch.text.trim().is_empty())
        .collect();
    if row.is_empty() {
        return None;
    }
    row.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal));
    let mut text = String::new();
    let mut words: Vec<(String, f64, f64)> = Vec::new();
    let mut word_parts = String::new();
    let mut word_x0 = 0.0f64;
    let mut word_x1 = 0.0f64;
    let close_word = |word_parts: &mut String,
                      word_x0: &mut f64,
                      word_x1: &mut f64,
                      words: &mut Vec<(String, f64, f64)>| {
        if !word_parts.is_empty() {
            words.push((std::mem::take(word_parts), *word_x0, *word_x1));
        }
        *word_x0 = 0.0;
        *word_x1 = 0.0;
    };
    for (index, ch) in row.iter().enumerate() {
        let mapped = sanitize_text(&char_text(&ch.text));
        if mapped.trim().is_empty() {
            close_word(&mut word_parts, &mut word_x0, &mut word_x1, &mut words);
            continue;
        }
        if index > 0 {
            let prev = row[index - 1];
            let gap = ch.x0 - prev.x1;
            let needs_space =
                gap > 0.8f64.max(ch.size * 0.16) || has_space_glyph_between(prev, ch, space_chars);
            if needs_space {
                close_word(&mut word_parts, &mut word_x0, &mut word_x1, &mut words);
                if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                    text.push(' ');
                }
            }
        }
        if word_parts.is_empty() {
            word_x0 = ch.x0;
        }
        word_x1 = ch.x1;
        word_parts.push_str(&mapped);
        text.push_str(&mapped);
    }
    close_word(&mut word_parts, &mut word_x0, &mut word_x1, &mut words);
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some(CharLine {
        text,
        x0: row.iter().map(|ch| ch.x0).fold(f64::INFINITY, f64::min),
        top: row.iter().map(|ch| ch.top).fold(f64::INFINITY, f64::min),
        words,
        rotation: 0.0,
    })
}

fn rotated_lines_from_chars(chars: &[&Char]) -> Vec<CharLine> {
    if chars.is_empty() {
        return Vec::new();
    }
    let mut sorted = chars.to_vec();
    sorted.sort_by(|a, b| {
        a.x0.partial_cmp(&b.x0)
            .unwrap_or(Ordering::Equal)
            .then(a.x1.partial_cmp(&b.x1).unwrap_or(Ordering::Equal))
            .then(a.top.partial_cmp(&b.top).unwrap_or(Ordering::Equal))
    });
    let mut groups: Vec<(f64, Vec<&Char>)> = Vec::new();
    for ch in sorted {
        let width = ch.x1 - ch.x0;
        let font_size = if width > 1.0 {
            width
        } else if ch.size != 0.0 {
            ch.size
        } else {
            10.0
        };
        let center = (ch.x0 + ch.x1) / 2.0;
        let mut matched = false;
        for (index, (group_center, items)) in groups.iter_mut().enumerate() {
            if (center - *group_center).abs() <= 3.0f64.max(font_size * 0.55) {
                items.push(ch);
                let count = items.len();
                *group_center = (*group_center * count as f64 + center) / (count as f64 + 1.0);
                let _ = index;
                matched = true;
                break;
            }
        }
        if !matched {
            groups.push((center, vec![ch]));
        }
    }
    let mut out = Vec::new();
    for (_, mut items) in groups {
        let rotations: Vec<f64> = items.iter().map(|ch| ch.rotation).collect();
        let angle = ((median(&rotations) / 90.0).round() * 90.0).rem_euclid(360.0);
        if angle == 90.0 {
            items.sort_by(|a, b| {
                let ca = (a.top + a.bottom) / 2.0;
                let cb = (b.top + b.bottom) / 2.0;
                cb.partial_cmp(&ca).unwrap_or(Ordering::Equal)
            });
        } else {
            items.sort_by(|a, b| {
                let ca = (a.top + a.bottom) / 2.0;
                let cb = (b.top + b.bottom) / 2.0;
                ca.partial_cmp(&cb).unwrap_or(Ordering::Equal)
            });
        }
        let mut text = String::new();
        for (index, ch) in items.iter().enumerate() {
            let width = ch.x1 - ch.x0;
            let font_size = round1(if width > 1.0 { width } else { ch.size });
            if index > 0 {
                let prev = items[index - 1];
                let gap = if angle == 90.0 {
                    prev.top - ch.bottom
                } else {
                    ch.top - prev.bottom
                };
                if gap > 0.8f64.max(font_size * 0.16)
                    && !text.is_empty()
                    && !text.ends_with(char::is_whitespace)
                {
                    text.push(' ');
                }
            }
            text.push_str(&sanitize_text(&char_text(&ch.text)));
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        out.push(CharLine {
            text,
            x0: items.iter().map(|ch| ch.x0).fold(f64::INFINITY, f64::min),
            top: items.iter().map(|ch| ch.top).fold(f64::INFINITY, f64::min),
            words: Vec::new(),
            rotation: angle,
        });
    }
    out
}

const BULLET_GLYPHS: [&str; 9] = ["l", "n", "u", "m", "q", "¡", "Ø", "·", "•"];

fn lines_from_chars(chars: &[&Char]) -> Vec<CharLine> {
    let upright: Vec<&Char> = chars
        .iter()
        .copied()
        .filter(|ch| ch.rotation == 0.0)
        .collect();
    let space_chars: Vec<&Char> = upright
        .iter()
        .copied()
        .filter(|ch| ch.text.trim().is_empty() && !ch.generated)
        .collect();
    let rotated: Vec<&Char> = chars
        .iter()
        .copied()
        .filter(|ch| ch.rotation != 0.0)
        .collect();
    let mut sorted: Vec<&Char> = upright
        .iter()
        .copied()
        .filter(|ch| !ch.text.trim().is_empty())
        .collect();
    sorted.sort_by(|a, b| {
        round1(a.top)
            .partial_cmp(&round1(b.top))
            .unwrap_or(Ordering::Equal)
            .then(a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal))
    });
    let mut rows: Vec<Vec<&Char>> = Vec::new();
    for ch in sorted {
        let mut placed = false;
        for row in rows.iter_mut() {
            if let Some(last) = row.last() {
                if (last.top - ch.top).abs() <= 4.5 {
                    row.push(ch);
                    placed = true;
                    break;
                }
            }
        }
        if !placed {
            rows.push(vec![ch]);
        }
    }
    let mut lines: Vec<CharLine> = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal));
        if row.is_empty() {
            continue;
        }
        let mut segments: Vec<Vec<&Char>> = vec![vec![row[0]]];
        for ch in row.iter().skip(1) {
            let prev = *segments.last().unwrap().last().unwrap();
            let gap = ch.x0 - prev.x1;
            let split_gap = 18.0f64.max(ch.size.max(prev.size) * 2.8);
            let marker_text = char_text(&prev.text);
            let standalone_marker = segments.last().map(|seg| seg.len() == 1).unwrap_or(false)
                && (BULLET_GLYPHS.contains(&marker_text.as_str())
                    || marker_text == "(cid:127)"
                    || marker_text == "\x7f"
                    || (BULLET_GLYPHS.contains(&marker_text.as_str())
                        && (prev.font.contains("dingbat") || prev.font.contains("symbol"))));
            let marker_split = standalone_marker && gap > 4.0f64.max(ch.size.max(prev.size) * 0.6);
            let column_split = gap > split_gap && !has_space_glyph_between(prev, ch, &space_chars);
            if marker_split || column_split {
                segments.push(vec![ch]);
            } else {
                segments.last_mut().unwrap().push(ch);
            }
        }
        for segment in segments {
            if let Some(line) = line_from_chars(&segment, &space_chars) {
                lines.push(line);
            }
        }
    }
    lines.extend(rotated_lines_from_chars(&rotated));
    lines
}

fn attach_for_page(page: &mut Page, chars: &[Char]) {
    let image_boxes: Vec<[f64; 4]> = page
        .blocks
        .iter()
        .filter(|block| {
            block.kind == "image"
                && block
                    .image
                    .as_ref()
                    .map(|image| !image.data.is_empty())
                    .unwrap_or(false)
        })
        .map(|block| block.bbox)
        .collect();

    enum LineTarget {
        Block(usize, usize),
        Furniture(usize, usize),
    }
    let mut entries: Vec<(LineTarget, [f64; 4])> = Vec::new();
    for (block_index, block) in page.blocks.iter().enumerate() {
        if block.kind == "table" || block.kind == "image" || block.rotation != 0.0 {
            continue;
        }
        for (line_index, line) in block.lines.iter().enumerate() {
            if !line.text.trim().is_empty() {
                entries.push((LineTarget::Block(block_index, line_index), line.bbox));
            }
        }
    }
    for (block_index, block) in page.furniture.iter().enumerate() {
        if block.kind == "table" || block.kind == "image" || block.rotation != 0.0 {
            continue;
        }
        for (line_index, line) in block.lines.iter().enumerate() {
            if !line.text.trim().is_empty() {
                entries.push((LineTarget::Furniture(block_index, line_index), line.bbox));
            }
        }
    }

    if !entries.is_empty() {
        let mut per_line: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
        for (char_index, ch) in chars.iter().enumerate() {
            if ch.rotation != 0.0 {
                continue;
            }
            let cx = (ch.x0 + ch.x1) / 2.0;
            let cy = (ch.top + ch.bottom) / 2.0;
            if image_boxes
                .iter()
                .any(|bbox| bbox[0] <= cx && cx <= bbox[2] && bbox[1] <= cy && cy <= bbox[3])
            {
                continue;
            }
            let mut best: Option<(usize, f64)> = None;
            for (entry_index, (_, bbox)) in entries.iter().enumerate() {
                if bbox[2] <= bbox[0] || bbox[3] <= bbox[1] {
                    continue;
                }
                if !(bbox[0] - 2.0 <= cx && cx <= bbox[2] + 2.0) {
                    continue;
                }
                if !(bbox[1] - 1.0 <= cy && cy <= bbox[3] + 1.0) {
                    continue;
                }
                let dist = (cy - (bbox[1] + bbox[3]) / 2.0).abs();
                if best.map(|(_, best_dist)| dist < best_dist).unwrap_or(true) {
                    best = Some((entry_index, dist));
                }
            }
            if let Some((entry_index, _)) = best {
                per_line[entry_index].push(char_index);
            }
        }
        let spaces_all: Vec<&Char> = chars
            .iter()
            .filter(|ch| ch.text.trim().is_empty() && !ch.generated)
            .collect();
        for (entry_index, (target, _)) in entries.iter().enumerate() {
            if per_line[entry_index].is_empty() {
                continue;
            }
            let line_chars: Vec<Char> = per_line[entry_index]
                .iter()
                .map(|&index| chars[index].clone())
                .collect();
            let line = match target {
                LineTarget::Block(block_index, line_index) => {
                    page.blocks[*block_index].lines.get_mut(*line_index)
                }
                LineTarget::Furniture(block_index, line_index) => {
                    page.furniture[*block_index].lines.get_mut(*line_index)
                }
            };
            if let Some(line) = line {
                enrich_line_from_chars(line, &line_chars, &spaces_all);
            }
        }
    }

    for block in page.blocks.iter_mut() {
        if block.kind != "table" {
            continue;
        }
        let Some(table) = block.table.as_mut() else {
            continue;
        };
        for row in table.cells.iter_mut() {
            for cell in row.iter_mut() {
                let Some(cell) = cell else {
                    continue;
                };
                let Some(bbox) = cell.bbox else {
                    continue;
                };
                let (cx0, ctop, cx1, cbottom) = (bbox[0], bbox[1], bbox[2], bbox[3]);
                let cell_chars: Vec<&Char> = chars
                    .iter()
                    .filter(|ch| {
                        let cx = (ch.x0 + ch.x1) / 2.0;
                        let cy = (ch.top + ch.bottom) / 2.0;
                        cx0 + 0.2 <= cx
                            && cx <= cx1 - 0.2
                            && ctop + 0.2 <= cy
                            && cy <= cbottom - 0.2
                    })
                    .collect();
                if cell_chars.is_empty() {
                    continue;
                }
                let mut visual = cell_visual_lines(cell);
                let raw_all = lines_from_chars(&cell_chars);
                if cell.rotation.abs() < 1.0 {
                    let text_chars: Vec<&&Char> = cell_chars
                        .iter()
                        .filter(|ch| !ch.text.trim().is_empty())
                        .collect();
                    if let Some(first) = text_chars.iter().map(|ch| ch.top).reduce(f64::min) {
                        cell.text_top_offset = round2(first - ctop);
                    }
                }
                if cell.rotation.abs() >= 1.0 {
                    let mut rotated: Vec<&CharLine> =
                        raw_all.iter().filter(|line| line.rotation != 0.0).collect();
                    rotated.sort_by(|a, b| {
                        a.top
                            .partial_cmp(&b.top)
                            .unwrap_or(Ordering::Equal)
                            .then(a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal))
                    });
                    if rotated.len() != visual.len() {
                        continue;
                    }
                    let mut changed = false;
                    for (raw_line, line_runs) in rotated.iter().zip(visual.iter_mut()) {
                        let model_text: String = line_runs
                            .iter()
                            .map(|run| run.text.as_str())
                            .collect::<String>();
                        let raw_compact: String = raw_line.text.split_whitespace().collect();
                        if raw_compact.is_empty() || model_text.replace(' ', "") != raw_compact {
                            continue;
                        }
                        if line_runs.len() == 1 {
                            let compact_run: String =
                                line_runs[0].text.split_whitespace().collect();
                            if compact_run == raw_compact && line_runs[0].text != raw_line.text {
                                line_runs[0].text = raw_line.text.clone();
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        let new_text = visual
                            .iter()
                            .map(|runs| {
                                runs.iter().map(|run| run.text.as_str()).collect::<String>()
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        cell.text = new_text;
                    }
                    continue;
                }
                let mut cell_lines: Vec<&CharLine> = raw_all
                    .iter()
                    .filter(|line| line.rotation == 0.0 && !line.text.trim().is_empty())
                    .collect();
                cell_lines.sort_by(|a, b| {
                    a.top
                        .partial_cmp(&b.top)
                        .unwrap_or(Ordering::Equal)
                        .then(a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal))
                });
                if cell_lines.len() != visual.len() {
                    continue;
                }
                let mut boxes: Vec<Vec<[f64; 2]>> = Vec::new();
                let mut matched = true;
                for (line, line_runs) in cell_lines.iter().zip(visual.iter()) {
                    let line_text: String = line_runs
                        .iter()
                        .map(|run| run.text.as_str())
                        .collect::<String>();
                    let words: Vec<&str> = line_text.split_whitespace().collect();
                    let line_words: Vec<&str> =
                        line.words.iter().map(|word| word.0.as_str()).collect();
                    if words != line_words {
                        matched = false;
                        break;
                    }
                    boxes.push(line.words.iter().map(|word| [word.1, word.2]).collect());
                }
                if matched && !boxes.is_empty() && boxes.iter().all(|row| !row.is_empty()) {
                    cell.line_word_boxes = boxes;
                }
            }
        }
    }
}

/// Attach source-PDF word x-extents and rises to model lines/cells.
pub fn attach_word_positions(doc: &mut Document, path: &str) {
    if path.is_empty() {
        return;
    }
    let Some(pdfium) = pdfium() else {
        return;
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let document = match pdfium.load_pdf_from_byte_vec(bytes, None) {
        Ok(document) => document,
        Err(_) => return,
    };
    let page_count = document.pages().len() as usize;
    let limit = doc.pages.len().min(page_count);
    for (index, target_page) in doc.pages.iter_mut().enumerate().take(limit) {
        let Ok(page) = document.pages().get(index as i32) else {
            continue;
        };
        if !matches!(page.rotation(), Ok(PdfPageRenderRotation::None)) {
            continue;
        }
        let height = page.height().value as f64;
        let chars = extract_chars(&page, height);
        if chars.is_empty() {
            continue;
        }
        attach_for_page(target_page, &chars);
    }
}

/// True when the document has non-empty lines without word boxes (mirrors the
/// guard before calling `attach_word_positions` in `render/docx.py`).
pub fn needs_word_positions(doc: &Document) -> bool {
    if doc.engine == "native" || doc.source.is_empty() {
        return false;
    }
    doc.pages
        .iter()
        .flat_map(|page| page.blocks.iter())
        .flat_map(|block| block.lines.iter())
        .any(|line| !line.text.trim().is_empty() && line.word_boxes.is_empty())
}
