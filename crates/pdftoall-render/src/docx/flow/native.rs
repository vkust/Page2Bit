//! Native flow DOCX renderer (ported from `_render_flow_docx` in docx.py).
#![allow(clippy::needless_range_loop)]

use std::collections::HashSet;

use regex::Regex;

use super::super::common::*;
use super::super::layout::block_textbox_xml;
use super::super::metrics::{flow_line_specs, line_stretch_amount, measure_word_width};
use super::super::package::{
    anchored_picture_run_xml, inline_picture_run_xml, CoreProps, DocxBuilder, SectionProps,
    StyleConfig,
};
use super::background::{add_page_background_anchor, background_horizontal_rules, BackgroundRule};
use super::*;
use crate::model::{sanitize_text, Block, Document, TextLine, TextRun};

static LIST_MARKER_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(
        r"^\s*(?:[\u{2022}\u{25cf}\u{25a0}\u{25c6}\u{25a1}\u{2756}\u{25aa}\u{25e6}\-\u{2013}\u{2014}*]|\d+[.)]|[A-Za-z\u{0410}-\u{044f}\u{0401}\u{0451}][.)])\s*",
    )
    .expect("list marker regex")
});

fn line_has_list_marker(text: &str) -> bool {
    LIST_MARKER_RE.is_match(text)
}

fn block_line_has_marker(current: &str, marker: &str) -> bool {
    let current = current.trim_start();
    let marker = marker.trim();
    if current.is_empty() {
        return true;
    }
    if !marker.is_empty() && current.starts_with(marker) {
        return true;
    }
    let core = marker.trim_end_matches(['.', ')']);
    if !core.is_empty() && current.starts_with(core) {
        let rest = &current[core.len()..];
        if rest.is_empty() || rest.chars().next().is_some_and(|ch| ch.is_whitespace()) {
            return true;
        }
    }
    line_has_list_marker(current)
}

fn is_lettered_marker(marker: &str) -> bool {
    let marker = marker.trim();
    let mut chars = marker.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(second) = chars.next() else {
        return false;
    };
    first.is_alphabetic() && (second == '.' || second == ')')
}

fn line_has_uneven_gaps(line: &TextLine) -> bool {
    let boxes = &line.word_boxes;
    if boxes.len() < 2 {
        return false;
    }
    let gaps: Vec<f64> = (0..boxes.len() - 1)
        .map(|i| (boxes[i + 1][0] - boxes[i][1]).max(0.0))
        .collect();
    let max = gaps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = gaps.iter().copied().fold(f64::INFINITY, f64::min);
    max - min > 1.0
}

fn flow_lines_need_split(lines: &[TextLine]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let baselines: Vec<f64> = lines.iter().map(|line| line.baseline).collect();
    if baselines.iter().any(|value| *value <= 0.0) {
        return false;
    }
    let pitches: Vec<f64> = (1..baselines.len())
        .map(|i| baselines[i] - baselines[i - 1])
        .collect();
    if pitches.iter().any(|pitch| *pitch <= 0.5) {
        return false;
    }
    let median = median(&pitches);
    let cumulative = baselines
        .iter()
        .enumerate()
        .map(|(index, value)| (value - (baselines[0] + index as f64 * median)).abs())
        .fold(0.0_f64, f64::max);
    cumulative > 0.9
}

fn dedupe_tab_stops(stops: &[f64]) -> Vec<f64> {
    let mut sorted = stops.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mut result: Vec<f64> = Vec::new();
    for stop in sorted {
        if stop <= 0.25 {
            continue;
        }
        if let Some(last) = result.last() {
            if (stop - *last).abs() <= 0.25 {
                continue;
            }
        }
        result.push(py_round(stop, 2));
    }
    result
}

fn tab_key(stop: f64) -> i64 {
    (stop * 100.0).round() as i64
}

fn add_line_tab_stops(para: &mut FlowPara, line: &TextLine, left: f64, added: &mut HashSet<i64>) {
    for stop_abs in &line.tab_stops {
        let stop = py_round(*stop_abs - left, 2);
        let key = tab_key(stop);
        if stop > 0.25 && !added.contains(&key) {
            para.add_tab_stop(stop, "left");
            added.insert(key);
        }
    }
}

fn add_tabs_to_target(para: &mut FlowPara, target: f64, cursor_rel: f64, stops: &[f64]) {
    if target <= cursor_rel + 0.05 {
        return;
    }
    let count = stops
        .iter()
        .filter(|stop| **stop > cursor_rel + 0.01 && **stop <= target + 0.26)
        .count();
    let count = if count == 0 { 1 } else { count };
    for _ in 0..count {
        para.add_tab();
    }
}

fn concat_specs_text(specs: &[TextRun]) -> String {
    specs.iter().map(|spec| spec.text.as_str()).collect()
}

fn patch_space_after(xml: &str, pt: f64) -> String {
    let after = format!(r#"w:after="{}""#, pt_length_twips(pt));
    let Some(pstart) = xml.find("<w:pPr>") else {
        return xml.to_string();
    };
    if let Some(spacing_rel) = xml[pstart..].find("<w:spacing") {
        let sstart = pstart + spacing_rel;
        let Some(close_rel) = xml[sstart..].find("/>") else {
            return xml.to_string();
        };
        let send = sstart + close_rel + 2;
        let tag = &xml[sstart..send];
        let inner = &tag[..tag.len() - 2];
        let newtag = if let Some(a_rel) = inner.find("w:after=") {
            let after_start = a_rel + "w:after=".len();
            let rest = &inner[after_start..];
            if let Some(rest) = rest.strip_prefix('"') {
                if let Some(endq) = rest.find('"') {
                    format!("{}{}{}", &inner[..a_rel], after, &rest[endq + 1..])
                } else {
                    format!("{inner} {after}")
                }
            } else {
                format!("{inner} {after}")
            }
        } else {
            format!("{inner} {after}")
        };
        return format!("{}{newtag}/>{}", &xml[..sstart], &xml[send..]);
    }
    let Some(pend_rel) = xml[pstart..].find("</w:pPr>") else {
        return xml.to_string();
    };
    let pend = pstart + pend_rel;
    let insertion = format!("<w:spacing {after}/>");
    let before = &xml[pstart + 7..pend];
    let mut insert_offset = pend;
    for needle in [
        "<w:ind",
        "<w:contextualSpacing",
        "<w:jc",
        "<w:textDirection",
    ] {
        if let Some(pos) = before.find(needle) {
            let abs = pstart + 7 + pos;
            if abs < insert_offset {
                insert_offset = abs;
            }
        }
    }
    format!(
        "{}{insertion}{}",
        &xml[..insert_offset],
        &xml[insert_offset..]
    )
}

fn merge_flow_row_fragments(blocks: &[Block]) -> Vec<Block> {
    let eligible_kinds = ["paragraph", "bullet", "heading", "caption"];
    let mut eligible: Vec<((usize, usize), usize)> = Vec::new();
    for (block_index, block) in blocks.iter().enumerate() {
        if !eligible_kinds.contains(&block.kind.as_str())
            || block.ocr_line
            || block.lines.is_empty()
            || toc_leader_regex().is_match(&block.text)
            || (block.kind == "paragraph" && is_prose_block(block))
        {
            continue;
        }
        for (line_index, line) in block.lines.iter().enumerate() {
            if line.text.trim().is_empty() {
                continue;
            }
            eligible.push(((block_index, line_index), block_index));
        }
    }
    if eligible.len() < 2 {
        return blocks.to_vec();
    }
    let row_key = |key: (usize, usize)| -> (f64, f64) {
        let block = &blocks[key.0];
        let line = &block.lines[key.1];
        let baseline = if line.baseline > 0.0 {
            line.baseline
        } else {
            (line.bbox[1] + line.bbox[3]) / 2.0
        };
        (baseline, line.bbox[0])
    };
    let mut ordered: Vec<(usize, usize)> = eligible.iter().map(|(key, _)| *key).collect();
    ordered.sort_by(|a, b| {
        let ka = row_key(*a);
        let kb = row_key(*b);
        ka.0.total_cmp(&kb.0).then_with(|| ka.1.total_cmp(&kb.1))
    });
    let mut groups: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut group_base: Vec<f64> = Vec::new();
    for key in ordered {
        let (base, _x) = row_key(key);
        if let Some(last) = groups.last_mut() {
            if (base - *group_base.last().unwrap()).abs() <= 2.5 {
                last.push(key);
                continue;
            }
        }
        groups.push(vec![key]);
        group_base.push(base);
    }
    let mut removed: HashSet<(usize, usize)> = HashSet::new();
    let mut replacements: Vec<((usize, usize), TextLine)> = Vec::new();
    for group in &groups {
        if group.len() < 2 {
            continue;
        }
        let mut fragments = group.clone();
        fragments.sort_by(|a, b| {
            let xa = blocks[a.0].lines[a.1].bbox[0];
            let xb = blocks[b.0].lines[b.1].bbox[0];
            xa.total_cmp(&xb)
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });
        let lines: Vec<&TextLine> = fragments
            .iter()
            .map(|key| &blocks[key.0].lines[key.1])
            .collect();
        let overlaps = (0..lines.len() - 1).any(|i| lines[i + 1].bbox[0] < lines[i].bbox[2] - 2.0);
        if overlaps {
            continue;
        }
        let owner_key = group[0];
        let owner_line = &blocks[owner_key.0].lines[owner_key.1];
        let mut merged_runs: Vec<TextRun> = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                merged_runs.push(TextRun {
                    text: "\t".to_string(),
                    font_name: owner_line.font_name.clone(),
                    font_size: owner_line.font_size,
                    color: owner_line.color.clone(),
                    ..TextRun::default()
                });
            }
            if !line.runs.is_empty() {
                merged_runs.extend(line.runs.iter().filter(|run| !run.text.is_empty()).cloned());
            } else {
                merged_runs.push(TextRun {
                    text: line.text.clone(),
                    font_name: or_str(&line.font_name, &owner_line.font_name).to_string(),
                    font_size: or_num(line.font_size, owner_line.font_size),
                    bold: line.bold || owner_line.bold,
                    italic: line.italic || owner_line.italic,
                    color: or_str(&line.color, &owner_line.color).to_string(),
                    ..TextRun::default()
                });
            }
        }
        let baselines: Vec<f64> = lines
            .iter()
            .map(|line| line.baseline)
            .filter(|value| *value > 0.0)
            .collect();
        let merged = TextLine {
            text: lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\t"),
            bbox: [
                lines
                    .iter()
                    .map(|l| l.bbox[0])
                    .fold(f64::INFINITY, f64::min),
                lines
                    .iter()
                    .map(|l| l.bbox[1])
                    .fold(f64::INFINITY, f64::min),
                lines
                    .iter()
                    .map(|l| l.bbox[2])
                    .fold(f64::NEG_INFINITY, f64::max),
                lines
                    .iter()
                    .map(|l| l.bbox[3])
                    .fold(f64::NEG_INFINITY, f64::max),
            ],
            baseline: if baselines.is_empty() {
                0.0
            } else {
                median(&baselines)
            },
            runs: merged_runs,
            tab_stops: lines[1..].iter().map(|line| line.bbox[0]).collect(),
            font_size: owner_line.font_size,
            font_name: owner_line.font_name.clone(),
            bold: owner_line.bold,
            italic: owner_line.italic,
            color: owner_line.color.clone(),
            word_boxes: owner_line.word_boxes.clone(),
            marker_body_x: owner_line.marker_body_x,
        };
        replacements.push((owner_key, merged));
        for key in group {
            if *key != owner_key {
                removed.insert(*key);
            }
        }
    }
    let mut result: Vec<Block> = Vec::new();
    for (block_index, block) in blocks.iter().enumerate() {
        let has_replacement = replacements.iter().any(|(key, _)| key.0 == block_index);
        let has_removed = removed.iter().any(|key| key.0 == block_index);
        if !has_replacement && !has_removed {
            result.push(block.clone());
            continue;
        }
        let original_lines = &block.lines;
        let mut new_lines: Vec<TextLine> = Vec::new();
        for (line_index, line) in original_lines.iter().enumerate() {
            let key = (block_index, line_index);
            if removed.contains(&key) {
                continue;
            }
            if let Some((_, replacement)) = replacements.iter().find(|(k, _)| *k == key) {
                new_lines.push(replacement.clone());
            } else {
                new_lines.push(line.clone());
            }
        }
        if new_lines.is_empty() && !original_lines.is_empty() && (has_replacement || has_removed) {
            continue;
        }
        if new_lines == *original_lines {
            result.push(block.clone());
        } else {
            let mut copy = block.clone();
            copy.lines = new_lines;
            result.push(copy);
        }
    }
    result
}

