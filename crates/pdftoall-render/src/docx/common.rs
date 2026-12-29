//! Shared helpers for the DOCX layout and flow renderers.

use regex::Regex;

use crate::model::{sanitize_text, Block, TextLine, TextRun};

pub const EMU_PER_PT: f64 = 12700.0;
pub const TWIPS_PER_PT: f64 = 20.0;

pub const XML_NS: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:v="urn:schemas-microsoft-com:vml" "#,
    r#"xmlns:o="urn:schemas-microsoft-com:office:office" "#,
    r#"xmlns:w10="urn:schemas-microsoft-com:office:word""#
);

pub const BULLET_MARKERS: &str = "•●■◆□❖▪◦";

pub fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn escape_attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Python `round(value, digits)` (round-half-even on the binary double).
pub fn py_round(value: f64, digits: usize) -> f64 {
    let text = format!("{:.*}", digits, value);
    text.parse().unwrap_or(value)
}

pub fn round_int(value: f64) -> i64 {
    py_round(value, 0) as i64
}

/// `_twips(points)`: `round(points * 20)`.
pub fn twips(points: f64) -> i64 {
    round_int(points * TWIPS_PER_PT)
}

/// `_emu(points)`: `round(points * 12700)`.
pub fn emu(points: f64) -> i64 {
    round_int(points * EMU_PER_PT)
}

/// Python `Pt(points).emu`: `int(points * 12700)` (truncated toward zero).
pub fn pt_emu_trunc(points: f64) -> i64 {
    (points * EMU_PER_PT) as i64
}

pub fn clamp(value: f64, low: f64, high: f64) -> f64 {
    value.max(low).min(high)
}

pub fn hex_color(color: &str, fallback: &str) -> String {
    let mut value = color.trim().trim_start_matches('#').to_ascii_uppercase();
    if value.len() == 3 {
        value = value.chars().flat_map(|ch| [ch, ch]).collect();
    }
    if value.len() == 6 && value.bytes().all(|ch| ch.is_ascii_hexdigit()) {
        value
    } else {
        fallback.to_string()
    }
}

pub fn toc_leader_regex() -> &'static Regex {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?:…{2,}|\.{4,}|(?:\.\s*){4,})").expect("toc leader regex")
    });
    &RE
}

pub fn trailing_number_regex() -> &'static Regex {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"^(.*?)(\s+)(\d{1,3})\s*$").expect("toc trailing number regex")
    });
    &RE
}

/// Python truthiness `a or b` for strings.
pub fn or_str<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() {
        fallback
    } else {
        value
    }
}

/// Python truthiness `a or b` for numbers (0.0 is falsy).
pub fn or_num(value: f64, fallback: f64) -> f64 {
    if value == 0.0 {
        fallback
    } else {
        value
    }
}

/// Chained `value or fallback` for three strings.
pub fn or_str3<'a>(a: &'a str, b: &'a str, c: &'a str) -> &'a str {
    if !a.is_empty() {
        a
    } else if !b.is_empty() {
        b
    } else {
        c
    }
}

pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

pub fn char_prefix(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

pub fn word_baseline_offset(line_height: f64) -> f64 {
    0.787 * line_height + 0.2
}

pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let len = sorted.len();
    if len == 0 {
        return 0.0;
    }
    if len % 2 == 1 {
        sorted[len / 2]
    } else {
        (sorted[len / 2 - 1] + sorted[len / 2]) / 2.0
    }
}

/// `_wrap_line_count` used by `estimate_font_size`.
pub fn wrap_line_count(text: &str, font_size: f64, width: f64) -> i64 {
    let width = width.max(font_size * 0.6);
    let capacity = width / (font_size * 0.5).max(0.1);
    let mut lines = 1.0_f64;
    let mut used = 0.0_f64;
    for word in text.split_whitespace() {
        let word_len = word.chars().count() as f64;
        if used == 0.0 {
            if word_len > capacity {
                let extra = (word_len / capacity).ceil() - 1.0;
                lines += extra;
                used = word_len - extra * capacity;
            } else {
                used = word_len;
            }
        } else if used + 1.15 + word_len <= capacity {
            used += 1.15 + word_len;
        } else {
            lines += 1.0;
            if word_len > capacity {
                let extra = (word_len / capacity).ceil() - 1.0;
                lines += extra;
                used = word_len - extra * capacity;
            } else {
                used = word_len;
            }
        }
    }
    lines.max(1.0) as i64
}

