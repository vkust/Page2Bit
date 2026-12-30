//! Flow-mode DOCX renderer ported from `render/docx.py`.
#![allow(clippy::needless_range_loop)]

mod background;
mod native;

use super::common::*;
use super::metrics::{fit_cell_font_size, flow_line_specs, measure_line_width, measure_word_width};
use super::package::{inline_picture_run_xml, CoreProps, DocxBuilder, SectionProps, StyleConfig};
use crate::model::{
    cell_visual_lines, sanitize_text, Block, Document, TableCell, TextLine, TextRun,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
    Justify,
}

impl Align {
    pub(crate) fn xml(self) -> &'static str {
        match self {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
            Align::Justify => "both",
        }
    }
}

/// Python-docx `Length.twips` for `Pt(points)`.
pub(crate) fn pt_length_twips(points: f64) -> i64 {
    let emu = pt_emu_trunc(points);
    (emu as f64 / 635.0).round() as i64
}

/// `_font_pt(size)` half-points stored in `w:sz`.
fn flow_font_half_points(size: f64) -> i64 {
    let rounded_half = py_round(size * 2.0, 0);
    rounded_half as i64
}

fn starts_with_digit(text: &str) -> bool {
    text.chars().next().is_some_and(|ch| ch.is_numeric())
}

/// Safe font size: `_safe_size(value, fallback)`.
pub(crate) fn safe_size(value: f64, fallback: f64) -> f64 {
    if value != 0.0 && (4.0..=72.0).contains(&value) {
        value
    } else {
        fallback
    }
}

pub(crate) fn is_prose_block(block: &Block) -> bool {
    let lines: Vec<&TextLine> = block
        .lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    if block.kind != "paragraph" || lines.is_empty() {
        return false;
    }
    if toc_leader_regex().is_match(&block.text) {
        return true;
    }
    if lines.len() < 2 {
        return false;
    }
    if block.align == "justify" {
        return lines.len() >= 2;
    }
    let mut xs: Vec<f64> = lines.iter().map(|line| line.bbox[0]).collect();
    if xs.len() > 2 && block.first_line_indent > 0.5 {
        xs.remove(0);
    }
    let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
    if max_x - min_x > 6.0 {
        return false;
    }
    let last = lines.last().expect("non-empty");
    let stripped = last.text.trim();
    let ends_sentence = ['.', '!', '?', '…', '»', '"']
        .iter()
        .any(|ch| stripped.ends_with(*ch));
    if !ends_sentence {
        return false;
    }
    let average_words = lines
        .iter()
        .map(|line| line.text.split_whitespace().count())
        .sum::<usize>() as f64
        / lines.len() as f64;
    let total_chars: usize = lines.iter().map(|line| line.text.chars().count()).sum();
    average_words >= 4.0 && total_chars >= 80
}

pub(crate) fn flow_alignment(
    block: &Block,
    page_width: f64,
    left_margin: f64,
    right_margin: f64,
) -> Align {
    let x0 = block.bbox[0];
    let x1 = block.bbox[2];
    if x1 <= x0 {
        return Align::Left;
    }
    match block.align.to_lowercase().as_str() {
        "center" => return Align::Center,
        "right" => return Align::Right,
        "justify" => return Align::Justify,
        "left" => return Align::Left,
        _ => {}
    }
    let content_left = left_margin;
    let content_right = page_width - right_margin;
    let content_w = (content_right - content_left).max(1.0);
    let block_w = x1 - x0;
    let center = (x0 + x1) / 2.0;
    let content_center = (content_left + content_right) / 2.0;
    if block.tab_stop > 0.0 {
        return Align::Left;
    }
    if x1 >= content_right - 12.0
        && x0 > content_left + 0.35 * content_w
        && center > content_center + 15.0
    {
        return Align::Right;
    }
    if (center - content_center).abs() <= 12.0_f64.max(content_w * 0.035)
        && block_w < content_w * 0.88
        && x0 > content_left + 12.0
    {
        return Align::Center;
    }
    Align::Left
}

#[derive(Clone, Debug)]
pub(crate) struct TabStop {
    pos_pt: f64,
    val: &'static str,
}

/// Direct OOXML paragraph builder mimicking python-docx paragraph formatting.
#[derive(Clone, Debug, Default)]
pub(crate) struct FlowPara {
    pstyle: Option<String>,
    keep_next: Option<bool>,
    page_break_before: Option<bool>,
    num_id: Option<u32>,
    p_bdr_bottom: Option<(i64, String)>,
    tabs: Vec<TabStop>,
    spacing_before: Option<f64>,
    spacing_after: Option<f64>,
    line_exact_pt: Option<f64>,
    line_multiple: Option<f64>,
    left_indent: Option<f64>,
    right_indent: Option<f64>,
    first_line_indent: Option<f64>,
    contextual: bool,
    jc: Option<Align>,
    pub(crate) runs: String,
}

impl FlowPara {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn styled(style_name: &str) -> Self {
        let mut para = Self::new();
        para.set_style(style_name);
        para
    }

    pub(crate) fn set_style(&mut self, style_name: &str) {
        let id = match style_name {
            "Heading 1" => "Heading1".to_string(),
            "Heading 2" => "Heading2".to_string(),
            "Heading 3" => "Heading3".to_string(),
            "Heading 4" => "Heading4".to_string(),
            "List Bullet" => "ListBullet".to_string(),
            "List Number" => "ListNumber".to_string(),
            "Table Grid" => "TableGrid".to_string(),
            other => other.replace(' ', ""),
        };
        self.pstyle = Some(id);
    }

    pub(crate) fn set_alignment(&mut self, align: Align) {
        self.jc = Some(align);
    }

    pub(crate) fn space_before(&mut self, pt: f64) {
        self.spacing_before = Some(pt);
    }

    pub(crate) fn space_after(&mut self, pt: f64) {
        self.spacing_after = Some(pt);
    }

    pub(crate) fn line_spacing_pt(&mut self, pt: f64) {
        self.line_exact_pt = Some(pt);
        self.line_multiple = None;
    }

    pub(crate) fn line_spacing_multiple(&mut self, value: f64) {
        self.line_multiple = Some(value);
        self.line_exact_pt = None;
    }

    pub(crate) fn left_indent(&mut self, pt: f64) {
        self.left_indent = Some(pt);
    }

    pub(crate) fn right_indent(&mut self, pt: f64) {
        self.right_indent = Some(pt);
    }

    pub(crate) fn first_line_indent(&mut self, pt: f64) {
        self.first_line_indent = Some(pt);
    }

    pub(crate) fn keep_with_next(&mut self, value: bool) {
        self.keep_next = Some(value);
    }

    pub(crate) fn page_break_before(&mut self, value: bool) {
        self.page_break_before = Some(value);
    }

    pub(crate) fn set_num(&mut self, num_id: u32) {
        self.num_id = Some(num_id);
    }

    pub(crate) fn contextual_zero(&mut self) {
        self.contextual = true;
    }

    pub(crate) fn bottom_border(&mut self, sz: i64, color: &str) {
        self.p_bdr_bottom = Some((sz, color.to_string()));
    }