fn flow_inline_image_ids(blocks: &[Block]) -> HashSet<usize> {
    let mut text_lines: Vec<&TextLine> = Vec::new();
    for block in blocks {
        if block.kind == "image" {
            continue;
        }
        for line in &block.lines {
            if line.text.trim().is_empty() {
                continue;
            }
            let (x0, top, x1, bottom) = (line.bbox[0], line.bbox[1], line.bbox[2], line.bbox[3]);
            if x1 > x0 && bottom > top {
                text_lines.push(line);
            }
        }
    }
    let mut inline: HashSet<usize> = HashSet::new();
    for (block_index, block) in blocks.iter().enumerate() {
        if block.kind != "image" {
            continue;
        }
        let Some(image) = block.image.as_ref() else {
            continue;
        };
        if image.data.is_empty() {
            continue;
        }
        let (x0, top, x1, bottom) = (block.bbox[0], block.bbox[1], block.bbox[2], block.bbox[3]);
        if x1 <= x0 || bottom <= top {
            continue;
        }
        let mut hits: Vec<(&TextLine, f64)> = Vec::new();
        for line in &text_lines {
            let (lx0, ltop, lx1, lbottom) =
                (line.bbox[0], line.bbox[1], line.bbox[2], line.bbox[3]);
            let line_h = lbottom - ltop;
            if line_h <= 0.0 {
                continue;
            }
            let overlap = bottom.min(lbottom) - top.max(ltop);
            if overlap < 0.45 * line_h {
                continue;
            }
            let hgap = if x1 < lx0 {
                lx0 - x1
            } else if x0 > lx1 {
                x0 - lx1
            } else {
                0.0
            };
            if hgap > 24.0 {
                continue;
            }
            hits.push((line, overlap / line_h));
        }
        if hits.is_empty() {
            continue;
        }
        let max_line_h = hits
            .iter()
            .map(|(line, _)| line.bbox[3] - line.bbox[1])
            .fold(f64::NEG_INFINITY, f64::max);
        if (bottom - top) > 4.5 * max_line_h {
            continue;
        }
        let baselines: Vec<f64> = hits
            .iter()
            .map(|(line, _)| line.baseline)
            .filter(|value| *value > 0.0)
            .collect();
        if baselines.len() >= 2 {
            let max = baselines.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min = baselines.iter().copied().fold(f64::INFINITY, f64::min);
            if max - min > 3.0 {
                continue;
            }
        }
        let tops: Vec<f64> = hits
            .iter()
            .map(|(line, _)| py_round(line.bbox[1], 1))
            .collect();
        if tops.len() >= 2 {
            let max = tops.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min = tops.iter().copied().fold(f64::INFINITY, f64::min);
            if max - min > 3.0 {
                continue;
            }
        }
        inline.insert(block_index);
    }
    inline
}

struct FlowRow {
    items: Vec<(usize, TextLine)>,
    top: f64,
    bottom: f64,
    height: f64,
    center: f64,
}

fn group_flow_rows(items: &[(usize, TextLine)]) -> Vec<FlowRow> {
    let mut ordered = items.to_vec();
    ordered.sort_by(|a, b| {
        a.1.bbox[1]
            .total_cmp(&b.1.bbox[1])
            .then_with(|| a.1.bbox[0].total_cmp(&b.1.bbox[0]))
    });
    let mut rows: Vec<FlowRow> = Vec::new();
    for (block_idx, line) in ordered {
        let top = line.bbox[1];
        let bottom = line.bbox[3];
        let height = (bottom - top).max(1.0);
        let center = (top + bottom) / 2.0;
        let mut placed = false;
        for row in &mut rows {
            let tolerance = 2.5_f64.max(0.35 * height.min(row.height));
            if (center - row.center).abs() <= tolerance {
                row.items.push((block_idx, line.clone()));
                row.top = row.top.min(top);
                row.bottom = row.bottom.max(bottom);
                row.height = (row.bottom - row.top).max(1.0);
                row.center = (row.top + row.bottom) / 2.0;
                placed = true;
                break;
            }
        }
        if !placed {
            rows.push(FlowRow {
                items: vec![(block_idx, line)],
                top,
                bottom,
                height,
                center,
            });
        }
    }
    for row in &mut rows {
        row.items
            .sort_by(|a, b| a.1.bbox[0].total_cmp(&b.1.bbox[0]));
    }
    rows.sort_by(|a, b| {
        a.top
            .total_cmp(&b.top)
            .then_with(|| a.items[0].1.bbox[0].total_cmp(&b.items[0].1.bbox[0]))
    });
    rows
}

struct NativeFlow {
    builder: DocxBuilder,
    body_size: f64,
    default_font: String,
    shape_id: i32,
    shapetype_done: bool,
    page_index: usize,
    page_pw: f64,
    page_ph: f64,
    page_right: f64,
    current_margins: [f64; 2],
    cursor: f64,
    pending_rules: Vec<BackgroundRule>,
    prev_para_idx: Option<usize>,
    anchor_slot: usize,
    anchor_para: FlowPara,
    positional: Vec<(usize, TextLine)>,
    active_number_num_id: u32,
    last_numbered_item: i64,
    last_was_numbered: bool,
}

impl NativeFlow {
    fn refresh_anchor(&mut self) {
        let xml = self.anchor_para.xml();
        self.builder.set_body(self.anchor_slot, xml);
    }

    fn add_rule_paragraph(&mut self, rule: &BackgroundRule) -> usize {
        let mut para = FlowPara::new();
        let sz = round_int(rule.thickness * 8.0).clamp(2, 48);
        para.bottom_border(sz, &hex_color(&rule.color, "000000"));
        para.set_alignment(Align::Left);
        let left_indent = (rule.x0 - self.current_margins[0]).max(0.0);
        let right_indent = (self.page_right - rule.x1).max(0.0);
        if left_indent > 0.01 {
            para.left_indent(left_indent);
        }
        if right_indent > 0.01 {
            para.right_indent(right_indent);
        }
        para.first_line_indent(0.0);
        let target_top = rule.y - 0.5;
        let gap = target_top - self.cursor;
        let actual_top = if gap > 0.01 {
            para.space_before(py_round(gap, 2));
            target_top
        } else {
            para.space_before(0.0);
            self.cursor
        };
        para.space_after(0.0);
        para.line_spacing_pt(1.0);
        self.cursor = actual_top + 1.0;
        self.builder.push_body_slot(para.xml())
    }