pub fn estimate_font_size(text: &str, width: f64, height: f64, default: f64) -> f64 {
    let clean = sanitize_text(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() || width <= 1.0 || height <= 1.0 {
        return default;
    }
    let mut best = clamp(default, 6.0, 36.0);
    let mut best_error = f64::INFINITY;
    let mut size = 5.0_f64;
    while size <= 42.0 {
        let lines = wrap_line_count(&clean, size, width) as f64;
        let expected_height = (lines - 1.0) * size * 1.15 + size * 0.89;
        let error = (expected_height - height).abs();
        if error < best_error {
            best_error = error;
            best = size;
        }
        size += 0.25;
    }
    py_round(clamp(best, 5.0, 42.0), 1)
}

/// Split a list line starting with a bullet into marker + body runs.
pub fn split_bullet_runs(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
) -> Option<(TextRun, Vec<TextRun>)> {
    let body_x = line.marker_body_x;
    if body_x <= 0.0 {
        return None;
    }
    let mut runs: Vec<TextRun> = line
        .runs
        .iter()
        .filter(|run| !run.text.is_empty())
        .cloned()
        .collect();
    if runs.is_empty() {
        runs.push(TextRun {
            text: line.text.clone(),
            font_name: or_str(&line.font_name, &block.font_name).to_string(),
            font_size: or_num(line.font_size, block.font_size),
            bold: line.bold || block.bold,
            italic: line.italic || block.italic,
            color: or_str(&line.color, &block.color).to_string(),
            ..TextRun::default()
        });
    }
    let first = runs[0].clone();
    let stripped = first.text.trim_start();
    let marker = stripped.chars().next()?;
    if !BULLET_MARKERS.contains(marker) {
        return None;
    }
    let first_rest: String = stripped.chars().skip(1).collect();
    let mut rest_specs: Vec<TextRun> = Vec::new();
    if !first_rest.is_empty() {
        rest_specs.push(TextRun {
            text: first_rest,
            ..first.clone()
        });
    }
    rest_specs.extend(runs[1..].iter().cloned());
    let mut cleaned: Vec<TextRun> = Vec::new();
    let mut trimming = true;
    for run in rest_specs {
        let mut text = run.text.clone();
        if trimming {
            let stripped = text.trim_start().to_string();
            if stripped.is_empty() {
                continue;
            }
            text = stripped;
            trimming = false;
        }
        cleaned.push(TextRun {
            text,
            ..run.clone()
        });
    }
    if cleaned.is_empty() {
        return None;
    }
    let marker_run = TextRun {
        text: marker.to_string(),
        font_name: or_str3(&first.font_name, &line.font_name, default_font).to_string(),
        font_size: if first.font_size != 0.0 {
            first.font_size
        } else if line.font_size != 0.0 {
            line.font_size
        } else {
            body_size
        },
        bold: first.bold,
        italic: first.italic,
        underline: first.underline,
        color: if !first.color.is_empty() {
            first.color.clone()
        } else if !line.color.is_empty() {
            line.color.clone()
        } else {
            block.color.clone()
        },
        rise: first.rise,
    };
    Some((marker_run, cleaned))
}

/// `_trim_trailing_whitespace_runs`.
pub fn trim_trailing_whitespace_runs(runs: &[TextRun]) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = runs
        .iter()
        .filter(|run| !run.text.is_empty())
        .cloned()
        .collect();
    while let Some(last) = out.last_mut() {
        let trimmed = last.text.trim_end().to_string();
        if !trimmed.is_empty() {
            last.text = trimmed;
            break;
        }
        out.pop();
    }
    out
}

/// `_split_trailing_number_runs` from docx_layout (also used by flow TOC).
pub fn split_trailing_number_runs(
    line: &TextLine,
    block: &Block,
) -> Option<(Vec<TextRun>, TextRun)> {
    let text = line.text.as_str();
    if !toc_leader_regex().is_match(text) {
        return None;
    }
    let captures = trailing_number_regex().captures(text)?;
    let number = captures.get(3)?.as_str().to_string();
    let keep_len = char_len(captures.get(1)?.as_str());
    let runs: Vec<TextRun> = if !line.runs.is_empty() {
        line.runs.clone()
    } else {
        vec![TextRun {
            text: text.to_string(),
            font_name: or_str(&line.font_name, &block.font_name).to_string(),
            font_size: or_num(line.font_size, block.font_size),
            bold: line.bold || block.bold,
            italic: line.italic || block.italic,
            color: or_str(&line.color, &block.color).to_string(),
            ..TextRun::default()
        }]
    };
    let mut kept: Vec<TextRun> = Vec::new();
    let mut consumed = 0usize;
    let number_style = runs.last()?.clone();
    for run in &runs {
        let run_text = run.text.as_str();
        let run_start = consumed;
        let run_len = char_len(run_text);
        let run_end = consumed + run_len;
        consumed = run_end;
        if run_start >= keep_len {
            continue;
        }
        let take = run_len.min(keep_len - run_start);
        let piece = char_prefix(run_text, take);
        if !piece.is_empty() {
            kept.push(TextRun {
                text: piece,
                ..run.clone()
            });
        }
    }
    if kept.is_empty() {
        return None;
    }
    let kept = trim_trailing_whitespace_runs(&kept);
    let number_run = TextRun {
        text: number,
        font_name: or_str3(&number_style.font_name, &line.font_name, &block.font_name).to_string(),
        font_size: if number_style.font_size != 0.0 {
            number_style.font_size
        } else if line.font_size != 0.0 {
            line.font_size
        } else {
            block.font_size
        },
        bold: number_style.bold,
        italic: number_style.italic,
        underline: number_style.underline,
        color: if !number_style.color.is_empty() {
            number_style.color.clone()
        } else if !line.color.is_empty() {
            line.color.clone()
        } else {
            block.color.clone()
        },
        rise: number_style.rise,
    };
    Some((kept, number_run))
}
