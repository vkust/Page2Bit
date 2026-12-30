//! Flow-mode OCR grouping ported from `src/pdftoall/render/docx.py`
//! (`_runs_of`, `_concat_runs`, `_group_ocr_lines`, `_prepare_flow_blocks`).

use std::sync::LazyLock;

use regex::Regex;

use crate::model::{Block, Page, TextRun};

static OCR_BULLET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)^\s*(\d{1,3}[.)]|[-\u{2013}\u{2014}\u{2022}\u{25cf}\u{25aa}\u{25e6}])\s*(.*)$")
        .expect("OCR bullet regex")
});

fn bbox_valid(block: &Block) -> bool {
    let b = block.bbox;
    b[2] > b[0] && b[3] > b[1]
}

fn runs_of(block: &Block) -> Vec<TextRun> {
    if !block.runs.is_empty() {
        return block
            .runs
            .iter()
            .filter(|run| !run.text.is_empty())
            .cloned()
            .collect();
    }
    vec![TextRun {
        text: block.text.clone(),
        font_name: block.font_name.clone(),
        font_size: block.font_size,
        bold: block.bold,
        italic: block.italic,
        ..TextRun::default()
    }]
}

fn concat_runs(first: &[TextRun], second: &[TextRun], separator: &str) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = first
        .iter()
        .filter(|run| !run.text.is_empty())
        .cloned()
        .collect();
    let right: Vec<TextRun> = second
        .iter()
        .filter(|run| !run.text.is_empty())
        .cloned()
        .collect();
    if out.is_empty() {
        return right;
    }
    if !separator.is_empty() {
        let append_separator =
            !(separator == " " && out.last().is_some_and(|run| run.text.ends_with(' ')));
        if append_separator {
            let last = out.last().expect("non-empty out");
            let right_bold = right.first().map(|run| run.bold).unwrap_or(false);
            let right_italic = right.first().map(|run| run.italic).unwrap_or(false);
            let right_font = right
                .first()
                .map(|run| run.font_name.as_str())
                .unwrap_or(last.font_name.as_str());
            if last.bold == right_bold
                && last.italic == right_italic
                && last.font_name == right_font
            {
                let last = out.last_mut().expect("non-empty out");
                last.text.push_str(separator);
            } else {
                let mut spacer = last.clone();
                spacer.text = separator.to_string();
                out.push(spacer);
            }
        }
    }
    out.extend(right);
    out
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

fn all_runs_bold(runs: &[TextRun]) -> bool {
    runs.iter()
        .filter(|run| !run.text.trim().is_empty())
        .all(|run| run.bold)
}

fn all_runs_italic(runs: &[TextRun]) -> bool {
    runs.iter()
        .filter(|run| !run.text.trim().is_empty())
        .all(|run| run.italic)
}

fn ends_sentence_punctuation(text: &str) -> bool {
    text.trim()
        .chars()
        .last()
        .is_some_and(|ch| matches!(ch, '.' | ';' | ':' | '!' | '?'))
}

fn center_y(bbox: [f64; 4]) -> f64 {
    (bbox[1] + bbox[3]) / 2.0
}

fn union_bbox<'a>(blocks: impl Iterator<Item = &'a Block>) -> [f64; 4] {
    let mut bbox = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for block in blocks {
        bbox[0] = bbox[0].min(block.bbox[0]);
        bbox[1] = bbox[1].min(block.bbox[1]);
        bbox[2] = bbox[2].max(block.bbox[2]);
        bbox[3] = bbox[3].max(block.bbox[3]);
    }
    bbox
}