    fn place_paragraph(
        &mut self,
        mut para: FlowPara,
        desired_top: f64,
        line_h: f64,
        nlines: usize,
        set_line_spacing: bool,
    ) -> usize {
        while let Some(rule) = self.pending_rules.first() {
            if rule.y < desired_top {
                let rule = self.pending_rules.remove(0);
                self.add_rule_paragraph(&rule);
            } else {
                break;
            }
        }
        let gap = desired_top - self.cursor;
        let actual_top = if gap > 0.01 {
            para.space_before(py_round(gap, 2));
            desired_top
        } else {
            para.space_before(0.0);
            self.cursor
        };
        para.space_after(0.0);
        para.contextual_zero();
        if set_line_spacing {
            para.line_spacing_pt(py_round(line_h.max(0.5), 2));
        }
        self.cursor = actual_top + nlines as f64 * line_h;
        self.builder.push_body_slot(para.xml())
    }

    fn add_toc_line(&mut self, block: &Block, line: &TextLine) -> usize {
        let size = if line.font_size != 0.0 {
            line.font_size
        } else if block.font_size != 0.0 {
            block.font_size
        } else {
            self.body_size
        };
        let font = or_str3(&line.font_name, &block.font_name, &self.default_font).to_string();
        let line_h = py_round(size * 1.15, 2);
        let baseline = line.baseline;
        let desired_top = if baseline > 0.0 {
            baseline - word_baseline_offset(line_h)
        } else {
            line.bbox[1]
        };
        let mut para = FlowPara::new();
        para.space_before(0.0);
        para.space_after(0.0);
        para.left_indent(0.0);
        para.right_indent(0.0);
        para.first_line_indent(0.0);
        let split = split_trailing_number_runs(line, block);
        if let Some((kept, number_run)) = split {
            para.set_alignment(Align::Left);
            let left_stop = (line.bbox[0] - self.current_margins[0]).max(0.0);
            let right_stop = (line.bbox[2] - self.current_margins[0]).max(0.0);
            let leading_tab = left_stop > 0.25;
            if leading_tab {
                para.add_tab_stop(left_stop, "left");
                para.add_tab();
            }
            if leading_tab && right_stop > left_stop + 0.5 {
                para.add_tab_stop(right_stop, "right");
            }
            let fb_color = or_str(&line.color, &block.color).to_string();
            append_styled_specs(&mut para, &kept, &font, size, &fb_color, 0, None);
            para.add_tab();
            para.add_text_run(
                &number_run.text,
                or_str(&number_run.font_name, &font),
                if number_run.font_size != 0.0 {
                    number_run.font_size
                } else {
                    size
                },
                number_run.bold,
                number_run.italic,
                number_run.underline,
                or_str(&number_run.color, &fb_color),
                0,
                number_run.rise,
            );
        } else {
            para.set_alignment(Align::Left);
            let stretch = line_stretch_amount(line, block, &self.default_font, self.body_size);
            let left_indent = (line.bbox[0] - self.current_margins[0]).max(0.0);
            if left_indent > 0.25 {
                para.left_indent(left_indent);
            }
            if stretch > 2.0 {
                let specs = flow_line_specs(line, block);
                let spaces: usize = specs
                    .iter()
                    .map(|spec| spec.text.matches(' ').count())
                    .sum();
                let mut extra = 0i64;
                if spaces > 0 {
                    if let Some(measured) = measure_word_width(
                        &line.text,
                        &font,
                        size,
                        line.bold || block.bold,
                        line.italic || block.italic,
                    ) {
                        let width = line.bbox[2] - line.bbox[0];
                        extra = round_int((width - measured) * 20.0 / spaces as f64);
                    }
                }
                for spec in &specs {
                    let text = sanitize_text(&spec.text);
                    if text.is_empty() {
                        continue;
                    }
                    let color = or_str3(&spec.color, &line.color, &block.color).to_string();
                    let rfont = or_str(&spec.font_name, &font).to_string();
                    let rsize = if spec.font_size != 0.0 {
                        spec.font_size
                    } else {
                        size
                    };
                    for piece in split_whitespace_runs(&text) {
                        if piece.is_empty() {
                            continue;
                        }
                        let spacing = if piece.chars().all(|ch| ch.is_whitespace()) {
                            extra
                        } else {
                            0
                        };
                        para.add_text_run(
                            piece,
                            &rfont,
                            rsize,
                            spec.bold,
                            spec.italic,
                            spec.underline,
                            &color,
                            spacing,
                            spec.rise,
                        );
                    }
                }
            } else {
                let fb_color = or_str(&line.color, &block.color).to_string();
                append_styled_specs(
                    &mut para,
                    &flow_line_specs(line, block),
                    &font,
                    size,
                    &fb_color,
                    0,
                    None,
                );
            }
        }
        self.place_paragraph(para, desired_top, line_h, 1, true)
    }

    fn render_toc_block(&mut self, block: &Block, lines: &[TextLine]) {
        for line in lines {
            let idx = self.add_toc_line(block, line);
            self.prev_para_idx = Some(idx);
        }
    }