    pub(crate) fn add_tab_stop(&mut self, pos_pt: f64, val: &'static str) {
        if let Some(existing) = self
            .tabs
            .iter_mut()
            .find(|tab| (tab.pos_pt - pos_pt).abs() < 0.005)
        {
            existing.val = val;
            return;
        }
        self.tabs.push(TabStop { pos_pt, val });
        self.tabs.sort_by(|a, b| a.pos_pt.total_cmp(&b.pos_pt));
    }

    pub(crate) fn add_break(&mut self) {
        self.runs.push_str("<w:r><w:br/></w:r>");
    }

    pub(crate) fn add_tab(&mut self) {
        self.runs.push_str("<w:r><w:tab/></w:r>");
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_text_run(
        &mut self,
        text: &str,
        font_name: &str,
        font_size: f64,
        bold: bool,
        italic: bool,
        underline: bool,
        color: &str,
        char_spacing: i64,
        rise: f64,
    ) {
        self.runs.push_str(&flow_run_xml(
            text,
            font_name,
            font_size,
            bold,
            italic,
            underline,
            color,
            char_spacing,
            rise,
        ));
    }

    pub(crate) fn xml(&self) -> String {
        let mut ppr = String::new();
        if let Some(style) = &self.pstyle {
            ppr.push_str(&format!(r#"<w:pStyle w:val="{style}"/>"#));
        }
        match self.keep_next {
            Some(true) => ppr.push_str("<w:keepNext/>"),
            Some(false) => ppr.push_str(r#"<w:keepNext w:val="0"/>"#),
            None => {}
        }
        match self.page_break_before {
            Some(true) => ppr.push_str("<w:pageBreakBefore/>"),
            Some(false) => ppr.push_str(r#"<w:pageBreakBefore w:val="0"/>"#),
            None => {}
        }
        if let Some(num_id) = self.num_id {
            ppr.push_str(&format!(
                r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{num_id}"/></w:numPr>"#
            ));
        }
        if let Some((sz, color)) = &self.p_bdr_bottom {
            ppr.push_str(&format!(
                r#"<w:pBdr><w:bottom w:val="single" w:sz="{sz}" w:space="0" w:color="{color}"/></w:pBdr>"#
            ));
        }
        if !self.tabs.is_empty() {
            ppr.push_str("<w:tabs>");
            for tab in &self.tabs {
                ppr.push_str(&format!(
                    r#"<w:tab w:val="{}" w:pos="{}"/>"#,
                    tab.val,
                    pt_length_twips(tab.pos_pt)
                ));
            }
            ppr.push_str("</w:tabs>");
        }
        let mut spacing_attrs = String::new();
        if let Some(before) = self.spacing_before {
            spacing_attrs.push_str(&format!(r#" w:before="{}""#, pt_length_twips(before)));
        }
        if let Some(after) = self.spacing_after {
            spacing_attrs.push_str(&format!(r#" w:after="{}""#, pt_length_twips(after)));
        }
        if let Some(line) = self.line_exact_pt {
            spacing_attrs.push_str(&format!(
                r#" w:line="{}" w:lineRule="exact""#,
                pt_length_twips(line)
            ));
        } else if let Some(value) = self.line_multiple {
            spacing_attrs.push_str(&format!(
                r#" w:line="{}" w:lineRule="auto""#,
                round_int(value * 240.0)
            ));
        }
        if !spacing_attrs.is_empty() {
            ppr.push_str(&format!("<w:spacing{spacing_attrs}/>"));
        }
        let mut ind_attrs = String::new();
        if let Some(left) = self.left_indent {
            ind_attrs.push_str(&format!(r#" w:left="{}""#, pt_length_twips(left)));
        }
        if let Some(right) = self.right_indent {
            ind_attrs.push_str(&format!(r#" w:right="{}""#, pt_length_twips(right)));
        }
        if let Some(first) = self.first_line_indent {
            if first >= 0.0 {
                ind_attrs.push_str(&format!(r#" w:firstLine="{}""#, pt_length_twips(first)));
            } else {
                ind_attrs.push_str(&format!(r#" w:hanging="{}""#, pt_length_twips(-first)));
            }
        }
        if !ind_attrs.is_empty() {
            ppr.push_str(&format!("<w:ind{ind_attrs}/>"));
        }
        if self.contextual {
            ppr.push_str(r#"<w:contextualSpacing w:val="0"/>"#);
        }
        if let Some(align) = self.jc {
            ppr.push_str(&format!(r#"<w:jc w:val="{}"/>"#, align.xml()));
        }
        let ppr_xml = if ppr.is_empty() {
            String::new()
        } else {
            format!("<w:pPr>{ppr}</w:pPr>")
        };
        if ppr_xml.is_empty() && self.runs.is_empty() {
            "<w:p/>".to_string()
        } else {
            format!("<w:p>{ppr_xml}{}</w:p>", self.runs)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn flow_run_xml(
    text: &str,
    font_name: &str,
    font_size: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    color: &str,
    char_spacing: i64,
    rise: f64,
) -> String {
    let text = sanitize_text(text);
    let font = if font_name.is_empty() {
        "Arial"
    } else {
        font_name
    };
    let family = escape_attr(font);
    let mut rpr = format!(r#"<w:rFonts w:ascii="{family}" w:hAnsi="{family}"/>"#);
    if bold {
        rpr.push_str("<w:b/>");
    } else {
        rpr.push_str(r#"<w:b w:val="0"/>"#);
    }
    if italic {
        rpr.push_str("<w:i/>");
    } else {
        rpr.push_str(r#"<w:i w:val="0"/>"#);
    }
    rpr.push_str(&format!(
        r#"<w:color w:val="{}"/>"#,
        hex_color(color, "000000")
    ));
    if char_spacing != 0 {
        rpr.push_str(&format!(r#"<w:spacing w:val="{char_spacing}"/>"#));
    }
    if rise.abs() > 0.05 {
        rpr.push_str(&format!(
            r#"<w:position w:val="{}"/>"#,
            round_int(rise * 2.0)
        ));
    }
    rpr.push_str(&format!(
        r#"<w:sz w:val="{}"/>"#,
        flow_font_half_points(font_size)
    ));
    if underline {
        rpr.push_str(r#"<w:u w:val="single"/>"#);
    }
    let preserve = if text.trim() != text {
        r#" xml:space="preserve""#
    } else {
        ""
    };
    format!(
        "<w:r><w:rPr>{rpr}</w:rPr><w:t{preserve}>{}</w:t></w:r>",
        escape_text(&text)
    )
}

/// Split text on tab/newline separators (Python `re.split(r"([\t\n])", text)`).
fn split_tab_newline(text: &str) -> Vec<(&str, Option<char>)> {
    let mut parts: Vec<(&str, Option<char>)> = Vec::new();
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '\t' || ch == '\n' {
            if index > start {
                parts.push((&text[start..index], None));
            }
            parts.push(("", Some(ch)));
            start = index + ch.len_utf8();
        }
    }
    if start < text.len() {
        parts.push((&text[start..], None));
    }
    if parts.is_empty() && !text.is_empty() {
        parts.push((text, None));
    }
    parts
}

/// Python `re.split(r"(\s+)", piece)` preserving whitespace pieces.
pub(crate) fn split_whitespace_runs(text: &str) -> Vec<&str> {
    let mut pieces: Vec<&str> = Vec::new();
    let mut start: Option<usize> = None;
    let mut current_ws: Option<bool> = None;
    for (index, ch) in text.char_indices() {
        let ws = ch.is_whitespace();
        match (start, current_ws) {
            (None, _) => {
                start = Some(index);
                current_ws = Some(ws);
            }
            (Some(s), Some(flag)) if flag != ws => {
                pieces.push(&text[s..index]);
                start = Some(index);
                current_ws = Some(ws);
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        pieces.push(&text[s..]);
    }
    pieces
}

/// `_append_styled_specs` from docx.py.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_styled_specs(
    para: &mut FlowPara,
    specs: &[TextRun],
    fallback_font: &str,
    fallback_size: f64,
    fallback_color: &str,
    char_spacing: i64,
    space_spacing: Option<i64>,
) {
    for spec in specs {
        let text = sanitize_text(&spec.text);
        for (piece, sep) in split_tab_newline(&text) {
            if let Some('\t') = sep {
                para.add_tab();
                continue;
            }
            if let Some('\n') = sep {
                para.add_break();
                continue;
            }
            if piece.is_empty() {
                continue;
            }
            let size = if spec.font_size != 0.0 && (4.0..=72.0).contains(&spec.font_size) {
                spec.font_size
            } else {
                fallback_size
            };
            let pieces: Vec<&str> =
                if space_spacing.is_some() && piece.chars().any(|ch| ch.is_whitespace()) {
                    split_whitespace_runs(piece)
                } else {
                    vec![piece]
                };
            for sub in pieces {
                if sub.is_empty() {
                    continue;
                }
                let is_space = sub.chars().all(|ch| ch.is_whitespace());
                let spacing = if is_space {
                    space_spacing.unwrap_or(char_spacing)
                } else {
                    char_spacing
                };
                para.add_text_run(
                    sub,
                    or_str(&spec.font_name, fallback_font),
                    size,
                    spec.bold,
                    spec.italic,
                    spec.underline,
                    or_str(&spec.color, fallback_color),
                    spacing,
                    spec.rise,
                );
            }
        }
    }
}

/// `_add_styled_text` from docx.py.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_styled_text(
    para: &mut FlowPara,
    text: &str,
    block: &Block,
    body_size: f64,
    default_font: &str,
    use_block_size: bool,
    italic_override: Option<bool>,
) {
    let run_specs: Vec<TextRun> = if !block.runs.is_empty() {
        block.runs.clone()
    } else {
        vec![TextRun {
            text: text.to_string(),
            font_name: block.font_name.clone(),
            font_size: block.font_size,
            bold: block.bold,
            italic: block.italic,
            color: block.color.clone(),
            ..TextRun::default()
        }]
    };
    for spec in &run_specs {
        let cleaned = sanitize_text(&spec.text);
        for (piece, sep) in split_tab_newline(&cleaned) {
            if let Some('\t') = sep {
                para.add_tab();
                continue;
            }
            if let Some('\n') = sep {
                para.add_break();
                continue;
            }
            if piece.is_empty() {
                continue;
            }
            let font_name = or_str3(&spec.font_name, &block.font_name, default_font);
            let combined = if spec.font_size != 0.0 {
                spec.font_size
            } else {
                block.font_size
            };
            let font_size = if use_block_size && (5.0..=72.0).contains(&combined) {
                combined
            } else if spec.font_size != 0.0 {
                spec.font_size
            } else {
                body_size
            };
            let italic = italic_override.unwrap_or(spec.italic);
            para.add_text_run(
                piece,
                font_name,
                font_size,
                spec.bold,
                italic,
                spec.underline,
                or_str(&spec.color, &block.color),
                0,
                spec.rise,
            );
        }
    }
}

/// `_exact_line_plan` from docx.py.
pub(crate) fn exact_line_plan(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
    fallback_font: Option<&str>,
    fallback_size: Option<f64>,
) -> Option<Vec<(String, TextRun, i64)>> {
    let boxes = &line.word_boxes;
    let text = sanitize_text(&line.text);
    if boxes.is_empty() || text.is_empty() || text.contains('\t') || text.contains('\n') {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut matches: Vec<(usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index].is_whitespace() {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len() && !chars[index].is_whitespace() {
            index += 1;
        }
        matches.push((start, index));
    }
    if matches.len() != boxes.len() {
        return None;
    }
    let specs = flow_line_specs(line, block);
    let mut styled: Vec<(char, usize)> = Vec::new();
    for (spec_index, spec) in specs.iter().enumerate() {
        for ch in sanitize_text(&spec.text).chars() {
            styled.push((ch, spec_index));
        }
    }
    let styled_text: String = styled.iter().map(|(ch, _)| *ch).collect();
    if styled_text != text {
        return None;
    }
    let fallback_font = fallback_font
        .map(str::to_string)
        .unwrap_or_else(|| or_str3(&line.font_name, &block.font_name, default_font).to_string());
    let fallback_size_raw = fallback_size.unwrap_or(if line.font_size != 0.0 {
        line.font_size
    } else if block.font_size != 0.0 {
        block.font_size
    } else {
        body_size
    });
    let fallback_size = safe_size(fallback_size_raw, body_size);
    let measure = |start: usize, end: usize| -> Option<f64> {
        let mut total = 0.0_f64;
        let mut pos = start;
        while pos < end {
            let spec_index = styled[pos].1;
            let spec = &specs[spec_index];
            let mut chunk_end = pos + 1;
            while chunk_end < end && specs[styled[chunk_end].1] == *spec {
                chunk_end += 1;
            }
            let chunk: String = styled[pos..chunk_end].iter().map(|(ch, _)| *ch).collect();
            let width = measure_word_width(
                &chunk,
                or_str(&spec.font_name, &fallback_font),
                safe_size(spec.font_size, fallback_size),
                spec.bold,
                spec.italic,
            )?;
            total += width;
            pos = chunk_end;
        }
        Some(total)
    };
    let mut plan: Vec<(usize, usize, i64)> = Vec::new();
    for (match_index, &(match_start, match_end)) in matches.iter().enumerate() {
        let x0 = boxes[match_index][0];
        let x1 = boxes[match_index][1];
        let measured = measure(match_start, match_end)?;
        let delta = (x1 - x0) - measured;
        let spacing = if delta.abs() < 0.1 {
            0
        } else {
            let spacing = round_int(delta * 20.0 / (match_end - match_start).max(1) as f64);
            if !(-80..=80).contains(&spacing) {
                return None;
            }
            spacing
        };
        plan.push((match_start, match_end, spacing));
        if match_index + 1 < matches.len() {
            let gap_start = match_end;
            let gap_end = matches[match_index + 1].0;
            if gap_end <= gap_start
                || !chars[gap_start..gap_end]
                    .iter()
                    .all(|ch| ch.is_whitespace())
            {
                return None;
            }
            let target_gap = boxes[match_index + 1][0] - x1;
            let natural = measure(gap_start, gap_end)?;
            let delta_gap = target_gap - natural;
            let gap_spacing = if delta_gap.abs() < 0.05 {
                0
            } else {
                round_int(delta_gap * 20.0 / (gap_end - gap_start).max(1) as f64)
            };
            if !(-1000..=4000).contains(&gap_spacing) {
                return None;
            }
            plan.push((gap_start, gap_end, gap_spacing));
        }
    }
    let mut chunks: Vec<(String, TextRun, i64)> = Vec::new();
    for (start, end, spacing) in plan {
        let mut pos = start;
        while pos < end {
            let spec_index = styled[pos].1;
            let spec = &specs[spec_index];
            let mut chunk_end = pos + 1;
            while chunk_end < end && specs[styled[chunk_end].1] == *spec {
                chunk_end += 1;
            }
            let chunk: String = styled[pos..chunk_end].iter().map(|(ch, _)| *ch).collect();
            chunks.push((chunk, spec.clone(), spacing));
            pos = chunk_end;
        }
    }
    Some(chunks)
}

/// `_append_exact_plan` from docx.py.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_exact_plan(
    para: &mut FlowPara,
    plan: &[(String, TextRun, i64)],
    fallback_font: &str,
    fallback_size: f64,
    fallback_color: &str,
) {
    for (chunk, spec, spacing) in plan {
        let size = safe_size(spec.font_size, fallback_size);
        para.add_text_run(
            chunk,
            or_str(&spec.font_name, fallback_font),
            size,
            spec.bold,
            spec.italic,
            spec.underline,
            or_str(&spec.color, fallback_color),
            *spacing,
            spec.rise,
        );
    }
}

/// `_line_spacing_plan` from docx.py.
pub(crate) fn line_spacing_plan(
    line: &TextLine,
    block: &Block,
    specs: &[TextRun],
    default_font: &str,
    body_size: f64,
) -> (i64, Option<i64>) {
    let text: String = specs.iter().map(|spec| spec.text.as_str()).collect();
    let text_len = text.chars().count();
    if text_len < 2 || text.contains('\t') {
        return (0, None);
    }
    let target_width = line.bbox[2] - line.bbox[0];
    if target_width <= 0.1 {
        return (0, None);
    }
    let measured = measure_line_width(line, block, default_font, body_size);
    let delta = target_width - measured;
    if delta.abs() < 0.25 {
        return (0, None);
    }
    if delta > measured * 0.75 {
        return (0, None);
    }
    if delta > 0.0 && line.baseline <= 0.0 {
        return (0, None);
    }
    if delta < 0.0 {
        let spacing = (-1i64).min((delta * 20.0 / text_len as f64).floor() as i64);
        return (spacing.clamp(-16, 0), None);
    }
    let candidate = round_int(delta * 20.0 / text_len as f64);
    if candidate > 0 && candidate <= 8 {
        return (candidate, None);
    }
    let spaces = text.chars().filter(|ch| ch.is_whitespace()).count();
    if spaces > 0 {
        let space_twips = round_int((delta - 0.25) * 20.0 / spaces as f64);
        if space_twips > 0 && space_twips <= 4000 {
            return (0, Some(space_twips));
        }
    }
    (0, None)
}

/// `_flow_line_char_spacing` from docx.py.
pub(crate) fn flow_line_char_spacing(
    line: &TextLine,
    block: &Block,
    default_font: &str,
    body_size: f64,
    allow_positive: bool,
) -> i64 {
    let target = line.bbox[2] - line.bbox[0];
    let text_len = line.text.chars().count();
    if target <= 0.0 || text_len < 2 {
        return 0;
    }
    let measured = measure_line_width(line, block, default_font, body_size);
    let delta = target - measured;
    if delta.abs() < 0.05 {
        return 0;
    }
    if delta >= 0.0 {
        if !allow_positive {
            return 0;
        }
        let spacing = round_int(delta * 20.0 / text_len as f64);
        if spacing <= 0 || spacing > 8 {
            return 0;
        }
        return spacing.min(8);
    }
    let spacing = (-1i64).min((delta * 20.0 / text_len as f64).floor() as i64);
    spacing.clamp(-16, 0)
}

/// `_apply_ocr_flow_format` from docx.py.
pub(crate) fn apply_ocr_flow_format(
    block: &Block,
    para: &mut FlowPara,
    left: f64,
    alignment: Align,
) -> bool {
    if !block.ocr_line {
        return false;
    }
    para.space_before(block.space_before.max(0.0));
    para.space_after(block.space_after.max(0.0));
    if block.first_line_indent > 0.5 {
        para.first_line_indent(block.first_line_indent);
    } else if alignment == Align::Left && block.kind != "bullet" && block.align != "justify" {
        let shift = block.bbox[0] - left;
        if shift >= 8.0 {
            para.left_indent(shift);
        }
    }
    if block.tab_stop > 0.0 {
        let stop = 10.0_f64.max(block.tab_stop - left);
        para.add_tab_stop(stop, "left");
    }
    true
}

/// `_cell_line_pitch` from docx.py (flow variant with row-height cap).
fn cell_line_pitch(cell: &TableCell, n_lines: usize, size: f64) -> Option<f64> {
    if n_lines <= 1 {
        return None;
    }
    let mut engine_pitch = cell.line_pitch;
    if engine_pitch > 0.5 && size * 0.70 <= engine_pitch && engine_pitch <= size * 4.0 {
        if let Some(bbox) = cell.bbox {
            if bbox.len() == 4 {
                let cell_h = bbox[3] - bbox[1];
                let avail = cell_h - cell.pad_top - cell.pad_bottom;
                if avail > 0.0 {
                    let limit = ((avail - 1.5) / n_lines as f64).max(1.0);
                    engine_pitch = engine_pitch.min(limit);
                }
            }
        }
        if engine_pitch >= size * 0.70 {
            return Some(engine_pitch);
        }
    }
    if let Some(bbox) = cell.bbox {
        if bbox.len() == 4 {
            let cell_h = bbox[3] - bbox[1];
            let avail = cell_h - cell.pad_top - cell.pad_bottom;
            if avail > 0.0 {
                let distributed = (avail - size) / (n_lines as f64 - 1.0);
                let pitch = distributed.min(size * 1.6);
                if size * 0.90 <= pitch && pitch <= size * 3.5 {
                    return Some(pitch);
                }
            }
        }
    }
    Some(py_round(size * 1.15, 2))
}

/// Builds the cell paragraph XML for `_fill_flow_cell`; returns (paragraph_xml).
#[allow(clippy::too_many_arguments)]
fn fill_flow_cell_para(
    cell: &TableCell,
    fallback_font: &str,
    fallback_size: f64,
    header_bold: bool,
    font_scale: f64,
    max_width: Option<f64>,
    content_left: Option<f64>,
) -> String {
    let mut align = match cell.align.as_str() {
        "left" => Align::Left,
        "center" => Align::Center,
        "right" => Align::Right,
        "justify" => Align::Justify,
        _ => Align::Left,
    };
    let rotated = cell.rotation.abs() >= 1.0;
    if rotated {
        align = Align::Left;
    }
    let mut para = FlowPara::new();
    para.set_alignment(align);
    para.space_after(0.0);
    let mut size = safe_size(cell.font_size, fallback_size) * font_scale;
    let mut fit_limit: Option<f64> = None;
    if let Some(max_width) = max_width {
        if font_scale == 1.0 && cell.rotation.abs() < 1.0 {
            let fitted = fit_cell_font_size(
                cell,
                or_str(&cell.font_name, fallback_font),
                size,
                Some(max_width),
            );
            if let Some(fitted) = fitted {
                if fitted < size {
                    fit_limit = Some(fitted);
                    size = fitted;
                }
            }
        }
    }
    let lines = cell_visual_lines(cell);
    let ocr_cell = cell.runs.iter().any(|run| run.text == "\n");
    let pitch = cell_line_pitch(cell, lines.len(), size);
    let mut top_shift = 0.0_f64;
    if !rotated && cell.text_top_offset > 0.0 {
        let exact_h = if font_scale < 1.0 {
            Some(py_round(size * 1.16, 1))
        } else {
            pitch.map(|value| py_round(value, 2))
        };
        let font_lower = or_str(&cell.font_name, fallback_font).to_lowercase();
        let natural_offset = if let Some(exact_h) = exact_h {
            let glyph_ratio = if font_lower.contains("times") {
                0.738
            } else if font_lower.contains("arial") {
                0.662
            } else {
                0.70
            };
            0.787 * exact_h + 0.2 - glyph_ratio * size
        } else {
            0.18 * size
        };
        top_shift = (cell.text_top_offset - natural_offset).max(0.0);
    }
    para.space_before(py_round(top_shift, 2));

    let mut exact_plans: Vec<Vec<(String, TextRun, i64)>> = Vec::new();
    let mut first_xs: Vec<f64> = Vec::new();
    if !rotated
        && content_left.is_some()
        && cell.line_word_boxes.len() == lines.len()
        && !lines.is_empty()
    {
        let fill_font = or_str(&cell.font_name, fallback_font);
        let dummy = Block {
            kind: "paragraph".to_string(),
            font_name: fill_font.to_string(),
            font_size: size,
            ..Block::default()
        };
        for (line_runs, boxes) in lines.iter().zip(cell.line_word_boxes.iter()) {
            let line_text: String = line_runs.iter().map(|run| run.text.as_str()).collect();
            if boxes.is_empty() || boxes.len() != line_text.split_whitespace().count() {
                exact_plans.clear();
                first_xs.clear();
                break;
            }
            let temp_line = TextLine {
                text: line_text,
                bbox: [boxes[0][0], 0.0, boxes[boxes.len() - 1][1], 1.0],
                font_size: size,
                font_name: fill_font.to_string(),
                runs: line_runs.clone(),
                word_boxes: boxes.clone(),
                ..TextLine::default()
            };
            let plan = exact_line_plan(
                &temp_line,
                &dummy,
                fallback_font,
                size,
                Some(fill_font),
                Some(size),
            );
            let Some(plan) = plan else {
                exact_plans.clear();
                first_xs.clear();
                break;
            };
            exact_plans.push(plan);
            first_xs.push(boxes[0][0]);
        }
        if !exact_plans.is_empty() {
            let max_x = first_xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min_x = first_xs.iter().copied().fold(f64::INFINITY, f64::min);
            if max_x - min_x > 1.0 {
                exact_plans.clear();
            }
        }
    }
    if rotated {
        let pitch = pitch.unwrap_or_else(|| py_round(size * 1.15, 2));
        para.line_spacing_pt(py_round(pitch, 2));
        para.left_indent(clamp(cell.pad_bottom, 0.0, 20.0));
    } else if font_scale < 1.0 {
        para.line_spacing_pt(py_round(size * 1.16, 1));
    } else if let Some(pitch) = pitch {
        para.line_spacing_pt(py_round(pitch, 2));
    } else {
        para.line_spacing_multiple(1.0);
    }
    if !exact_plans.is_empty() {
        para.set_alignment(Align::Left);
        let left_delta = (first_xs.iter().copied().fold(f64::INFINITY, f64::min)
            - content_left.unwrap_or(0.0))
        .max(0.0);
        if left_delta > 0.01 {
            para.left_indent(left_delta);
        }
        para.right_indent(-2.5);
        let fill_font = or_str(&cell.font_name, fallback_font);
        let fill_color = if cell.color.is_empty() {
            "#000000"
        } else {
            cell.color.as_str()
        };
        for (index, plan) in exact_plans.iter().enumerate() {
            if index > 0 {
                para.add_break();
            }
            append_exact_plan(&mut para, plan, fill_font, size, fill_color);
        }
    } else {
        let has_native_runs = !cell.runs.is_empty();
        for (index, line_runs) in lines.iter().enumerate() {
            if index > 0 {
                para.add_break();
            }
            for spec in line_runs {
                let text = sanitize_text(&spec.text);
                if text.is_empty() {
                    continue;
                }
                let bold = if has_native_runs {
                    spec.bold
                } else {
                    spec.bold || cell.bold || header_bold
                };
                let italic = if has_native_runs {
                    spec.italic
                } else {
                    spec.italic || cell.italic
                };
                let run_size = if ocr_cell {
                    size
                } else if has_native_runs {
                    let mut run_size = safe_size(spec.font_size, size);
                    if let Some(limit) = fit_limit {
                        if run_size > limit {
                            run_size = limit;
                        }
                    }
                    run_size
                } else {
                    size
                };
                let font_name = or_str3(&spec.font_name, &cell.font_name, fallback_font);
                let color = if !spec.color.is_empty() {
                    spec.color.as_str()
                } else if !cell.color.is_empty() {
                    cell.color.as_str()
                } else {
                    "#000000"
                };
                para.add_text_run(
                    &text,
                    font_name,
                    run_size,
                    bold,
                    italic,
                    spec.underline,
                    color,
                    0,
                    spec.rise,
                );
            }
        }
    }
    para.xml()
}

/// `_render_flow_table` from docx.py; returns the final `<w:tbl>` XML.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_flow_table_xml(
    block: &Block,
    _page_pw: f64,
    left: f64,
    _right: f64,
    page_content_w: f64,
    body_size: f64,
    default_font: &str,
) -> Option<String> {
    let table_data = block.table.as_ref()?;
    if table_data.rows.is_empty() {
        return None;
    }
    let mut rows = table_data.normalized();
    let n_cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let mut meta: Vec<Vec<Option<TableCell>>> = table_data.cell_grid();
    let native_meta = !meta.is_empty();
    if native_meta {
        for row in &mut meta {
            row.truncate(n_cols);
            row.resize(n_cols, None);
        }
        while meta.len() < rows.len() {
            meta.push(vec![None; n_cols]);
        }
    } else {
        meta = rows
            .iter()
            .map(|row| {
                (0..n_cols)
                    .map(|c| {
                        Some(TableCell {
                            text: row.get(c).cloned().unwrap_or_default(),
                            ..TableCell::default()
                        })
                    })
                    .collect()
            })
            .collect();
    }
    let mut row_edges_source: Vec<f64> = table_data.row_edges.clone();
    if !meta.is_empty() && row_edges_source.len() == rows.len() + 1 {
        while rows.len() > 1 {
            let last_index = rows.len() - 1;
            let height = row_edges_source[last_index + 1] - row_edges_source[last_index];
            let has_text = meta
                .get(last_index)
                .map(|row| {
                    row.iter().any(|cell| {
                        cell.as_ref()
                            .is_some_and(|cell| !cell.text.trim().is_empty())
                    })
                })
                .unwrap_or(false);
            if (0.0..4.5).contains(&height) && !has_text {
                rows.pop();
                meta.pop();
                row_edges_source.pop();
            } else {
                break;
            }
        }
    }
    let n_rows = rows.len();
    if n_rows == 0 {
        return None;
    }
    let table_w = if block.bbox[2] > block.bbox[0] {
        block.bbox[2] - block.bbox[0]
    } else {
        page_content_w
    };
    let table_w = clamp(table_w, 36.0, page_content_w);
    let edges_candidate: Vec<f64> = if table_data.col_edges.len() == n_cols + 1 {
        table_data.col_edges.clone()
    } else {
        Vec::new()
    };
    let edges_valid = !edges_candidate.is_empty()
        && (0..n_cols).all(|i| edges_candidate[i + 1] > edges_candidate[i]);
    let mut col_ws: Vec<f64> = if edges_valid {
        (0..n_cols)
            .map(|i| edges_candidate[i + 1] - edges_candidate[i])
            .collect()
    } else {
        vec![table_w / n_cols as f64; n_cols]
    };
    let mut total_w: f64 = col_ws.iter().sum();
    let indent_pt = (block.bbox[0] - left).max(0.0);
    if total_w > page_content_w && total_w > 0.0 {
        let scale = page_content_w / total_w;
        for width in &mut col_ws {
            *width *= scale;
        }
        total_w = page_content_w;
    }

    let mut owner: Vec<Vec<(usize, usize)>> = (0..n_rows)
        .map(|r| (0..n_cols).map(|c| (r, c)).collect())
        .collect();
    for r in 0..n_rows {
        for c in 0..n_cols {
            let Some(cell) = meta[r][c].as_ref() else {
                continue;
            };
            let rs = cell.rowspan.max(1) as usize;
            let cs = cell.colspan.max(1) as usize;
            if rs == 1 && cs == 1 {
                continue;
            }
            for rr in r..n_rows.min(r + rs) {
                for cc in c..n_cols.min(c + cs) {
                    owner[rr][cc] = (r, c);
                }
            }
        }
    }

    let row_edges_valid_n = row_edges_source.len() == n_rows + 1
        && (0..n_rows).all(|i| row_edges_source[i + 1] > row_edges_source[i]);

    let mut rows_xml = String::new();
    let mut first_cell_left_pad = 0.0_f64;
    for r in 0..n_rows {
        let mut trpr = String::from("<w:cantSplit/>");
        if row_edges_valid_n {
            let mut row_h = row_edges_source[r + 1] - row_edges_source[r];
            if block.ocr_line {
                row_h = (row_h - 0.8).max(4.0);
            }
            if row_h > 4.0 {
                let h_rule = if native_meta && !block.ocr_line {
                    "exact"
                } else {
                    "atLeast"
                };
                trpr.push_str(&format!(
                    r#"<w:trHeight w:val="{}" w:hRule="{h_rule}"/>"#,
                    round_int(row_h * 20.0)
                ));
            }
        }
        let mut cells_xml = String::new();
        let mut c = 0usize;
        while c < n_cols {
            let (orow, ocol) = owner[r][c];
            let origin_cell = meta
                .get(orow)
                .and_then(|row| row.get(ocol))
                .and_then(|cell| cell.clone());
            let raw_colspan = origin_cell
                .as_ref()
                .map(|cell| cell.colspan.max(1) as usize)
                .unwrap_or(1);
            let raw_rowspan = origin_cell
                .as_ref()
                .map(|cell| cell.rowspan.max(1) as usize)
                .unwrap_or(1);
            let colspan = raw_colspan.min(n_cols - c).max(1);
            let rowspan = raw_rowspan.min(n_rows - r).max(1);
            if orow < r {
                let cell_width: f64 = col_ws[c..c + colspan].iter().sum();
                let tc_width = round_int(cell_width * 20.0).max(1);
                let span_xml = if colspan > 1 {
                    format!(r#"<w:gridSpan w:val="{colspan}"/>"#)
                } else {
                    String::new()
                };
                cells_xml.push_str(&format!(
                    r#"<w:tc><w:tcPr><w:tcW w:w="{tc_width}" w:type="dxa"/>{span_xml}<w:vMerge/></w:tcPr><w:p/></w:tc>"#
                ));
                c += colspan;
                continue;
            }
            let cell_width: f64 = col_ws[c..c + colspan].iter().sum();
            let tc_width = round_int(cell_width * 20.0).max(1);
            let span_xml = if colspan > 1 {
                format!(r#"<w:gridSpan w:val="{colspan}"/>"#)
            } else {
                String::new()
            };
            let vmerge_xml = if rowspan > 1 {
                r#"<w:vMerge w:val="restart"/>"#.to_string()
            } else {
                String::new()
            };
            let mut cell = origin_cell.unwrap_or_else(|| TableCell {
                text: rows[r].get(c).cloned().unwrap_or_default(),
                ..TableCell::default()
            });
            if cell.text.is_empty() && c < rows[r].len() {
                cell.text = rows[r][c].clone();
            }
            let fallback_size = if (4.0..=72.0).contains(&cell.font_size) {
                cell.font_size
            } else if (4.0..=72.0).contains(&block.font_size) {
                block.font_size
            } else {
                body_size
            };
            let align = match cell.align.as_str() {
                "left" => Align::Left,
                "center" => Align::Center,
                "right" => Align::Right,
                "justify" => Align::Justify,
                _ => Align::Left,
            };
            let rotated_cell = cell.rotation.abs() >= 1.0;
            let cell_left = if let Some(bbox) = cell.bbox {
                if bbox.len() == 4 {
                    bbox[0]
                } else if !edges_candidate.is_empty() && c < edges_candidate.len() {
                    edges_candidate[c]
                } else {
                    block.bbox[0]
                }
            } else if !edges_candidate.is_empty() && c < edges_candidate.len() {
                edges_candidate[c]
            } else {
                block.bbox[0]
            };
            let (left_pad, right_pad) = if rotated_cell {
                let n_lines = cell_visual_lines(&cell).len();
                let pitch = if n_lines > 1 {
                    cell_line_pitch(&cell, n_lines, fallback_size)
                        .unwrap_or_else(|| py_round(fallback_size * 1.15, 2))
                } else {
                    py_round(fallback_size * 1.15, 2)
                };
                let target_x = cell_left + cell.pad_left + fallback_size * 1.04;
                let b_off = 0.787 * pitch + 0.63;
                (clamp(target_x - cell_left - b_off, 0.0, cell_width), 0.0)
            } else if native_meta {
                let min_pad: f64 = 3.0;
                match align {
                    Align::Right => (min_pad, min_pad.max(clamp(cell.pad_right, 0.0, 14.0))),
                    Align::Center => (min_pad, min_pad),
                    Align::Justify => (
                        min_pad.max(clamp(cell.pad_left, 0.0, 16.0)),
                        min_pad.max(clamp(cell.pad_right, 0.0, 16.0)),
                    ),
                    Align::Left => (min_pad.max(clamp(cell.pad_left, 0.0, 16.0)), min_pad),
                }
            } else {
                (2.0, 2.0)
            };
            if r == 0 && c == 0 {
                first_cell_left_pad = left_pad;
            }
            let fallback_font = or_str3(&cell.font_name, &block.font_name, default_font);
            let para_xml = fill_flow_cell_para(
                &cell,
                fallback_font,
                fallback_size,
                r == 0 && !native_meta,
                if block.ocr_line { 0.90 } else { 1.0 },
                Some((cell_width - left_pad - right_pad - 0.8).max(1.0)),
                Some(cell_left + left_pad),
            );
            let mut tcpr =
                format!(r#"<w:tcPr><w:tcW w:w="{tc_width}" w:type="dxa"/>{span_xml}{vmerge_xml}"#);
            let fill = if !cell.fill.is_empty() {
                Some(cell.fill.clone())
            } else if !native_meta && r == 0 {
                Some("1F2937".to_string())
            } else {
                None
            };
            if let Some(fill) = fill {
                tcpr.push_str(&format!(
                    r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
                    hex_color(&fill, "FFFFFF")
                ));
            }
            tcpr.push_str(&format!(
                r#"<w:tcMar><w:top w:w="0" w:type="dxa"/><w:left w:w="{}" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="{}" w:type="dxa"/></w:tcMar>"#,
                round_int(left_pad * 20.0).max(0),
                round_int(right_pad * 20.0).max(0)
            ));
            if (cell.rotation - 90.0).abs() <= 5.0 {
                tcpr.push_str(r#"<w:textDirection w:val="btLr"/>"#);
            } else if (cell.rotation - 270.0).abs() <= 5.0 {
                tcpr.push_str(r#"<w:textDirection w:val="tbRl"/>"#);
            }
            tcpr.push_str(r#"<w:vAlign w:val="top"/></w:tcPr>"#);
            cells_xml.push_str(&format!("<w:tc>{tcpr}{para_xml}</w:tc>"));
            c += colspan;
        }
        rows_xml.push_str(&format!("<w:tr><w:trPr>{trpr}</w:trPr>{cells_xml}</w:tr>"));
    }

    let tbl_w = round_int(total_w * 20.0).max(1);
    let indent_val = round_int((indent_pt + first_cell_left_pad) * 20.0).max(0);
    let mut borders_xml = String::new();
    if native_meta && !table_data.border_color.is_empty() {
        let width = if table_data.border_width != 0.0 {
            table_data.border_width
        } else {
            0.5
        };
        let sz = round_int(width.max(0.1) * 8.0).clamp(2, 48);
        let color = hex_color(&table_data.border_color, "000000");
        let mut edges = String::new();
        for tag in ["top", "left", "bottom", "right", "insideH", "insideV"] {
            edges.push_str(&format!(
                r#"<w:{tag} w:val="single" w:sz="{sz}" w:space="0" w:color="{color}"/>"#
            ));
        }
        borders_xml = format!("<w:tblBorders>{edges}</w:tblBorders>");
    }
    let grid: String = col_ws
        .iter()
        .map(|width| format!(r#"<w:gridCol w:w="{}"/>"#, pt_length_twips(*width)))
        .collect();
    let xml = format!(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="{tbl_w}" w:type="dxa"/><w:jc w:val="left"/><w:tblInd w:w="{indent_val}" w:type="dxa"/>{borders_xml}<w:tblLayout w:type="fixed"/><w:tblLook w:val="04A0" w:firstRow="1" w:lastRow="0" w:firstColumn="1" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/></w:tblPr><w:tblGrid>{grid}</w:tblGrid>{rows_xml}</w:tbl>"#
    );
    Some(xml)
}

/// `_body_style` from docx.py.
pub(crate) fn body_style(doc: &Document) -> (f64, String) {
    let mut sizes: Vec<(f64, usize)> = Vec::new();
    let mut fonts: Vec<(String, usize)> = Vec::new();
    for page in &doc.pages {
        for block in &page.blocks {
            if matches!(block.kind.as_str(), "paragraph" | "bullet" | "caption")
                && !block.text.is_empty()
            {
                if (5.0..=36.0).contains(&block.font_size) {
                    let key = py_round(block.font_size, 1);
                    let count = block.text.chars().count();
                    if let Some(entry) = sizes.iter_mut().find(|(size, _)| *size == key) {
                        entry.1 += count;
                    } else {
                        sizes.push((key, count));
                    }
                }
                if !block.font_name.is_empty() {
                    let count = block.text.chars().count();
                    if let Some(entry) = fonts.iter_mut().find(|(font, _)| *font == block.font_name)
                    {
                        entry.1 += count;
                    } else {
                        fonts.push((block.font_name.clone(), count));
                    }
                }
            }
        }
    }
    let mut best_size = (0.0_f64, 0usize);
    for (size, count) in &sizes {
        if count > &best_size.1 {
            best_size = (*size, *count);
        }
    }
    let body_size = if sizes.is_empty() { 10.5 } else { best_size.0 };
    let mut best_font = (String::new(), 0usize);
    for (font, count) in &fonts {
        if count > &best_font.1 {
            best_font = (font.clone(), *count);
        }
    }
    let default_font = if fonts.is_empty() {
        "Calibri".to_string()
    } else {
        best_font.0
    };
    (body_size, default_font)
}

/// `_page_layout` from docx.py.
pub(crate) fn page_layout(doc: &Document) -> (f64, f64, f64, f64, f64, f64) {
    let first = doc.pages.first();
    let page_w = first
        .map(|page| if page.width > 0.0 { page.width } else { 595.0 })
        .unwrap_or(595.0);
    let page_h = first
        .map(|page| {
            if page.height > 0.0 {
                page.height
            } else {
                842.0
            }
        })
        .unwrap_or(842.0);
    let mut lefts: Vec<f64> = Vec::new();
    let mut rights: Vec<f64> = Vec::new();
    let mut all_lefts: Vec<f64> = Vec::new();
    let mut all_rights: Vec<f64> = Vec::new();
    let mut tops: Vec<f64> = Vec::new();
    let mut bottoms: Vec<f64> = Vec::new();
    for page in &doc.pages {
        let pw = if page.width > 0.0 { page.width } else { page_w };
        let ph = if page.height > 0.0 {
            page.height
        } else {
            page_h
        };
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
            all_lefts.push(clamp(x0, 0.0, pw));
            all_rights.push(clamp(pw - x1, 0.0, pw));
            if block.kind != "table" && block.kind != "image" {
                lefts.push(clamp(x0, 0.0, pw));
                rights.push(clamp(pw - x1, 0.0, pw));
            }
            tops.push(clamp(top, 0.0, ph));
            bottoms.push(clamp(ph - bottom, 0.0, ph));
        }
    }
    let default = 54.0;
    if lefts.is_empty() {
        lefts = all_lefts;
    }
    if rights.is_empty() {
        rights = all_rights;
    }
    let min_or = |values: &[f64]| -> Option<f64> {
        if values.is_empty() {
            None
        } else {
            Some(values.iter().copied().fold(f64::INFINITY, f64::min))
        }
    };
    let mut left = clamp(
        min_or(&lefts).unwrap_or(default),
        18.0,
        126.0_f64.min(page_w * 0.32),
    );
    let mut right = clamp(
        min_or(&rights).unwrap_or(default),
        18.0,
        126.0_f64.min(page_w * 0.32),
    );
    let mut top = clamp(
        min_or(&tops).unwrap_or(default),
        18.0,
        110.0_f64.min(page_h * 0.25),
    );
    let mut bottom = clamp(
        min_or(&bottoms).unwrap_or(default),
        18.0,
        110.0_f64.min(page_h * 0.25),
    );
    if left + right > page_w * 0.8 {
        left = default;
        right = default;
    }
    if top + bottom > page_h * 0.7 {
        top = default;
        bottom = default;
    }
    (page_w, page_h, left, right, top, bottom)
}

/// Render flow-mode DOCX bytes.
pub fn render_flow_docx_bytes(doc: &Document) -> Result<Vec<u8>, String> {
    if doc
        .pages
        .iter()
        .any(|page| page.blocks.iter().any(|block| block.ocr_line))
    {
        return render_flow_ocr(doc);
    }
    native::render_flow_native(doc)
}

/// `_render_flow_docx_ocr` from docx.py.
fn render_flow_ocr(doc: &Document) -> Result<Vec<u8>, String> {
    let (body_size, default_font) = body_style(doc);
    let (page_w, page_h, left, right, top, bottom) = page_layout(doc);
    let flow_bottom = bottom.clamp(18.0, 36.0);
    let content_w = (page_w - left - right).max(72.0);
    let content_h = (page_h - top - flow_bottom).max(72.0);
    let style = StyleConfig {
        normal_font: default_font.clone(),
        normal_size_pt: body_size,
        space_before_twips: 0,
        space_after_twips: pt_length_twips(3.0),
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
        margins: [left, right, top, flow_bottom],
        header_pt: 36.0,
        footer_pt: 36.0,
    };
    let mut builder = DocxBuilder::new(style, core, first_section);
    let mut current_size = (page_w, page_h);
    for (page_index, page) in doc.pages.iter().enumerate() {
        let page_pw = if page.width > 0.0 { page.width } else { page_w };
        let page_ph = if page.height > 0.0 {
            page.height
        } else {
            page_h
        };
        let mut page_content_w = (page_pw - left - right).max(72.0);
        let mut page_content_h = (page_ph - top - flow_bottom).max(72.0);
        page_content_w = content_w.min(page_content_w);
        page_content_h = content_h.min(page_content_h);
        let prepared = crate::flow::prepare_flow_blocks(page, page_content_w);
        if page_index > 0
            && ((page_pw - current_size.0).abs() > 2.0 || (page_ph - current_size.1).abs() > 2.0)
        {
            builder.add_section(SectionProps {
                page_w: page_pw,
                page_h: page_ph,
                margins: [left, right, top, flow_bottom],
                header_pt: 36.0,
                footer_pt: 36.0,
            });
            current_size = (page_pw, page_ph);
        } else if page_index > 0 && !prepared.is_empty() {
            let mut para = FlowPara::new();
            para.page_break_before(true);
            para.space_before(0.0);
            para.space_after(0.0);
            para.line_spacing_pt(1.0);
            builder.push_xml(para.xml());
        }
        for block in &prepared {
            let text = sanitize_text(&block.text);
            let mut alignment = flow_alignment(block, page_pw, left, right);
            if block.align == "justify" && block.kind == "paragraph" {
                alignment = Align::Justify;
            }
            match block.kind.as_str() {
                "heading" => {
                    let level = block.level.clamp(1, 4);
                    let mut para = FlowPara::styled(&format!("Heading {level}"));
                    para.set_alignment(alignment);
                    para.keep_with_next(true);
                    if !apply_ocr_flow_format(block, &mut para, left, alignment) {
                        para.space_before(6.0);
                        para.space_after(3.0);
                    }
                    add_styled_text(
                        &mut para,
                        &text,
                        block,
                        body_size,
                        &default_font,
                        5.0 <= block.font_size && block.font_size <= 72.0,
                        None,
                    );
                    builder.push_xml(para.xml());
                }
                "bullet" => {
                    let style_name = if starts_with_digit(&block.marker) {
                        "List Number"
                    } else {
                        "List Bullet"
                    };
                    let mut para = FlowPara::styled(style_name);
                    para.set_alignment(alignment);
                    if !apply_ocr_flow_format(block, &mut para, left, alignment) {
                        para.space_after(2.0);
                    } else if block.ocr_line && style_name == "List Bullet" {
                        let shift = (block.bbox[0] - left).max(0.0);
                        para.left_indent(shift + 11.5);
                        para.first_line_indent(-12.0);
                    }
                    add_styled_text(
                        &mut para,
                        &text,
                        block,
                        body_size,
                        &default_font,
                        true,
                        None,
                    );
                    builder.push_xml(para.xml());
                }
                "caption" => {
                    let mut para = FlowPara::new();
                    para.set_alignment(Align::Center);
                    if !apply_ocr_flow_format(block, &mut para, left, Align::Center) {
                        para.space_after(4.0);
                    }
                    add_styled_text(
                        &mut para,
                        &text,
                        block,
                        (body_size - 1.0).max(8.0),
                        &default_font,
                        true,
                        Some(true),
                    );
                    builder.push_xml(para.xml());
                }
                "image" => {
                    let Some(image) = block.image.as_ref() else {
                        continue;
                    };
                    if image.data.is_empty() {
                        continue;
                    }
                    let width_diff = block.bbox[2] - block.bbox[0];
                    let height_diff = block.bbox[3] - block.bbox[1];
                    let mut width_pt = if width_diff != 0.0 {
                        width_diff
                    } else if image.width != 0 {
                        image.width as f64
                    } else {
                        200.0
                    };
                    let mut height_pt = if height_diff != 0.0 {
                        height_diff
                    } else if image.height != 0 {
                        image.height as f64
                    } else {
                        120.0
                    };
                    if width_diff == 0.0 && image.width == 0 {
                        width_pt = 200.0;
                    }
                    if height_diff == 0.0 && image.height == 0 {
                        height_pt = 120.0;
                    }
                    let scale = 1.0_f64
                        .min(page_content_w / width_pt.max(1.0))
                        .min(page_content_h / height_pt.max(1.0));
                    let mut para = FlowPara::new();
                    para.set_alignment(flow_alignment(block, page_pw, left, right));
                    para.space_before(3.0);
                    para.space_after(4.0);
                    let (rel_id, ext) = builder.add_image(&image.data, &image.ext);
                    let doc_pr_id = builder.next_picture_id();
                    let cx = pt_emu_trunc(width_pt * scale);
                    let cy = pt_emu_trunc(height_pt * scale);
                    para.runs
                        .push_str(&inline_picture_run_xml(&rel_id, &ext, doc_pr_id, cx, cy));
                    builder.push_xml(para.xml());
                }
                "table" => {
                    if block
                        .table
                        .as_ref()
                        .is_some_and(|table| !table.rows.is_empty())
                    {
                        if let Some(xml) = render_flow_table_xml(
                            block,
                            page_pw,
                            left,
                            right,
                            page_content_w,
                            body_size,
                            &default_font,
                        ) {
                            builder.push_xml(xml);
                        }
                    }
                }
                _ => {
                    if !text.is_empty() {
                        let mut para = FlowPara::new();
                        para.set_alignment(alignment);
                        if !apply_ocr_flow_format(block, &mut para, left, alignment) {
                            para.space_after(3.0);
                        }
                        add_styled_text(
                            &mut para,
                            &text,
                            block,
                            body_size,
                            &default_font,
                            true,
                            None,
                        );
                        builder.push_xml(para.xml());
                    }
                }
            }
        }
    }
    builder.build()
}