/// Merge reconstructed OCR line fragments into editable paragraphs/lists.
pub fn group_ocr_lines(run: &[Block], content_w: f64) -> Vec<Block> {
    if run.is_empty() {
        return Vec::new();
    }
    let heights: Vec<f64> = run
        .iter()
        .map(|block| (block.bbox[3] - block.bbox[1]).max(1.0))
        .collect();
    let med_h = median(&heights);
    let row_tol = (med_h * 0.45).max(2.0);
    let mut remaining = run.to_vec();
    remaining.sort_by(|a, b| center_y(a.bbox).total_cmp(&center_y(b.bbox)));
    let mut row_groups: Vec<Vec<Block>> = Vec::new();
    for block in remaining {
        let center = center_y(block.bbox);
        if let Some(last) = row_groups.last_mut() {
            let last_center =
                last.iter().map(|b| center_y(b.bbox)).sum::<f64>() / last.len() as f64;
            if (center - last_center).abs() <= row_tol {
                last.push(block);
                continue;
            }
        }
        row_groups.push(vec![block]);
    }

    let mut merged: Vec<Block> = Vec::new();
    for mut row_group in row_groups {
        row_group.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        let mut fragments: Vec<Block> = Vec::new();
        for block in row_group {
            if let Some(prev) = fragments.last() {
                let gap = block.bbox[0] - prev.bbox[2];
                if gap <= (med_h * 5.0).max(48.0) {
                    let bbox = [
                        prev.bbox[0].min(block.bbox[0]),
                        prev.bbox[1].min(block.bbox[1]),
                        prev.bbox[2].max(block.bbox[2]),
                        prev.bbox[3].max(block.bbox[3]),
                    ];
                    let merged_runs = concat_runs(&runs_of(prev), &runs_of(&block), " ");
                    let mut updated = prev.clone();
                    updated.text = format!("{} {}", prev.text.trim_end(), block.text.trim_start());
                    updated.bbox = bbox;
                    updated.runs = merged_runs;
                    updated.bold = all_runs_bold(&updated.runs);
                    updated.italic = all_runs_italic(&updated.runs);
                    *fragments.last_mut().expect("non-empty fragments") = updated;
                    continue;
                }
            }
            fragments.push(block);
        }
        if fragments.len() == 2 {
            let left = fragments[0].clone();
            let right = fragments[1].clone();
            let no_bullets =
                !OCR_BULLET_RE.is_match(&left.text) && !OCR_BULLET_RE.is_match(&right.text);
            if left.kind == "paragraph"
                && right.kind == "paragraph"
                && left.bold == right.bold
                && left.italic == right.italic
                && ((left.font_size) - (right.font_size)).abs() <= 1.0
                && no_bullets
            {
                let bbox = [
                    left.bbox[0].min(right.bbox[0]),
                    left.bbox[1].min(right.bbox[1]),
                    left.bbox[2].max(right.bbox[2]),
                    left.bbox[3].max(right.bbox[3]),
                ];
                let tab_runs = concat_runs(&runs_of(&left), &runs_of(&right), "\t");
                let mut value = left;
                value.text = format!("{}\t{}", value.text.trim_end(), right.text.trim_start());
                value.bbox = bbox;
                value.tab_stop = right.bbox[0];
                value.runs = tab_runs;
                value.bold = all_runs_bold(&value.runs);
                value.italic = all_runs_italic(&value.runs);
                merged.push(value);
                continue;
            }
        }
        merged.extend(fragments);
    }

    if merged.is_empty() {
        return Vec::new();
    }
    let x_tol = (0.055 * content_w).max(22.0);
    let mut out: Vec<Block> = Vec::new();
    let mut index = 0usize;
    while index < merged.len() {
        let first = merged[index].clone();
        if first.kind == "heading" || first.text.contains('\t') {
            out.push(first);
            index += 1;
            continue;
        }
        let bullet_captures = if first.text.is_empty() {
            None
        } else {
            OCR_BULLET_RE.captures(&first.text)
        };
        let bullet_body = bullet_captures
            .as_ref()
            .and_then(|caps| caps.get(2))
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();
        let is_bullet = bullet_captures.is_some() && !bullet_body.is_empty();
        let mut group: Vec<Block> = vec![first.clone()];
        let mut j = index + 1;
        while j < merged.len() {
            let nxt = &merged[j];
            let prev = group.last().expect("non-empty group");
            if group[0].bbox[0] > 0.55 * content_w {
                break;
            }
            if nxt.kind == "heading" || (!nxt.text.is_empty() && OCR_BULLET_RE.is_match(&nxt.text))
            {
                break;
            }
            if prev.text.contains('\t') || nxt.text.contains('\t') {
                break;
            }
            if prev.bold != nxt.bold || prev.italic != nxt.italic {
                break;
            }
            if (prev.font_size - nxt.font_size).abs() > 1.0 {
                break;
            }
            let prev_cy = center_y(prev.bbox);
            let nxt_cy = center_y(nxt.bbox);
            let pitch = nxt_cy - prev_cy;
            let line_h = (prev.bbox[3] - prev.bbox[1]).max(nxt.bbox[3] - nxt.bbox[1]);
            if pitch < line_h * 0.4 || pitch > (line_h * 2.4).max(28.0) {
                break;
            }
            if nxt.bbox[0] > prev.bbox[0] + x_tol {
                break;
            }
            if prev.bbox[0] - nxt.bbox[0] > (0.15 * content_w).max(60.0) {
                break;
            }
            if ends_sentence_punctuation(&prev.text) {
                break;
            }
            group.push(nxt.clone());
            j += 1;
        }

        let bbox = union_bbox(group.iter());
        if is_bullet {
            let (marker_raw, _) = {
                let caps = bullet_captures.as_ref().expect("bullet captures");
                let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("•");
                (
                    marker.to_string(),
                    caps.get(2).map(|m| m.as_str().to_string()),
                )
            };
            let marker = if marker_raw
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_digit())
            {
                marker_raw.clone()
            } else {
                "•".to_string()
            };
            let mut text = bullet_body;
            if marker_raw
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_digit())
            {
                let first_char = text.chars().next();
                if matches!(first_char, Some('-' | '\u{2013}' | '\u{2014}')) {
                    let start = first_char.expect("checked").len_utf8();
                    text = text[start..].trim_start().to_string();
                }
            }
            for nxt in &group[1..] {
                text.push(' ');
                text.push_str(nxt.text.trim());
            }
            let trimmed = text.trim().to_string();
            let bullet_runs = vec![TextRun {
                text: trimmed.clone(),
                font_name: first.font_name.clone(),
                font_size: first.font_size,
                bold: first.bold,
                italic: first.italic,
                underline: false,
                color: String::new(),
                rise: 0.0,
            }];
            let mut value = first;
            value.kind = "bullet".to_string();
            value.text = trimmed;
            value.bbox = bbox;
            value.marker = marker;
            value.runs = bullet_runs;
            out.push(value);
        } else {
            let mut text = first.text.trim().to_string();
            let mut combined_runs = runs_of(&first);
            for nxt in &group[1..] {
                let part = nxt.text.trim();
                let first_part_char = part.chars().next();
                if text.ends_with('-') && first_part_char.is_some_and(|ch| ch.is_lowercase()) {
                    text.pop();
                    text.push_str(part);
                    let last_ends_with_dash = combined_runs
                        .last()
                        .is_some_and(|run| run.text.trim_end().ends_with('-'));
                    if last_ends_with_dash {
                        if let Some(last) = combined_runs.last_mut() {
                            let trimmed = last.text.trim_end().to_string();
                            last.text = trimmed[..trimmed.len() - 1].to_string();
                        }
                    }
                    combined_runs = concat_runs(&combined_runs, &runs_of(nxt), "");
                } else {
                    text.push('\n');
                    text.push_str(part);
                    combined_runs = concat_runs(&combined_runs, &runs_of(nxt), "\n");
                }
            }
            let mut first_line_indent = 0.0;
            if group.len() > 1 {
                let first_x = group[0].bbox[0];
                let continuation_x = group[1..]
                    .iter()
                    .map(|b| b.bbox[0])
                    .fold(f64::INFINITY, f64::min);
                let indent = first_x - continuation_x;
                if (4.0..=72.0).contains(&indent) {
                    first_line_indent = indent;
                }
            }
            let align =
                if group.len() > 1 && (group[0].bbox[2] - group[0].bbox[0]) >= 0.70 * content_w {
                    "justify"
                } else {
                    ""
                };
            let mut value = first;
            value.text = text;
            value.bbox = bbox;
            value.bold = all_runs_bold(&combined_runs);
            value.italic = all_runs_italic(&combined_runs);
            value.runs = combined_runs;
            value.align = align.to_string();
            value.first_line_indent = first_line_indent;
            value.space_before = 0.0;
            value.space_after = 0.0;
            out.push(value);
        }
        index = j;
    }
    out
}