    fn render_prose(&mut self, block: &Block, lines: &[TextLine]) {
        let alignment = if block.align == "justify" {
            Align::Justify
        } else {
            flow_alignment(
                block,
                self.page_pw,
                self.current_margins[0],
                self.current_margins[1],
            )
        };
        let mut plans: Vec<Option<Vec<(String, TextRun, i64)>>> = vec![None; lines.len()];
        let mut manual_layout = false;
        if matches!(alignment, Align::Left | Align::Justify) {
            for (index, line) in lines.iter().enumerate() {
                let fb_size = if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                };
                let fb_font = or_str3(&line.font_name, &block.font_name, &self.default_font);
                let plan = exact_line_plan(
                    line,
                    block,
                    &self.default_font,
                    self.body_size,
                    Some(fb_font),
                    Some(fb_size),
                );
                if plan.is_some() {
                    manual_layout = true;
                }
                plans[index] = plan;
            }
        }
        let mut para = FlowPara::new();
        para.set_alignment(if manual_layout {
            Align::Left
        } else {
            alignment
        });
        para.space_before(0.0);
        para.space_after(0.0);
        para.left_indent(0.0);
        para.right_indent(0.0);
        para.first_line_indent(0.0);
        let baselines: Vec<f64> = lines
            .iter()
            .map(|line| {
                if line.baseline != 0.0 {
                    line.baseline
                } else {
                    0.0
                }
            })
            .collect();
        let has_baselines = baselines.iter().all(|value| *value > 0.0);
        let sizes: Vec<f64> = lines
            .iter()
            .map(|line| {
                if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                }
            })
            .collect();
        let line_h = if lines.len() > 1 {
            let pitches: Vec<f64> = if has_baselines {
                (1..lines.len())
                    .map(|i| baselines[i] - baselines[i - 1])
                    .filter(|pitch| *pitch > 0.5)
                    .collect()
            } else {
                (1..lines.len())
                    .filter(|i| lines[*i].bbox[1] > lines[*i - 1].bbox[1])
                    .map(|i| lines[i].bbox[1] - lines[i - 1].bbox[1])
                    .collect()
            };
            if pitches.is_empty() {
                let max = sizes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                py_round(max * 1.15, 2)
            } else {
                median(&pitches)
            }
        } else {
            py_round(sizes[0] * 1.15, 2)
        };
        let desired_top = if has_baselines {
            baselines[0] - word_baseline_offset(line_h)
        } else {
            block.bbox[1]
        };
        let (base_left, first_indent) = if lines.len() > 1 {
            let base_left = lines[1..]
                .iter()
                .map(|line| line.bbox[0])
                .fold(f64::INFINITY, f64::min);
            (base_left, lines[0].bbox[0] - base_left)
        } else {
            (lines[0].bbox[0], 0.0)
        };
        let mut left_indent = (base_left - self.current_margins[0]).max(0.0);
        let right_x = lines
            .iter()
            .map(|line| line.bbox[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let is_justified = alignment == Align::Justify;
        let is_right = alignment == Align::Right;
        let is_centered = alignment == Align::Center;
        let mut right_indent = 0.0_f64;
        if manual_layout {
            left_indent = left_indent.max(0.0);
        } else if is_justified {
            left_indent = left_indent.max(0.0);
            right_indent = (self.page_right - right_x - 0.75).max(0.0);
        } else if is_right {
            left_indent = 0.0;
            right_indent = (self.page_right - right_x - 0.75).max(0.0);
        } else if is_centered {
            let center_slack = 2.0;
            left_indent = (left_indent - center_slack).max(0.0);
            right_indent = (self.page_right - right_x - center_slack).max(0.0);
        }
        if left_indent > 0.25 {
            para.left_indent(left_indent);
        }
        if first_indent.abs() > 0.2 {
            para.first_line_indent(first_indent);
        }
        if right_indent > 0.25 {
            para.right_indent(right_indent);
        }
        if manual_layout {
            para.right_indent(-2.0);
        } else if lines.iter().any(|line| !line.tab_stops.is_empty()) {
            para.right_indent(-8.0);
        }
        if manual_layout {
            let mut stops: Vec<f64> = Vec::new();
            for line in lines {
                for stop_abs in &line.tab_stops {
                    stops.push(*stop_abs - self.current_margins[0]);
                }
            }
            for (index, line) in lines.iter().enumerate() {
                if index > 0 && line.bbox[0] > base_left + 0.3 {
                    stops.push(line.bbox[0] - self.current_margins[0]);
                }
            }
            let stops = dedupe_tab_stops(&stops);
            for stop in &stops {
                para.add_tab_stop(*stop, "left");
            }
            let cursor_rel = (base_left - self.current_margins[0]).max(0.0);
            for (index, line) in lines.iter().enumerate() {
                if index > 0 {
                    para.add_break();
                }
                if index > 0 && line.bbox[0] > base_left + 0.3 {
                    add_tabs_to_target(
                        &mut para,
                        line.bbox[0] - self.current_margins[0],
                        cursor_rel,
                        &stops,
                    );
                }
                let fallback_size = if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                };
                let fallback_font = or_str3(&line.font_name, &block.font_name, &self.default_font);
                let fb_color = or_str(&line.color, &block.color).to_string();
                if let Some(plan) = &plans[index] {
                    append_exact_plan(&mut para, plan, fallback_font, fallback_size, &fb_color);
                    continue;
                }
                let specs = flow_line_specs(line, block);
                let (char_spacing, space_spacing) =
                    line_spacing_plan(line, block, &specs, &self.default_font, self.body_size);
                append_styled_specs(
                    &mut para,
                    &specs,
                    fallback_font,
                    fallback_size,
                    &fb_color,
                    char_spacing,
                    space_spacing,
                );
            }
            let idx = self.place_paragraph(para, desired_top, line_h, lines.len(), true);
            self.prev_para_idx = Some(idx);
            return;
        }
        let mut added_tabs: HashSet<i64> = HashSet::new();
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                para.add_break();
            }
            add_line_tab_stops(&mut para, line, self.current_margins[0], &mut added_tabs);
            let specs = flow_line_specs(line, block);
            if index > 0 && alignment == Align::Left && line.bbox[0] > base_left + 0.3 {
                let stop = py_round(line.bbox[0] - self.current_margins[0], 2);
                let key = tab_key(stop);
                if stop > 0.25 {
                    if !added_tabs.contains(&key) {
                        para.add_tab_stop(stop, "left");
                        added_tabs.insert(key);
                    }
                    para.add_tab();
                }
            }
            let fallback_size = if line.font_size != 0.0 {
                line.font_size
            } else if block.font_size != 0.0 {
                block.font_size
            } else {
                self.body_size
            };
            let fallback_font = or_str3(&line.font_name, &block.font_name, &self.default_font);
            let fb_color = or_str(&line.color, &block.color).to_string();
            let (char_spacing, space_spacing) = if is_justified && index < lines.len() - 1 {
                (
                    flow_line_char_spacing(line, block, &self.default_font, self.body_size, false),
                    None,
                )
            } else {
                line_spacing_plan(line, block, &specs, &self.default_font, self.body_size)
            };
            append_styled_specs(
                &mut para,
                &specs,
                fallback_font,
                fallback_size,
                &fb_color,
                char_spacing,
                space_spacing,
            );
        }
        let idx = self.place_paragraph(para, desired_top, line_h, lines.len(), true);
        self.prev_para_idx = Some(idx);
    }

    #[allow(clippy::too_many_arguments)]
    fn append_bullet_fallback(
        &mut self,
        para: &mut FlowPara,
        block: &Block,
        line: &TextLine,
        mut specs: Vec<TextRun>,
        index: usize,
        total_lines: usize,
        marker: &str,
        is_justified: bool,
        manual: bool,
        manual_stops: &[f64],
        added_tabs: &mut HashSet<i64>,
    ) {
        let bullet_split = if index == 0 && block.kind == "bullet" {
            split_bullet_runs(line, block, &self.default_font, self.body_size)
        } else {
            None
        };
        if index == 0 && !marker.is_empty() {
            let current = concat_specs_text(&specs);
            if !block_line_has_marker(current.trim_start(), marker) {
                let proto = specs.first().cloned().unwrap_or_else(|| TextRun {
                    font_name: or_str(&line.font_name, &block.font_name).to_string(),
                    font_size: or_num(line.font_size, block.font_size),
                    bold: line.bold || block.bold,
                    italic: line.italic || block.italic,
                    color: or_str(&line.color, &block.color).to_string(),
                    ..TextRun::default()
                });
                let marker_run = TextRun {
                    text: format!("{marker} "),
                    ..proto
                };
                specs.insert(0, marker_run);
            }
        }
        let fallback_size = if line.font_size != 0.0 {
            line.font_size
        } else if block.font_size != 0.0 {
            block.font_size
        } else {
            self.body_size
        };
        let fallback_font =
            or_str3(&line.font_name, &block.font_name, &self.default_font).to_string();
        let fb_color = or_str(&line.color, &block.color).to_string();
        if let Some((marker_run, body_specs)) = bullet_split {
            let tab_pos = (line.marker_body_x - self.current_margins[0]).max(1.0);
            let rounded_tab = tab_key(py_round(tab_pos, 2));
            if !added_tabs.contains(&rounded_tab) {
                para.add_tab_stop(tab_pos, "left");
                added_tabs.insert(rounded_tab);
            }
            let body_text = concat_specs_text(&body_specs);
            let body_target = line.bbox[2] - line.marker_body_x;
            let body_measured = measure_word_width(
                &body_text,
                &fallback_font,
                fallback_size,
                line.bold || block.bold,
                line.italic || block.italic,
            );
            let mut body_spacing = 0i64;
            let mut body_space_spacing: Option<i64> = None;
            if let Some(body_measured) = body_measured {
                if body_target > 0.0 && !body_text.is_empty() {
                    let delta = body_target - body_measured;
                    let allow_space_plan = !is_justified || index == total_lines - 1 || manual;
                    if delta.abs() >= 0.25 {
                        let body_spaces = body_text.chars().filter(|ch| ch.is_whitespace()).count();
                        if delta < 0.0 {
                            let candidate = (-1i64)
                                .min((delta * 20.0 / char_len(&body_text).max(1) as f64).floor()
                                    as i64);
                            body_spacing = (-16i64).max(candidate);
                        } else if allow_space_plan {
                            let candidate =
                                round_int(delta * 20.0 / char_len(&body_text).max(1) as f64);
                            if candidate > 0 && candidate <= 8 {
                                body_spacing = candidate;
                            } else if body_spaces > 0 {
                                let candidate2 =
                                    round_int((delta - 0.25) * 20.0 / body_spaces as f64);
                                if candidate2 > 0 && candidate2 <= 4000 {
                                    body_space_spacing = Some(candidate2);
                                }
                            }
                        }
                    }
                }
            }
            append_styled_specs(
                para,
                std::slice::from_ref(&marker_run),
                &fallback_font,
                fallback_size,
                &fb_color,
                0,
                None,
            );
            if manual {
                let marker_width = measure_word_width(
                    &marker_run.text,
                    or_str(&marker_run.font_name, &fallback_font),
                    or_num(marker_run.font_size, fallback_size),
                    marker_run.bold,
                    marker_run.italic,
                )
                .unwrap_or(0.0);
                add_tabs_to_target(
                    para,
                    tab_pos,
                    (line.bbox[0] - self.current_margins[0] + marker_width).max(0.0),
                    manual_stops,
                );
            } else {
                para.add_tab();
            }
            append_styled_specs(
                para,
                &body_specs,
                &fallback_font,
                fallback_size,
                &fb_color,
                body_spacing,
                body_space_spacing,
            );
        } else {
            let (char_spacing, space_spacing) = if is_justified
                && index < total_lines - 1
                && !manual
            {
                (
                    flow_line_char_spacing(line, block, &self.default_font, self.body_size, false),
                    None,
                )
            } else {
                line_spacing_plan(line, block, &specs, &self.default_font, self.body_size)
            };
            append_styled_specs(
                para,
                &specs,
                &fallback_font,
                fallback_size,
                &fb_color,
                char_spacing,
                space_spacing,
            );
        }
    }

    fn render_bullet(&mut self, block: &Block, lines: &[TextLine]) {
        let marker = block.marker.trim().to_string();
        let alignment = if block.align == "justify" {
            Align::Justify
        } else {
            flow_alignment(
                block,
                self.page_pw,
                self.current_margins[0],
                self.current_margins[1],
            )
        };
        let first_specs = flow_line_specs(&lines[0], block);
        let first_current = concat_specs_text(&first_specs);
        let needs_prepend =
            !marker.is_empty() && !block_line_has_marker(first_current.trim_start(), &marker);
        let mut plans: Vec<Option<Vec<(String, TextRun, i64)>>> = vec![None; lines.len()];
        let mut manual_layout = false;
        if matches!(alignment, Align::Left | Align::Justify) {
            for (index, line) in lines.iter().enumerate() {
                if index == 0 && needs_prepend {
                    continue;
                }
                let fb_size = if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                };
                let fb_font = or_str3(&line.font_name, &block.font_name, &self.default_font);
                let plan = exact_line_plan(
                    line,
                    block,
                    &self.default_font,
                    self.body_size,
                    Some(fb_font),
                    Some(fb_size),
                );
                if plan.is_some() {
                    manual_layout = true;
                }
                plans[index] = plan;
            }
        }
        let style_name = if starts_with_digit(&marker) {
            "List Number"
        } else {
            "List Bullet"
        };
        let mut para = FlowPara::styled(style_name);
        para.set_num(0);
        para.set_alignment(if manual_layout {
            Align::Left
        } else {
            alignment
        });
        para.space_before(0.0);
        para.space_after(0.0);
        para.left_indent(0.0);
        para.right_indent(0.0);
        para.first_line_indent(0.0);
        let baselines: Vec<f64> = lines
            .iter()
            .map(|line| {
                if line.baseline != 0.0 {
                    line.baseline
                } else {
                    0.0
                }
            })
            .collect();
        let has_baselines = baselines.iter().all(|value| *value > 0.0);
        let sizes: Vec<f64> = lines
            .iter()
            .map(|line| {
                if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                }
            })
            .collect();
        let line_h = if lines.len() > 1 {
            let pitches: Vec<f64> = if has_baselines {
                (1..lines.len())
                    .map(|i| baselines[i] - baselines[i - 1])
                    .filter(|pitch| *pitch > 0.5)
                    .collect()
            } else {
                (1..lines.len())
                    .filter(|i| lines[*i].bbox[1] > lines[*i - 1].bbox[1])
                    .map(|i| lines[i].bbox[1] - lines[i - 1].bbox[1])
                    .collect()
            };
            if pitches.is_empty() {
                let max = sizes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                py_round(max * 1.15, 2)
            } else {
                median(&pitches)
            }
        } else {
            py_round(sizes[0] * 1.15, 2)
        };
        let desired_top = if has_baselines {
            baselines[0] - word_baseline_offset(line_h)
        } else {
            block.bbox[1]
        };
        let (base_left, first_indent) = if lines.len() > 1 {
            let base_left = lines[1..]
                .iter()
                .map(|line| line.bbox[0])
                .fold(f64::INFINITY, f64::min);
            (base_left, lines[0].bbox[0] - base_left)
        } else {
            (lines[0].bbox[0], 0.0)
        };
        let mut left_indent = (base_left - self.current_margins[0]).max(0.0);
        let right_x = lines
            .iter()
            .map(|line| line.bbox[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let is_justified = alignment == Align::Justify;
        let is_right = alignment == Align::Right;
        let is_centered = alignment == Align::Center;
        let mut right_indent = 0.0_f64;
        if manual_layout {
            left_indent = left_indent.max(0.0);
        } else if is_justified {
            right_indent = (self.page_right - right_x - 0.75).max(0.0);
            if !marker.is_empty() && lines.iter().any(|line| line.baseline <= 0.0) {
                let mut max_end = 0.0_f64;
                for (index, line) in lines.iter().enumerate() {
                    let specs = flow_line_specs(line, block);
                    let mut measured_text = concat_specs_text(&specs);
                    if index == 0 {
                        let trimmed = measured_text.trim_start();
                        if let Some(rest) = trimmed.strip_prefix(&marker) {
                            measured_text = rest.trim_start().to_string();
                        }
                    }
                    if measured_text.is_empty() {
                        continue;
                    }
                    let width = measure_word_width(
                        &measured_text,
                        or_str3(&line.font_name, &block.font_name, &self.default_font),
                        if line.font_size != 0.0 {
                            line.font_size
                        } else if block.font_size != 0.0 {
                            block.font_size
                        } else {
                            self.body_size
                        },
                        line.bold || block.bold,
                        line.italic || block.italic,
                    );
                    let Some(width) = width else {
                        continue;
                    };
                    let marker_x = line.marker_body_x;
                    let start_abs = if index == 0 && marker_x > 0.0 {
                        marker_x
                    } else {
                        line.bbox[0]
                    };
                    max_end = max_end.max(start_abs + width);
                }
                if max_end > 0.0 {
                    let needed = max_end + 0.5;
                    let boundary = self.page_right - right_indent;
                    if needed > boundary {
                        right_indent = (-12.0_f64).max(self.page_right - needed);
                    }
                }
            }
        } else if is_right {
            left_indent = 0.0;
            right_indent = (self.page_right - right_x - 0.75).max(0.0);
        } else if is_centered {
            let center_slack = 2.0;
            left_indent = (left_indent - center_slack).max(0.0);
            right_indent = (self.page_right - right_x - center_slack).max(0.0);
        }
        if left_indent > 0.25 {
            para.left_indent(left_indent);
        }
        if first_indent.abs() > 0.2 {
            para.first_line_indent(first_indent);
        }
        if right_indent > 0.25 {
            para.right_indent(right_indent);
        }
        if manual_layout {
            para.right_indent(-2.0);
        }
        let manual_stops: Vec<f64>;
        if manual_layout {
            let mut stops: Vec<f64> = Vec::new();
            for line in lines {
                for stop_abs in &line.tab_stops {
                    stops.push(*stop_abs - self.current_margins[0]);
                }
            }
            for (index, line) in lines.iter().enumerate() {
                if index > 0 && line.bbox[0] > base_left + 0.3 {
                    stops.push(line.bbox[0] - self.current_margins[0]);
                }
            }
            if plans[0].is_none() && block.kind == "bullet" && lines[0].marker_body_x > 0.0 {
                stops.push(lines[0].marker_body_x - self.current_margins[0]);
            }
            manual_stops = dedupe_tab_stops(&stops);
            for stop in &manual_stops {
                para.add_tab_stop(*stop, "left");
            }
            let cursor_rel = (base_left - self.current_margins[0]).max(0.0);
            for (index, line) in lines.iter().enumerate() {
                if index > 0 {
                    para.add_break();
                }
                if index > 0 && line.bbox[0] > base_left + 0.3 {
                    add_tabs_to_target(
                        &mut para,
                        line.bbox[0] - self.current_margins[0],
                        cursor_rel,
                        &manual_stops,
                    );
                }
                if let Some(plan) = &plans[index] {
                    let fb_size = if line.font_size != 0.0 {
                        line.font_size
                    } else if block.font_size != 0.0 {
                        block.font_size
                    } else {
                        self.body_size
                    };
                    let fb_font =
                        or_str3(&line.font_name, &block.font_name, &self.default_font).to_string();
                    let fb_color = or_str(&line.color, &block.color).to_string();
                    append_exact_plan(&mut para, plan, &fb_font, fb_size, &fb_color);
                    continue;
                }
                let specs = flow_line_specs(line, block);
                let mut added: HashSet<i64> = manual_stops.iter().map(|s| tab_key(*s)).collect();
                self.append_bullet_fallback(
                    &mut para,
                    block,
                    line,
                    specs,
                    index,
                    lines.len(),
                    &marker,
                    is_justified,
                    true,
                    &manual_stops,
                    &mut added,
                );
            }
            let idx = self.place_paragraph(para, desired_top, line_h, lines.len(), true);
            self.prev_para_idx = Some(idx);
            return;
        }
        let mut added_tabs: HashSet<i64> = HashSet::new();
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                para.add_break();
            }
            add_line_tab_stops(&mut para, line, self.current_margins[0], &mut added_tabs);
            if index > 0 && alignment == Align::Left && line.bbox[0] > base_left + 0.3 {
                let stop = py_round(line.bbox[0] - self.current_margins[0], 2);
                let key = tab_key(stop);
                if stop > 0.25 {
                    if !added_tabs.contains(&key) {
                        para.add_tab_stop(stop, "left");
                        added_tabs.insert(key);
                    }
                    para.add_tab();
                }
            }
            let specs = flow_line_specs(line, block);
            self.append_bullet_fallback(
                &mut para,
                block,
                line,
                specs,
                index,
                lines.len(),
                &marker,
                is_justified,
                false,
                &manual_stops_empty(),
                &mut added_tabs,
            );
        }
        let idx = self.place_paragraph(para, desired_top, line_h, lines.len(), true);
        self.prev_para_idx = Some(idx);
    }

    fn render_positional(&mut self, blocks: &[Block]) {
        if self.positional.is_empty() {
            return;
        }
        let positional = std::mem::take(&mut self.positional);
        let rows = group_flow_rows(&positional);
        struct RowPlan {
            items: Vec<(usize, TextLine)>,
            row_top: f64,
            row_bottom: f64,
            first_block: usize,
            first_line: TextLine,
            max_font: f64,
            baseline: f64,
            default_h: f64,
        }
        let mut row_plans: Vec<RowPlan> = Vec::new();
        for row in rows {
            let first_block = row.items[0].0;
            let first_line = row.items[0].1.clone();
            let max_font = row
                .items
                .iter()
                .map(|(block_idx, line)| {
                    let block = &blocks[*block_idx];
                    safe_size(
                        if line.font_size != 0.0 {
                            line.font_size
                        } else {
                            block.font_size
                        },
                        self.body_size,
                    )
                })
                .fold(f64::NEG_INFINITY, f64::max);
            let baselines: Vec<f64> = row
                .items
                .iter()
                .map(|(_, line)| {
                    if line.baseline != 0.0 {
                        line.baseline
                    } else {
                        0.0
                    }
                })
                .collect();
            let baseline = if !baselines.is_empty() && baselines.iter().all(|v| *v > 0.0) {
                median(&baselines)
            } else {
                0.0
            };
            row_plans.push(RowPlan {
                items: row.items,
                row_top: row.top,
                row_bottom: row.bottom,
                first_block,
                first_line,
                max_font,
                baseline,
                default_h: py_round(max_font * 1.15, 2),
            });
        }
        for plan_index in 0..row_plans.len() {
            let plan = &row_plans[plan_index];
            let first_block = &blocks[plan.first_block];
            let first_line = &plan.first_line;
            let (line_h, desired_top) = if plan.baseline > 0.0 {
                let mut line_h = plan.default_h;
                let mut neighbor_gaps: Vec<f64> = Vec::new();
                if plan_index > 0 {
                    let prev_base = row_plans[plan_index - 1].baseline;
                    if prev_base > 0.0 {
                        neighbor_gaps.push(plan.baseline - prev_base);
                    }
                }
                if plan_index + 1 < row_plans.len() {
                    let next_base = row_plans[plan_index + 1].baseline;
                    if next_base > 0.0 {
                        neighbor_gaps.push(next_base - plan.baseline);
                    }
                }
                for gap in neighbor_gaps {
                    if gap > 0.5 {
                        line_h = line_h.min(gap);
                    }
                }
                let line_h = py_round(line_h.max(4.0), 2);
                (line_h, plan.baseline - word_baseline_offset(line_h))
            } else {
                let line_h = (plan.row_bottom - plan.row_top).max(plan.max_font * 1.02);
                (line_h, plan.row_top)
            };
            let mut leading_tab = false;
            let mut centered = false;
            let visual_heading = plan.items.len() == 1 && first_block.kind == "heading";
            let mut single_plan = None;
            if plan.items.len() == 1 {
                let fb_size = if first_line.font_size != 0.0 {
                    first_line.font_size
                } else if first_block.font_size != 0.0 {
                    first_block.font_size
                } else {
                    self.body_size
                };
                let fb_font = or_str3(
                    &first_line.font_name,
                    &first_block.font_name,
                    &self.default_font,
                );
                single_plan = exact_line_plan(
                    first_line,
                    first_block,
                    &self.default_font,
                    self.body_size,
                    Some(fb_font),
                    Some(fb_size),
                );
                if single_plan.is_some()
                    && !(first_block.align == "left"
                        || first_block.align == "justify"
                        || line_has_uneven_gaps(first_line))
                {
                    single_plan = None;
                }
            }
            let explicit_left = first_block.align == "left" || first_block.align == "justify";
            if plan.items.len() == 1 && !explicit_left && single_plan.is_none() {
                let block_w = first_block.bbox[2] - first_block.bbox[0];
                let line_w = first_line.bbox[2] - first_line.bbox[0];
                let block_center = (first_block.bbox[0] + first_block.bbox[2]) / 2.0;
                let line_center = (first_line.bbox[0] + first_line.bbox[2]) / 2.0;
                let cond1 = first_block.align == "center"
                    && block_w >= line_w - 1.0
                    && (line_center - block_center).abs()
                        <= 4.0_f64.max(0.06 * block_w.max(line_w));
                let cond2 = block_w > line_w + 12.0
                    && (line_center - block_center).abs() <= 4.0_f64.max(0.05 * block_w);
                if cond1 || cond2 {
                    centered = true;
                } else {
                    let content_width = (self.page_right - self.current_margins[0]).max(1.0);
                    let page_center = self.page_pw / 2.0;
                    if block_w >= line_w - 1.0
                        && block_w < content_width * 0.80
                        && first_line.bbox[0] > self.current_margins[0] + 12.0
                        && (line_center - page_center).abs() <= 8.0_f64.max(self.page_pw * 0.03)
                    {
                        centered = true;
                    }
                }
            }
            let mut para = if visual_heading {
                let level = first_block.level.clamp(1, 4);
                FlowPara::styled(&format!("Heading {level}"))
            } else {
                FlowPara::new()
            };
            if single_plan.is_some() {
                para.set_alignment(Align::Left);
                let left_indent = (first_line.bbox[0] - self.current_margins[0]).max(0.0);
                para.left_indent(left_indent);
                para.right_indent(-2.0);
            } else if centered {
                para.set_alignment(Align::Center);
                let left_indent = (first_block.bbox[0] - self.current_margins[0] - 6.0).max(0.0);
                let right_indent = (self.page_right - first_block.bbox[2] - 6.0).max(0.0);
                para.left_indent(left_indent);
                para.right_indent(right_indent);
            } else {
                para.set_alignment(Align::Left);
                let row_x0 = plan
                    .items
                    .iter()
                    .map(|(_, line)| line.bbox[0])
                    .fold(f64::INFINITY, f64::min);
                let left_indent = (row_x0 - self.current_margins[0]).max(0.0);
                if plan.items.len() > 1 {
                    if left_indent > 0.25 {
                        leading_tab = true;
                        para.add_tab_stop(left_indent.max(1.0), "left");
                    }
                    let mut last_stop = if leading_tab { left_indent } else { 0.0 };
                    for (_, line) in plan.items[1..].iter() {
                        let stop = (line.bbox[0] - self.current_margins[0]).max(1.0);
                        if stop > last_stop + 0.25 {
                            para.add_tab_stop(stop, "left");
                            last_stop = stop;
                        }
                    }
                } else if !first_line.tab_stops.is_empty() {
                    if left_indent > 0.25 {
                        leading_tab = true;
                        para.add_tab_stop(left_indent.max(1.0), "left");
                    }
                } else if left_indent > 0.25 {
                    para.left_indent(left_indent);
                }
                if plan.items.len() > 1 || !first_line.tab_stops.is_empty() {
                    para.right_indent(-8.0);
                }
            }
            para.space_before(0.0);
            para.space_after(0.0);
            para.first_line_indent(0.0);
            para.line_spacing_pt(py_round(line_h, 2));
            para.keep_with_next(false);
            if let Some(plan_exact) = &single_plan {
                let fb_font = or_str3(
                    &first_line.font_name,
                    &first_block.font_name,
                    &self.default_font,
                )
                .to_string();
                let fb_size = safe_size(
                    if first_line.font_size != 0.0 {
                        first_line.font_size
                    } else {
                        first_block.font_size
                    },
                    self.body_size,
                );
                let fb_color = or_str(&first_line.color, &first_block.color).to_string();
                append_exact_plan(&mut para, plan_exact, &fb_font, fb_size, &fb_color);
            } else {
                for (index, (block_idx, line)) in plan.items.iter().enumerate() {
                    if index > 0 || (index == 0 && leading_tab) {
                        para.add_tab();
                    }
                    add_line_tab_stops(
                        &mut para,
                        line,
                        self.current_margins[0],
                        &mut HashSet::new(),
                    );
                    let frag_block = &blocks[*block_idx];
                    let specs = flow_line_specs(line, frag_block);
                    let fb_size = safe_size(
                        if line.font_size != 0.0 {
                            line.font_size
                        } else {
                            frag_block.font_size
                        },
                        self.body_size,
                    );
                    let (char_spacing, space_spacing) = line_spacing_plan(
                        line,
                        frag_block,
                        &specs,
                        &self.default_font,
                        self.body_size,
                    );
                    let fb_font =
                        or_str3(&line.font_name, &frag_block.font_name, &self.default_font);
                    let fb_color = or_str(&line.color, &frag_block.color).to_string();
                    append_styled_specs(
                        &mut para,
                        &specs,
                        fb_font,
                        fb_size,
                        &fb_color,
                        char_spacing,
                        space_spacing,
                    );
                }
            }
            let idx = self.place_paragraph(para, desired_top, line_h, 1, true);
            self.prev_para_idx = Some(idx);
        }
    }

    fn render_split_block_lines(
        &mut self,
        blocks: &[Block],
        block_idx: usize,
        lines: &[TextLine],
    ) -> bool {
        if lines.is_empty() {
            return false;
        }
        let block = &blocks[block_idx];
        if block.kind == "bullet" && !block.marker.trim().is_empty() {
            let first_text = concat_specs_text(&flow_line_specs(&lines[0], block));
            if !block_line_has_marker(first_text.trim_start(), block.marker.trim()) {
                return false;
            }
        }
        let mut plans = Vec::new();
        for line in lines {
            let fb_size = if line.font_size != 0.0 {
                line.font_size
            } else if block.font_size != 0.0 {
                block.font_size
            } else {
                self.body_size
            };
            let fb_font =
                or_str3(&line.font_name, &block.font_name, &self.default_font).to_string();
            let Some(plan) = exact_line_plan(
                line,
                block,
                &self.default_font,
                self.body_size,
                Some(&fb_font),
                Some(fb_size),
            ) else {
                return false;
            };
            plans.push((line, plan, fb_font, fb_size));
        }
        let baselines: Vec<f64> = lines.iter().map(|line| line.baseline).collect();
        let sizes: Vec<f64> = lines
            .iter()
            .map(|line| {
                if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                }
            })
            .collect();
        let pitches: Vec<f64> = (1..baselines.len())
            .filter(|i| baselines[*i] > baselines[*i - 1])
            .map(|i| baselines[i] - baselines[i - 1])
            .collect();
        let max_size = sizes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let line_h = if pitches.is_empty() {
            (py_round(max_size * 1.15, 2)).max(4.0)
        } else {
            let min_pitch = pitches.iter().copied().fold(f64::INFINITY, f64::min);
            (max_size * 1.15).min(min_pitch).max(4.0)
        };
        for (line, plan, fb_font, fb_size) in plans {
            let baseline = line.baseline;
            let desired_top = if baseline > 0.0 {
                baseline - word_baseline_offset(line_h)
            } else {
                line.bbox[1]
            };
            let mut para = if block.kind == "heading" {
                let level = block.level.clamp(1, 4);
                FlowPara::styled(&format!("Heading {level}"))
            } else if block.kind == "bullet" {
                let marker = block.marker.trim();
                let style_name = if starts_with_digit(marker) {
                    "List Number"
                } else {
                    "List Bullet"
                };
                let mut p = FlowPara::styled(style_name);
                p.set_num(0);
                p
            } else {
                FlowPara::new()
            };
            para.set_alignment(Align::Left);
            para.left_indent((line.bbox[0] - self.current_margins[0]).max(0.0));
            para.right_indent(-2.0);
            para.first_line_indent(0.0);
            para.space_before(0.0);
            para.space_after(0.0);
            let fb_color = or_str(&line.color, &block.color).to_string();
            append_exact_plan(&mut para, &plan, &fb_font, fb_size, &fb_color);
            let idx = self.place_paragraph(para, desired_top, line_h, 1, true);
            self.prev_para_idx = Some(idx);
        }
        true
    }

    fn process_page(&mut self, blocks: &[Block], inline_image_ids: &HashSet<usize>) {
        let mut inline_anchor_index = 0i64;
        for (block_idx, block) in blocks.iter().enumerate() {
            if inline_image_ids.contains(&block_idx) {
                if let Some(image) = block.image.as_ref() {
                    if !image.data.is_empty() {
                        let width_pt = (block.bbox[2] - block.bbox[0]).max(1.0);
                        let height_pt = (block.bbox[3] - block.bbox[1]).max(1.0);
                        let (rel_id, ext) = self.builder.add_image(&image.data, &image.ext);
                        let doc_pr_id = self.builder.next_picture_id();
                        let run_xml = anchored_picture_run_xml(
                            &rel_id,
                            &ext,
                            doc_pr_id,
                            block.bbox[0],
                            block.bbox[1],
                            width_pt,
                            height_pt,
                            600 + self.page_index as i64 * 1000 + inline_anchor_index,
                            false,
                        );
                        inline_anchor_index += 1;
                        self.anchor_para.runs.push_str(&run_xml);
                        self.refresh_anchor();
                        continue;
                    }
                }
            }
            let text = sanitize_text(&block.text);
            if !(block.kind == "bullet" && starts_with_digit(&block.marker)) {
                self.last_was_numbered = false;
            }
            let clean_lines: Vec<TextLine> = block
                .lines
                .iter()
                .filter(|line| !line.text.trim().is_empty())
                .cloned()
                .collect();
            let has_lines = !clean_lines.is_empty();
            let toc_block = toc_leader_regex().is_match(&block.text);
            let is_positional = has_lines
                && !block.ocr_line
                && !toc_block
                && matches!(block.kind.as_str(), "paragraph" | "heading" | "caption")
                && !(block.kind == "paragraph" && is_prose_block(block));
            if is_positional {
                self.positional
                    .extend(clean_lines.into_iter().map(|line| (block_idx, line)));
                continue;
            }
            self.render_positional(blocks);
            if block.kind == "image" {
                if let Some(image) = block.image.as_ref() {
                    if !image.data.is_empty() {
                        let width_diff = block.bbox[2] - block.bbox[0];
                        let height_diff = block.bbox[3] - block.bbox[1];
                        let width_pt = if width_diff != 0.0 {
                            width_diff
                        } else if image.width != 0 {
                            image.width as f64
                        } else {
                            200.0
                        };
                        let height_pt = if height_diff != 0.0 {
                            height_diff
                        } else if image.height != 0 {
                            image.height as f64
                        } else {
                            120.0
                        };
                        let desired_top = block.bbox[1];
                        let mut para = FlowPara::new();
                        para.set_alignment(Align::Left);
                        let left_indent = block.bbox[0] - self.current_margins[0];
                        if left_indent.abs() > 0.25 {
                            para.left_indent(left_indent);
                        }
                        para.right_indent(0.0);
                        para.space_after(0.0);
                        para.line_spacing_multiple(1.0);
                        let (rel_id, ext) = self.builder.add_image(&image.data, &image.ext);
                        let doc_pr_id = self.builder.next_picture_id();
                        let cx = pt_emu_trunc(width_pt);
                        let cy = pt_emu_trunc(height_pt);
                        para.runs
                            .push_str(&inline_picture_run_xml(&rel_id, &ext, doc_pr_id, cx, cy));
                        let idx = self.place_paragraph(para, desired_top, height_pt, 1, false);
                        self.prev_para_idx = Some(idx);
                        continue;
                    }
                }
            }
            if block.kind == "table"
                && block
                    .table
                    .as_ref()
                    .is_some_and(|table| !table.rows.is_empty())
            {
                let table = block.table.as_ref().expect("checked");
                let (mut table_top, mut table_bottom) = if block.bbox[3] > block.bbox[1] {
                    (block.bbox[1], block.bbox[3])
                } else {
                    (self.cursor, self.cursor)
                };
                if table.row_edges.len() >= 2 {
                    table_top = table.row_edges[0];
                    table_bottom = table.row_edges[table.row_edges.len() - 1];
                }
                let gap = table_top - self.cursor;
                if gap > 0.05 {
                    let value = py_round(gap, 2);
                    if let Some(idx) = self.prev_para_idx {
                        if let Some(xml) = self.builder.body_item(idx).cloned() {
                            self.builder.set_body(idx, patch_space_after(&xml, value));
                        }
                    } else {
                        self.anchor_para.space_after(value);
                        self.refresh_anchor();
                    }
                }
                let actual_top = if gap > 0.01 { table_top } else { self.cursor };
                let page_content_w =
                    (self.page_pw - self.current_margins[0] - self.current_margins[1]).max(72.0);
                if let Some(xml) = render_flow_table_xml(
                    block,
                    self.page_pw,
                    self.current_margins[0],
                    self.current_margins[1],
                    page_content_w,
                    self.body_size,
                    &self.default_font,
                ) {
                    self.builder.push_xml(xml);
                }
                self.cursor = actual_top + (table_bottom - table_top).max(1.0);
                self.prev_para_idx = None;
                continue;
            }
            if toc_block && has_lines {
                self.render_toc_block(block, &clean_lines);
                continue;
            }
            if has_lines
                && matches!(block.kind.as_str(), "paragraph" | "bullet" | "heading")
                && flow_lines_need_split(&clean_lines)
                && self.render_split_block_lines(blocks, block_idx, &clean_lines)
            {
                continue;
            }
            if block.kind == "bullet" && has_lines {
                self.render_bullet(block, &clean_lines);
                continue;
            }
            if block.kind == "paragraph" && has_lines && is_prose_block(block) {
                self.render_prose(block, &clean_lines);
                continue;
            }
            if block.kind == "heading" && has_lines {
                let mut para = FlowPara::new();
                let level = block.level.clamp(1, 4);
                para.set_style(&format!("Heading {level}"));
                para.set_alignment(flow_alignment(
                    block,
                    self.page_pw,
                    self.current_margins[0],
                    self.current_margins[1],
                ));
                para.space_before(0.0);
                para.space_after(0.0);
                let line = &clean_lines[0];
                let size = if line.font_size != 0.0 {
                    line.font_size
                } else if block.font_size != 0.0 {
                    block.font_size
                } else {
                    self.body_size
                };
                let line_h = py_round(size * 1.15, 2);
                let baseline = line.baseline;
                let desired_top = if baseline > 0.0 {
                    baseline - word_baseline_offset(line_h)
                } else {
                    block.bbox[1]
                };
                let left_indent = (line.bbox[0] - self.current_margins[0]).max(0.0);
                if left_indent > 0.25 {
                    para.left_indent(left_indent);
                }
                let heading_specs = flow_line_specs(line, block);
                let (char_spacing, space_spacing) = line_spacing_plan(
                    line,
                    block,
                    &heading_specs,
                    &self.default_font,
                    self.body_size,
                );
                let fb_font =
                    or_str3(&line.font_name, &block.font_name, &self.default_font).to_string();
                let fb_color = or_str(&line.color, &block.color).to_string();
                append_styled_specs(
                    &mut para,
                    &heading_specs,
                    &fb_font,
                    size,
                    &fb_color,
                    char_spacing,
                    space_spacing,
                );
                let idx = self.place_paragraph(para, desired_top, line_h, 1, true);
                self.prev_para_idx = Some(idx);
                continue;
            }
            if block.kind == "bullet" && !has_lines {
                let marker = block.marker.trim().to_string();
                let mut para;
                if is_lettered_marker(&marker) {
                    para = FlowPara::new();
                    para.set_alignment(flow_alignment(
                        block,
                        self.page_pw,
                        self.current_margins[0],
                        self.current_margins[1],
                    ));
                    para.space_before(0.0);
                    para.space_after(0.0);
                    let composed = format!("{marker} {text}").trim().to_string();
                    add_styled_text(
                        &mut para,
                        &composed,
                        block,
                        self.body_size,
                        &self.default_font,
                        true,
                        None,
                    );
                } else {
                    let style = if starts_with_digit(&marker) {
                        "List Number"
                    } else {
                        "List Bullet"
                    };
                    para = FlowPara::styled(style);
                    para.set_alignment(flow_alignment(
                        block,
                        self.page_pw,
                        self.current_margins[0],
                        self.current_margins[1],
                    ));
                    para.space_before(0.0);
                    para.space_after(0.0);
                    add_styled_text(
                        &mut para,
                        &text,
                        block,
                        self.body_size,
                        &self.default_font,
                        true,
                        None,
                    );
                    if starts_with_digit(&marker) {
                        let digits: String = marker
                            .chars()
                            .take_while(|ch| ch.is_ascii_digit())
                            .collect();
                        let number = if !digits.is_empty() {
                            digits.parse::<i64>().unwrap_or(self.last_numbered_item + 1)
                        } else {
                            self.last_numbered_item + 1
                        };
                        if !self.last_was_numbered || number != self.last_numbered_item + 1 {
                            self.active_number_num_id =
                                self.builder.new_numbered_list(number.max(1) as u32);
                        }
                        if self.active_number_num_id != 0 {
                            para.set_num(self.active_number_num_id);
                        }
                        self.last_numbered_item = number;
                        self.last_was_numbered = true;
                    }
                }
                let size = safe_size(block.font_size, self.body_size);
                let line_h = py_round(size * 1.15, 2);
                let idx = self.place_paragraph(para, block.bbox[1], line_h, 1, true);
                self.prev_para_idx = Some(idx);
                continue;
            }
            if !text.is_empty() {
                let mut para = if block.kind == "heading" {
                    let level = block.level.clamp(1, 4);
                    FlowPara::styled(&format!("Heading {level}"))
                } else {
                    FlowPara::new()
                };
                para.set_alignment(flow_alignment(
                    block,
                    self.page_pw,
                    self.current_margins[0],
                    self.current_margins[1],
                ));
                para.space_before(0.0);
                para.space_after(0.0);
                let size = safe_size(block.font_size, self.body_size);
                let line_h = py_round(size * 1.15, 2);
                let desired_top = block.bbox[1];
                add_styled_text(
                    &mut para,
                    &text,
                    block,
                    self.body_size,
                    &self.default_font,
                    true,
                    None,
                );
                let idx = self.place_paragraph(para, desired_top, line_h, 1, true);
                self.prev_para_idx = Some(idx);
            }
        }
        self.render_positional(blocks);
        while !self.pending_rules.is_empty() {
            let rule = self.pending_rules.remove(0);
            let idx = self.add_rule_paragraph(&rule);
            self.prev_para_idx = Some(idx);
        }
    }
}