/// Prepare blocks for flow rendering: merge OCR line runs, merge a heading
/// continuation into the previous OCR paragraph, and annotate vertical rhythm.
pub fn prepare_flow_blocks(page: &Page, content_w: f64) -> Vec<Block> {
    let mut result: Vec<Block> = Vec::new();
    let mut ocr_run: Vec<Block> = Vec::new();

    let flush = |ocr_run: &mut Vec<Block>, result: &mut Vec<Block>| {
        if !ocr_run.is_empty() {
            let run = std::mem::take(ocr_run);
            result.extend(group_ocr_lines(&run, content_w));
        }
    };

    for block in &page.blocks {
        if block.ocr_line && block.kind == "paragraph" {
            ocr_run.push(block.clone());
            continue;
        }
        flush(&mut ocr_run, &mut result);
        let merge_heading = if block.ocr_line && block.kind == "heading" && !result.is_empty() {
            let prev = result.last().expect("non-empty result");
            prev.ocr_line
                && (prev.kind == "paragraph" || prev.kind == "bullet")
                && bbox_valid(block)
                && bbox_valid(prev)
                && {
                    let prev_cy = center_y(prev.bbox);
                    let nxt_cy = center_y(block.bbox);
                    let pitch = nxt_cy - prev_cy;
                    let line_h = (prev.bbox[3] - prev.bbox[1]).max(block.bbox[3] - block.bbox[1]);
                    (line_h * 0.4) <= pitch
                        && pitch <= (line_h * 2.4).max(28.0)
                        && block.bbox[0] <= prev.bbox[0] + (0.055 * content_w).max(22.0)
                        && prev.bbox[0] - block.bbox[0] <= (0.15 * content_w).max(60.0)
                        && !ends_sentence_punctuation(&prev.text)
                }
        } else {
            false
        };
        if merge_heading {
            let prev = result.last().expect("non-empty result").clone();
            let bbox = [
                prev.bbox[0].min(block.bbox[0]),
                prev.bbox[1].min(block.bbox[1]),
                prev.bbox[2].max(block.bbox[2]),
                prev.bbox[3].max(block.bbox[3]),
            ];
            let runs = concat_runs(&runs_of(&prev), &runs_of(block), " ");
            let mut updated = prev;
            updated.text = format!("{} {}", updated.text.trim_end(), block.text.trim());
            updated.bbox = bbox;
            updated.bold = updated.bold || block.bold;
            updated.italic = updated.italic || block.italic;
            updated.runs = runs;
            *result.last_mut().expect("non-empty result") = updated;
            continue;
        }
        result.push(block.clone());
    }
    flush(&mut ocr_run, &mut result);

    let mut annotated: Vec<Block> = Vec::with_capacity(result.len());
    for index in 0..result.len() {
        let mut block = result[index].clone();
        if block.ocr_line
            && matches!(
                block.kind.as_str(),
                "paragraph" | "heading" | "bullet" | "caption"
            )
        {
            let mut before = 0.0;
            let mut after = 0.0;
            if index > 0 && bbox_valid(&block) && bbox_valid(&result[index - 1]) {
                let gap = block.bbox[1] - result[index - 1].bbox[3];
                if gap > 0.0 && gap < 120.0 {
                    before = (gap - 2.2).clamp(0.0, 48.0);
                }
            }
            if index + 1 < result.len()
                && (result[index + 1].kind == "table" || result[index + 1].kind == "image")
                && bbox_valid(&block)
                && bbox_valid(&result[index + 1])
            {
                let gap = result[index + 1].bbox[1] - block.bbox[3];
                if gap > 0.0 && gap < 120.0 {
                    after = (gap - 2.2).clamp(0.0, 36.0);
                }
            }
            if before != 0.0 || after != 0.0 || block.first_line_indent != 0.0 {
                block.space_before = before;
                block.space_after = after;
            }
        }
        annotated.push(block);
    }
    annotated
}