fn manual_stops_empty() -> Vec<f64> {
    Vec::new()
}

fn flow_margins_by_size(doc: &Document) -> Vec<((f64, f64), (f64, f64))> {
    struct Group {
        w: f64,
        h: f64,
        lefts: Vec<f64>,
        rights: Vec<f64>,
        all_lefts: Vec<f64>,
        all_rights: Vec<f64>,
    }
    let mut groups: Vec<((f64, f64), Group)> = Vec::new();
    for page in &doc.pages {
        let pw = if page.width > 0.0 { page.width } else { 0.0 };
        let ph = if page.height > 0.0 { page.height } else { 0.0 };
        if pw <= 0.0 || ph <= 0.0 {
            continue;
        }
        let key = (py_round(pw, 1), py_round(ph, 1));
        let group_idx = if let Some(pos) = groups.iter().position(|(k, _)| *k == key) {
            pos
        } else {
            groups.push((
                key,
                Group {
                    w: pw,
                    h: ph,
                    lefts: Vec::new(),
                    rights: Vec::new(),
                    all_lefts: Vec::new(),
                    all_rights: Vec::new(),
                },
            ));
            groups.len() - 1
        };
        let group = &mut groups[group_idx].1;
        let page_area = (pw * ph).max(1.0);
        for block in &page.blocks {
            let x0 = block.bbox[0];
            let top = block.bbox[1];
            let x1 = block.bbox[2];
            let bottom = block.bbox[3];
            if x1 <= x0 || bottom <= top {
                continue;
            }
            if block.kind == "image" && (x1 - x0) * (bottom - top) >= 0.85 * page_area {
                continue;
            }
            if x1 < 0.0 || bottom < 0.0 || x0 > pw || top > ph {
                continue;
            }
            let lx = clamp(x0, 0.0, pw);
            let rx = clamp(pw - x1, 0.0, pw);
            group.all_lefts.push(lx);
            group.all_rights.push(rx);
            if block.kind != "table" && block.kind != "image" {
                group.lefts.push(lx);
                group.rights.push(rx);
            }
        }
    }
    let mut result: Vec<((f64, f64), (f64, f64))> = Vec::new();
    let default = 54.0;
    for (key, group) in groups {
        let pw = group.w;
        let ph = group.h;
        let landscape = pw > ph;
        let text_lefts = &group.lefts;
        let text_rights = &group.rights;
        let mut include_objects = false;
        if landscape {
            if !text_lefts.is_empty() && !text_rights.is_empty() {
                let text_left = text_lefts.iter().copied().fold(f64::INFINITY, f64::min);
                let text_right = text_rights.iter().copied().fold(f64::INFINITY, f64::min);
                include_objects = text_left > pw * 0.05 && text_right > pw * 0.05;
            } else {
                include_objects = true;
            }
        }
        let (lefts, rights): (&Vec<f64>, &Vec<f64>) = if include_objects {
            (
                if !group.all_lefts.is_empty() {
                    &group.all_lefts
                } else {
                    text_lefts
                },
                if !group.all_rights.is_empty() {
                    &group.all_rights
                } else {
                    text_rights
                },
            )
        } else {
            (
                if !text_lefts.is_empty() {
                    text_lefts
                } else {
                    &group.all_lefts
                },
                if !text_rights.is_empty() {
                    text_rights
                } else {
                    &group.all_rights
                },
            )
        };
        let left = clamp(
            if lefts.is_empty() {
                default
            } else {
                lefts.iter().copied().fold(f64::INFINITY, f64::min)
            },
            18.0,
            126.0_f64.min(pw * 0.32),
        );
        let mut right = clamp(
            if rights.is_empty() {
                default
            } else {
                rights.iter().copied().fold(f64::INFINITY, f64::min)
            },
            18.0,
            126.0_f64.min(pw * 0.32),
        );
        let mut left = left;
        if left + right > pw * 0.8 {
            left = default;
            right = default;
        }
        result.push((key, (left, right)));
    }
    result
}

/// Render native flow document.
pub(super) fn render_flow_native(doc: &Document) -> Result<Vec<u8>, String> {
    let (body_size, default_font) = body_style(doc);
    let (page_w, page_h, layout_left, layout_right, _, _) = page_layout(doc);
    let margins_by_size = flow_margins_by_size(doc);
    let first_key = (py_round(page_w, 1), py_round(page_h, 1));
    let lookup = |key: (f64, f64)| -> Option<(f64, f64)> {
        margins_by_size
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    };
    let (mut cur_left, mut cur_right) = lookup(first_key).unwrap_or((layout_left, layout_right));
    let top_margin = 18.0_f64;
    let bottom_margin = 18.0_f64;
    let style = StyleConfig {
        normal_font: default_font.clone(),
        normal_size_pt: body_size,
        space_before_twips: 0,
        space_after_twips: 0,
        normal_line_spacing: Some(1.0),
        patch_char_styles: true,
    };
    let core = CoreProps {
        title: if doc.title.is_empty() {
            String::new()
        } else {
            sanitize_text(&doc.title)
        },
        comments: format!("Converted from PDF by PdfToAll (engine: {})", doc.engine),
        category: "PdfToAll DOCX flow".to_string(),
    };
    let first_section = SectionProps {
        page_w,
        page_h,
        margins: [cur_left, cur_right, top_margin, bottom_margin],
        header_pt: 36.0,
        footer_pt: 36.0,
    };
    let builder = DocxBuilder::new(style, core, first_section);
    let mut state = NativeFlow {
        builder,
        body_size,
        default_font,
        shape_id: 0,
        shapetype_done: false,
        page_index: 0,
        page_pw: page_w,
        page_ph: page_h,
        page_right: page_w - cur_right,
        current_margins: [cur_left, cur_right],
        cursor: 0.0,
        pending_rules: Vec::new(),
        prev_para_idx: None,
        anchor_slot: 0,
        anchor_para: FlowPara::new(),
        positional: Vec::new(),
        active_number_num_id: 0,
        last_numbered_item: 0,
        last_was_numbered: false,
    };
    let mut current_size = (page_w, page_h);
    for (page_index, page) in doc.pages.iter().enumerate() {
        let page_pw = if page.width > 0.0 { page.width } else { page_w };
        let page_ph = if page.height > 0.0 {
            page.height
        } else {
            page_h
        };
        if page_index > 0
            && ((page_pw - current_size.0).abs() > 2.0 || (page_ph - current_size.1).abs() > 2.0)
        {
            let size_key = (py_round(page_pw, 1), py_round(page_ph, 1));
            if let Some((left, right)) = lookup(size_key) {
                cur_left = left;
                cur_right = right;
            }
            state.builder.add_section(SectionProps {
                page_w: page_pw,
                page_h: page_ph,
                margins: [cur_left, cur_right, top_margin, bottom_margin],
                header_pt: 36.0,
                footer_pt: 36.0,
            });
            current_size = (page_pw, page_ph);
        }
        state.page_index = page_index;
        state.page_pw = page_pw;
        state.page_ph = page_ph;
        state.current_margins = [cur_left, cur_right];
        state.page_right = page_pw - cur_right;
        state.cursor = top_margin + 1.0;
        state.prev_para_idx = None;
        state.positional.clear();
        state.active_number_num_id = 0;
        state.last_numbered_item = 0;
        state.last_was_numbered = false;

        let mut anchor_para = FlowPara::new();
        anchor_para.space_before(0.0);
        anchor_para.space_after(0.0);
        anchor_para.line_spacing_pt(1.0);
        anchor_para.left_indent(0.0);
        anchor_para.right_indent(0.0);
        let changed =
            (page_pw - current_size.0).abs() > 2.0 || (page_ph - current_size.1).abs() > 2.0;
        if page_index > 0 && !changed {
            anchor_para.page_break_before(true);
        } else if page_index > 0 {
            anchor_para.page_break_before(false);
        }
        state.anchor_para = anchor_para;
        state.anchor_slot = state.builder.push_body_slot(state.anchor_para.xml());

        let raw_background = page.background.as_ref();
        let has_bg = raw_background.is_some_and(|bg| !bg.data.is_empty());
        let background_rules = if has_bg {
            background_horizontal_rules(page)
        } else {
            None
        };
        state.pending_rules = background_rules.clone().unwrap_or_default();
        if has_bg && background_rules.is_none() {
            let mut runs = String::new();
            let added = add_page_background_anchor(
                &mut state.builder,
                page,
                page_pw,
                page_ph,
                1 + page_index as i64 * 1000,
                &mut runs,
            );
            if added {
                state.anchor_para.runs.push_str(&runs);
                state.refresh_anchor();
            }
        }
        for furniture in &page.furniture {
            if furniture.text.is_empty() && furniture.lines.is_empty() {
                continue;
            }
            state.shape_id += 1;
            if let Some(xml) = block_textbox_xml(
                furniture,
                page_pw,
                state.body_size,
                &state.default_font,
                state.shape_id,
                !state.shapetype_done,
            ) {
                state.anchor_para.runs.push_str(&xml);
                state.shapetype_done = true;
                state.refresh_anchor();
            }
        }

        let page_blocks = merge_flow_row_fragments(&page.blocks);
        let inline_image_ids = flow_inline_image_ids(&page_blocks);
        state.process_page(&page_blocks, &inline_image_ids);
    }
    state.builder.build()
}
