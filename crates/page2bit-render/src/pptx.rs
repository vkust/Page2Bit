//! PPTX renderer ported from `src/pdftoall/render/pptx.py` (direct OOXML).
#![allow(clippy::too_many_arguments, clippy::needless_range_loop)]

use std::collections::BTreeSet;
use std::io::{Cursor, Write};

use regex::Regex;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::model::{
    cell_visual_lines, sanitize_text, Block, Document, ImageAsset, Page, Table, TableCell,
    TextLine, TextRun,
};

const SLIDE_W_IN: f64 = 13.333;
const SLIDE_H_IN: f64 = 7.5;
const MAX_TABLE_ROWS: usize = 16;
const DEFAULT_FONT_PT: f64 = 10.0;
const MIN_FONT_PT: f64 = 5.0;
const EMU_PER_INCH: f64 = 914400.0;
const EMU_PER_PT: f64 = 12700.0;
const CELL_MARGIN_SIDE: i64 = 18288; // Inches(0.02)
const CELL_MARGIN_TB: i64 = 9144; // Inches(0.01)
const DEFAULT_TABLE_STYLE: &str = "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}";
const NO_STYLE_TABLE: &str = "{2D5ABB26-0587-4C30-8999-92F81FD0307C}";

// Static python-pptx default template parts (master, layouts, theme, props).
const PRES_PROPS_XML: &str = include_str!("../assets/pptx/ppt/presProps.xml");
const VIEW_PROPS_XML: &str = include_str!("../assets/pptx/ppt/viewProps.xml");
const TABLE_STYLES_XML: &str = include_str!("../assets/pptx/ppt/tableStyles.xml");
const THEME_XML: &str = include_str!("../assets/pptx/ppt/theme/theme1.xml");
const MASTER_XML: &str = include_str!("../assets/pptx/ppt/slideMasters/slideMaster1.xml");
const MASTER_RELS_XML: &str =
    include_str!("../assets/pptx/ppt/slideMasters/_rels/slideMaster1.xml.rels");
const DEFAULT_TEXT_STYLE: &str = include_str!("../assets/pptx/defaultTextStyle.xml");

const LAYOUT_XML: [&str; 11] = [
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout1.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout2.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout3.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout4.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout5.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout6.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout7.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout8.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout9.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout10.xml"),
    include_str!("../assets/pptx/ppt/slideLayouts/slideLayout11.xml"),
];

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#13;")
}

fn escape_attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\r', "&#13;")
        .replace('\n', "&#10;")
        .replace('\t', "&#9;")
}

fn inches_emu(inches: f64) -> i64 {
    (inches * EMU_PER_INCH) as i64
}

fn pt_emu(points: f64) -> i64 {
    (points * EMU_PER_PT) as i64
}

fn centipoints(points: f64) -> i64 {
    pt_emu(points).div_euclid(127)
}

/// Python `round(value, digits)` (round-half-even on the binary double).
fn py_round(value: f64, digits: usize) -> f64 {
    let text = format!("{:.*}", digits, value);
    text.parse().unwrap_or(value)
}

/// Python truthiness for `value or fallback` on strings.
fn or_string(value: &str, fallback: &str) -> String {
    if value.is_empty() {
        fallback.to_string()
    } else {
        value.to_string()
    }
}

fn rgb_hex(color: &str) -> Option<String> {
    let value = color.trim().trim_start_matches('#').to_ascii_uppercase();
    if value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(value)
    } else {
        None
    }
}

fn align_code(value: &str) -> Option<&'static str> {
    match value {
        "left" => Some("l"),
        "center" => Some("ctr"),
        "right" => Some("r"),
        "justify" => Some("just"),
        _ => None,
    }
}

fn toc_leader_regex() -> &'static Regex {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?::{2,}|\.{4,}|(?:\.\s*){4,})").expect("toc leader regex")
    });
    &RE
}

fn median(values: &[f64]) -> f64 {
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

fn layout(page: &Page) -> (f64, f64, f64) {
    let width = page.width.max(1.0);
    let height = page.height.max(1.0);
    let scale = (SLIDE_W_IN / width).min(SLIDE_H_IN / height);
    let offset_x = (SLIDE_W_IN - width * scale) / 2.0;
    let offset_y = (SLIDE_H_IN - height * scale) / 2.0;
    (scale, offset_x, offset_y)
}

fn estimate_wrap_line_count(text: &str, font_size: f64, width: f64) -> f64 {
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
    lines.max(1.0)
}

fn estimate_font_size(text: &str, width: f64, height: f64, default: f64) -> f64 {
    let clean = sanitize_text(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() || width <= 1.0 || height <= 1.0 {
        return default;
    }
    let mut best = default.clamp(6.0, 36.0);
    let mut best_error = f64::INFINITY;
    let mut size = 5.0_f64;
    while size <= 42.0 {
        let lines = estimate_wrap_line_count(&clean, size, width);
        let expected_height = (lines - 1.0) * size * 1.15 + size * 0.89;
        let error = (expected_height - height).abs();
        if error < best_error {
            best_error = error;
            best = size;
        }
        size += 0.25;
    }
    py_round(best.clamp(5.0, 42.0), 1)
}

/// One styled DrawingML run (`<a:r>`), mirroring `_style_run`.
fn run_xml(
    text: &str,
    size_pt: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    font_name: &str,
    color: &str,
) -> String {
    let clean = sanitize_text(text);
    let clamped = size_pt.clamp(MIN_FONT_PT, 96.0);
    let sz = centipoints(clamped);
    let mut xml = format!(
        r#"<a:r><a:rPr sz="{sz}" b="{}""#,
        if bold { "1" } else { "0" }
    );
    if italic {
        xml.push_str(r#" i="1""#);
    }
    if underline {
        xml.push_str(r#" u="sng""#);
    }
    let rgb = rgb_hex(color);
    let font = if font_name.is_empty() {
        None
    } else {
        Some(escape_attr(font_name))
    };
    if rgb.is_some() || font.is_some() {
        xml.push('>');
        if let Some(rgb) = rgb {
            xml.push_str(&format!(
                r#"<a:solidFill><a:srgbClr val="{rgb}"/></a:solidFill>"#
            ));
        }
        if let Some(font) = font {
            xml.push_str(&format!(r#"<a:latin typeface="{font}"/>"#));
        }
        xml.push_str("</a:rPr>");
    } else {
        xml.push_str("/>");
    }
    xml.push_str(&format!("<a:t>{}</a:t></a:r>", escape_text(&clean)));
    xml
}

fn fallback_run(line: &TextLine, block: &Block) -> TextRun {
    TextRun {
        text: line.text.clone(),
        font_name: or_string(&line.font_name, &block.font_name),
        font_size: if line.font_size != 0.0 {
            line.font_size
        } else {
            block.font_size
        },
        bold: line.bold || block.bold,
        italic: line.italic || block.italic,
        underline: false,
        color: or_string(&line.color, &block.color),
        rise: 0.0,
    }
}

fn line_specs(line: &TextLine, block: &Block) -> Vec<TextRun> {
    if !line.runs.is_empty() {
        let specs: Vec<TextRun> = line
            .runs
            .iter()
            .filter(|run| !sanitize_text(&run.text).is_empty())
            .cloned()
            .collect();
        if !specs.is_empty() {
            return specs;
        }
    }
    vec![fallback_run(line, block)]
}

fn line_specs_with_marker(line: &TextLine, block: &Block, first_line: bool) -> Vec<TextRun> {
    let specs = line_specs(line, block);
    if !first_line || block.kind != "bullet" {
        return specs;
    }
    let marker = sanitize_text(&block.marker).trim().to_string();
    if marker.is_empty() {
        return specs;
    }
    let joined: String = specs
        .iter()
        .map(|run| sanitize_text(&run.text))
        .collect::<Vec<_>>()
        .join("");
    if joined.trim_start().starts_with(&marker) {
        return specs;
    }
    let base = specs
        .first()
        .cloned()
        .unwrap_or_else(|| fallback_run(line, block));
    let marker_run = TextRun {
        text: format!("{marker} "),
        font_name: base.font_name.clone(),
        font_size: base.font_size,
        bold: base.bold,
        italic: base.italic,
        underline: base.underline,
        color: base.color.clone(),
        rise: 0.0,
    };
    let mut result = Vec::with_capacity(specs.len() + 1);
    result.push(marker_run);
    result.extend(specs);
    result
}

fn line_runs_xml(
    line: &TextLine,
    block: &Block,
    specs: &[TextRun],
    scale: f64,
    fallback_pt: f64,
) -> String {
    let mut xml = String::new();
    for item in specs {
        let text = sanitize_text(&item.text);
        if text.is_empty() {
            continue;
        }
        let mut size = item.font_size;
        if size == 0.0 {
            size = line.font_size;
        }
        if size == 0.0 {
            size = block.font_size;
        }
        if size == 0.0 {
            size = fallback_pt;
        }
        let font_name = if !item.font_name.is_empty() {
            item.font_name.clone()
        } else if !line.font_name.is_empty() {
            line.font_name.clone()
        } else {
            block.font_name.clone()
        };
        let color = if !item.color.is_empty() {
            item.color.clone()
        } else if !line.color.is_empty() {
            line.color.clone()
        } else {
            block.color.clone()
        };
        xml.push_str(&run_xml(
            &text,
            size * scale * 72.0,
            item.bold,
            item.italic,
            item.underline,
            &font_name,
            &color,
        ));
    }
    xml
}

#[derive(Clone, Debug, Default)]
struct Paragraph {
    align: Option<String>,
    mar_l: Option<i64>,
    indent: Option<i64>,
    ln_spc_pts: Option<i64>,
    ln_spc_pct: Option<i64>,
    space_before: bool,
    space_after: bool,
    content: String,
}

impl Paragraph {
    fn xml(&self) -> String {
        let has_attrs = self.align.is_some() || self.mar_l.is_some() || self.indent.is_some();
        let has_children = self.ln_spc_pts.is_some()
            || self.ln_spc_pct.is_some()
            || self.space_before
            || self.space_after;
        let mut ppr = String::new();
        if has_attrs || has_children {
            ppr.push_str("<a:pPr");
            if let Some(align) = &self.align {
                ppr.push_str(&format!(r#" algn="{align}""#));
            }
            if let Some(mar_l) = self.mar_l {
                ppr.push_str(&format!(r#" marL="{mar_l}""#));
            }
            if let Some(indent) = self.indent {
                ppr.push_str(&format!(r#" indent="{indent}""#));
            }
            if has_children {
                ppr.push('>');
                if let Some(pts) = self.ln_spc_pts {
                    ppr.push_str(&format!(r#"<a:lnSpc><a:spcPts val="{pts}"/></a:lnSpc>"#));
                }
                if let Some(pct) = self.ln_spc_pct {
                    ppr.push_str(&format!(r#"<a:lnSpc><a:spcPct val="{pct}"/></a:lnSpc>"#));
                }
                if self.space_before {
                    ppr.push_str(r#"<a:spcBef><a:spcPts val="0"/></a:spcBef>"#);
                }
                if self.space_after {
                    ppr.push_str(r#"<a:spcAft><a:spcPts val="0"/></a:spcAft>"#);
                }
                ppr.push_str("</a:pPr>");
            } else {
                ppr.push_str("/>");
            }
        }
        if ppr.is_empty() && self.content.is_empty() {
            "<a:p/>".to_string()
        } else {
            format!("<a:p>{ppr}{}</a:p>", self.content)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn textbox_xml(
    id: usize,
    ordinal: usize,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    word_wrap: bool,
    anchor: Option<&str>,
    paragraphs: &[Paragraph],
) -> String {
    let cx = inches_emu(w.max(0.02));
    let cy = inches_emu(h.max(0.02));
    let ox = inches_emu(x);
    let oy = inches_emu(y);
    let wrap = if word_wrap { "square" } else { "none" };
    let mut body = format!(r#"<a:bodyPr wrap="{wrap}" lIns="0" rIns="0" tIns="0" bIns="0""#);
    if let Some(anchor) = anchor {
        body.push_str(&format!(r#" anchor="{anchor}""#));
    }
    body.push_str(r#"><a:spAutoFit/></a:bodyPr>"#);
    let mut paras = String::new();
    for para in paragraphs {
        paras.push_str(&para.xml());
    }
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="TextBox {ordinal}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{ox}" y="{oy}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody>{body}<a:lstStyle/>{paras}</p:txBody></p:sp>"#
    )
}

#[derive(Clone, Debug)]
struct CellMerge {
    row_span: usize,
    grid_span: usize,
    h_merge: bool,
    v_merge: bool,
}

impl Default for CellMerge {
    fn default() -> Self {
        Self {
            row_span: 1,
            grid_span: 1,
            h_merge: false,
            v_merge: false,
        }
    }
}

impl CellMerge {
    fn is_merged(&self) -> bool {
        self.row_span > 1 || self.grid_span > 1 || self.h_merge || self.v_merge
    }
}

fn cell_tx_body_xml(
    rows: &[Vec<String>],
    r: usize,
    c: usize,
    cell_meta: Option<&TableCell>,
    table_model: Option<&Table>,
    scale: f64,
    font_pt: f64,
) -> String {
    let align = match cell_meta.and_then(|meta| align_code(&meta.align)) {
        Some(code) => Some(code),
        None => {
            if r > 0 && table_model.is_some_and(|table| !table.border_color.is_empty()) {
                Some("l")
            } else {
                None
            }
        }
    };
    let mut visual_lines: Vec<Vec<TextRun>> = match cell_meta {
        Some(meta) if !meta.runs.is_empty() => cell_visual_lines(meta),
        _ => Vec::new(),
    };
    let fallback_text = rows
        .get(r)
        .and_then(|row| row.get(c))
        .map(|text| sanitize_text(text))
        .unwrap_or_default();
    if visual_lines.is_empty() && !fallback_text.is_empty() {
        let size = cell_meta.map(|meta| meta.font_size).unwrap_or(font_pt);
        visual_lines = fallback_text
            .split('\n')
            .map(|part| {
                vec![TextRun {
                    text: part.to_string(),
                    font_size: size,
                    ..TextRun::default()
                }]
            })
            .collect();
    }
    let mut content = String::new();
    for (line_index, line_runs) in visual_lines.iter().enumerate() {
        if line_index > 0 {
            content.push_str("<a:br/>");
        }
        for item in line_runs {
            let text = sanitize_text(&item.text);
            if text.is_empty() {
                continue;
            }
            let mut item_size = item.font_size;
            if item_size == 0.0 {
                item_size = cell_meta.map(|meta| meta.font_size).unwrap_or(0.0);
            }
            if item_size == 0.0 {
                item_size = font_pt;
            }
            let meta_font_size = cell_meta.map(|meta| meta.font_size).unwrap_or(0.0);
            let style_bold = item.bold
                || cell_meta.is_some_and(|meta| meta.bold)
                || (r == 0 && meta_font_size == 0.0);
            let style_italic = item.italic || cell_meta.is_some_and(|meta| meta.italic);
            let font_name = if !item.font_name.is_empty() {
                item.font_name.clone()
            } else {
                cell_meta
                    .map(|meta| meta.font_name.clone())
                    .unwrap_or_default()
            };
            let color = if !item.color.is_empty() {
                item.color.clone()
            } else {
                cell_meta.map(|meta| meta.color.clone()).unwrap_or_default()
            };
            content.push_str(&run_xml(
                &text,
                (item_size * scale * 72.0).max(MIN_FONT_PT),
                style_bold,
                style_italic,
                item.underline,
                &font_name,
                &color,
            ));
        }
    }
    let para = Paragraph {
        align: align.map(str::to_string),
        ln_spc_pct: if visual_lines.len() > 1 {
            Some(95000)
        } else {
            None
        },
        space_before: true,
        space_after: true,
        content,
        ..Paragraph::default()
    };
    format!(
        r#"<a:txBody><a:bodyPr wrap="square"/><a:lstStyle/>{}</a:txBody>"#,
        para.xml()
    )
}

fn cell_tcpr_xml(
    cell_meta: Option<&TableCell>,
    has_meta: bool,
    page_has_background: bool,
    has_border_color: bool,
    border_hex: &str,
    border_w: i64,
) -> String {
    let mut attrs = format!(
        r#" marL="{CELL_MARGIN_SIDE}" marR="{CELL_MARGIN_SIDE}" marT="{CELL_MARGIN_TB}" marB="{CELL_MARGIN_TB}" anchor="ctr""#
    );
    let rotation = cell_meta.map(|meta| meta.rotation).unwrap_or(0.0);
    if (rotation - 90.0).abs() <= 5.0 {
        attrs.push_str(r#" vert="vert270""#);
    } else if (rotation - 270.0).abs() <= 5.0 {
        attrs.push_str(r#" vert="vert""#);
    }
    let mut children = String::new();
    if has_border_color {
        for side in ["lnL", "lnR", "lnT", "lnB"] {
            children.push_str(&format!(
                r#"<a:{side} w="{border_w}"><a:solidFill><a:srgbClr val="{border_hex}"/></a:solidFill><a:prstDash val="solid"/></a:{side}>"#
            ));
        }
    }
    let fill = cell_meta.map(|meta| meta.fill.as_str()).unwrap_or("");
    if !fill.is_empty() && rgb_hex(fill).is_some() {
        let rgb = rgb_hex(fill).expect("checked");
        children.push_str(&format!(
            r#"<a:solidFill><a:srgbClr val="{rgb}"/></a:solidFill>"#
        ));
    } else if page_has_background || has_meta {
        children.push_str("<a:noFill/>");
    }
    if children.is_empty() {
        format!("<a:tcPr{attrs}/>")
    } else {
        format!("<a:tcPr{attrs}>{children}</a:tcPr>")
    }
}

fn table_shape_xml(
    id: usize,
    ordinal: usize,
    rows: &[Vec<String>],
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    font_pt: f64,
    table_model: Option<&Table>,
    scale: f64,
    page_has_background: bool,
) -> Option<String> {
    let row_count = rows.len();
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    if row_count == 0 || col_count == 0 {
        return None;
    }
    let width = (w.min(SLIDE_W_IN - x - 0.05)).max(0.5);
    let row_h = (h / row_count as f64).max(0.12);
    let total_h = row_h * row_count as f64;
    let x_emu = inches_emu(x);
    let y_emu = inches_emu(y);
    let mut cx = inches_emu(width);
    let mut cy = inches_emu(total_h);

    let mut meta: Vec<Vec<Option<TableCell>>> =
        table_model.map(Table::cell_grid).unwrap_or_default();
    let has_meta = !meta.is_empty();
    if has_meta {
        meta = meta
            .into_iter()
            .map(|mut row| {
                row.truncate(col_count);
                row.resize(col_count, None);
                row
            })
            .collect();
        while meta.len() < row_count {
            meta.push(vec![None; col_count]);
        }
    }

    // python-pptx `new_tbl`: equal split with the last column/row absorbing remainder.
    let mut col_widths = Vec::with_capacity(col_count);
    let base_w = cx / col_count as i64;
    let mut remaining_w = cx;
    for c in 0..col_count {
        if c == col_count - 1 {
            col_widths.push(remaining_w);
        } else {
            col_widths.push(base_w);
            remaining_w -= base_w;
        }
    }
    let mut row_heights = Vec::with_capacity(row_count);
    let base_h = cy / row_count as i64;
    if row_count > 0 {
        let last = cy - (row_count as i64 - 1) * base_h;
        for _ in 0..row_count - 1 {
            row_heights.push(base_h);
        }
        row_heights.push(last);
    }
    if let Some(table) = table_model {
        if !table.col_edges.is_empty() && table.col_edges.len() == col_count + 1 {
            let total = (table.col_edges[col_count] - table.col_edges[0]).max(1.0);
            let width_emu = inches_emu(width);
            for c in 0..col_count {
                let fraction = (table.col_edges[c + 1] - table.col_edges[c]) / total;
                col_widths[c] = (width_emu as f64 * fraction) as i64;
            }
            // python-pptx recalculates graphicFrame ext from grid columns.
            cx = col_widths.iter().sum();
        }
        if !table.row_edges.is_empty() && table.row_edges.len() == row_count + 1 {
            let total = (table.row_edges[row_count] - table.row_edges[0]).max(1.0);
            let height_emu = cy;
            for r in 0..row_count {
                let fraction = (table.row_edges[r + 1] - table.row_edges[r]) / total;
                row_heights[r] = (height_emu as f64 * fraction) as i64;
            }
            // python-pptx recalculates graphicFrame ext from rows.
            cy = row_heights.iter().sum();
        }
    }

    let mut owner: Vec<Vec<(usize, usize)>> = (0..row_count)
        .map(|r| (0..col_count).map(|c| (r, c)).collect())
        .collect();
    let mut spans: Vec<(usize, usize, usize, usize)> = Vec::new();
    if has_meta {
        for r in 0..row_count {
            for c in 0..col_count {
                let Some(info) = meta[r][c].as_ref() else {
                    continue;
                };
                let rs = info.rowspan.max(1) as usize;
                let cs = info.colspan.max(1) as usize;
                if rs == 1 && cs == 1 {
                    continue;
                }
                let end_r = (row_count - 1).min(r + rs - 1);
                let end_c = (col_count - 1).min(c + cs - 1);
                spans.push((r, c, end_r, end_c));
                for rr in r..=end_r {
                    for cc in c..=end_c {
                        owner[rr][cc] = (r, c);
                    }
                }
            }
        }
    }
    let mut merges = vec![vec![CellMerge::default(); col_count]; row_count];
    for &(r, c, end_r, end_c) in &spans {
        if end_r == r && end_c == c {
            continue;
        }
        let mut contains_merged = false;
        for rr in r..=end_r {
            for cc in c..=end_c {
                if merges[rr][cc].is_merged() {
                    contains_merged = true;
                }
            }
        }
        if contains_merged {
            continue;
        }
        let span_rows = end_r - r + 1;
        let span_cols = end_c - c + 1;
        for rr in r..=end_r {
            for cc in c..=end_c {
                let cell = &mut merges[rr][cc];
                if rr == r && span_rows > 1 {
                    cell.row_span = span_rows;
                }
                if cc == c && span_cols > 1 {
                    cell.grid_span = span_cols;
                }
                if cc != c {
                    cell.h_merge = true;
                }
                if rr != r {
                    cell.v_merge = true;
                }
            }
        }
    }

    let has_explicit_borders = table_model.is_some_and(|table| !table.border_color.is_empty());
    let border_hex = if has_explicit_borders {
        table_model
            .map(|table| {
                table
                    .border_color
                    .trim()
                    .trim_start_matches('#')
                    .to_ascii_uppercase()
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let has_border_color =
        border_hex.len() == 6 && border_hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    let border_width = table_model
        .map(|table| {
            if table.border_width != 0.0 {
                table.border_width
            } else {
                0.5
            }
        })
        .unwrap_or(0.5);
    let border_emu = pt_emu((border_width * scale * 72.0).max(0.5));
    let border_w = border_emu.max(9525);
    let table_style = if has_explicit_borders {
        NO_STYLE_TABLE
    } else {
        DEFAULT_TABLE_STYLE
    };

    let mut xml = format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="Table {ordinal}"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="{x_emu}" y="{y_emu}"/><a:ext cx="{cx}" cy="{cy}"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr firstRow="0" bandRow="0"><a:tableStyleId>{table_style}</a:tableStyleId></a:tblPr><a:tblGrid>"#
    );
    for width in &col_widths {
        xml.push_str(&format!(r#"<a:gridCol w="{width}"/>"#));
    }
    xml.push_str("</a:tblGrid>");
    for r in 0..row_count {
        xml.push_str(&format!(r#"<a:tr h="{}">"#, row_heights[r]));
        for c in 0..col_count {
            let merge = &merges[r][c];
            let mut tc_attrs = String::new();
            if merge.row_span > 1 {
                tc_attrs.push_str(&format!(r#" rowSpan="{}""#, merge.row_span));
            }
            if merge.grid_span > 1 {
                tc_attrs.push_str(&format!(r#" gridSpan="{}""#, merge.grid_span));
            }
            if merge.h_merge {
                tc_attrs.push_str(r#" hMerge="1""#);
            }
            if merge.v_merge {
                tc_attrs.push_str(r#" vMerge="1""#);
            }
            let is_spanned = has_meta && owner[r][c] != (r, c);
            if is_spanned {
                xml.push_str(&format!(
                    r#"<a:tc{tc_attrs}><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody><a:tcPr/></a:tc>"#
                ));
            } else {
                let cell_meta = if has_meta {
                    meta.get(r)
                        .and_then(|row| row.get(c))
                        .and_then(|x| x.as_ref())
                } else {
                    None
                };
                let tx = cell_tx_body_xml(rows, r, c, cell_meta, table_model, scale, font_pt);
                let tcpr = cell_tcpr_xml(
                    cell_meta,
                    has_meta,
                    page_has_background,
                    has_border_color,
                    &border_hex,
                    border_w,
                );
                xml.push_str(&format!("<a:tc{tc_attrs}>{tx}{tcpr}</a:tc>"));
            }
        }
        xml.push_str("</a:tr>");
    }
    xml.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
    Some(xml)
}

struct SlideState {
    shapes: Vec<String>,
    images: Vec<(String, String)>,
}

impl SlideState {
    fn new() -> Self {
        Self {
            shapes: Vec::new(),
            images: Vec::new(),
        }
    }

    fn ordinal(&self) -> usize {
        self.shapes.len() + 1
    }

    fn shape_id(&self) -> usize {
        self.shapes.len() + 2
    }
}

struct MediaPart {
    name: String,
    ext: String,
    data: Vec<u8>,
}

struct PptxBuilder {
    slides: Vec<SlideState>,
    media: Vec<MediaPart>,
    media_exts: BTreeSet<String>,
}

impl PptxBuilder {
    fn new() -> Self {
        Self {
            slides: Vec::new(),
            media: Vec::new(),
            media_exts: BTreeSet::new(),
        }
    }

    fn add_slide(&mut self) -> usize {
        self.slides.push(SlideState::new());
        self.slides.len() - 1
    }

    fn add_textbox(
        &mut self,
        slide_idx: usize,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        word_wrap: bool,
        anchor: Option<&str>,
        paragraphs: &[Paragraph],
    ) {
        let slide = &mut self.slides[slide_idx];
        let ordinal = slide.ordinal();
        let id = slide.shape_id();
        let xml = textbox_xml(id, ordinal, x, y, w, h, word_wrap, anchor, paragraphs);
        slide.shapes.push(xml);
    }

    fn add_picture(
        &mut self,
        slide_idx: usize,
        image: &ImageAsset,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    ) {
        if image.data.is_empty() {
            return;
        }
        let ext = detect_image_ext(&image.data, &image.ext);
        let media_index = if let Some(index) = self
            .media
            .iter()
            .position(|part| part.ext == ext && part.data == image.data)
        {
            index
        } else {
            let name = format!("image{}.{}", self.media.len() + 1, ext);
            self.media.push(MediaPart {
                name,
                ext: ext.clone(),
                data: image.data.clone(),
            });
            self.media_exts.insert(ext.clone());
            self.media.len() - 1
        };
        let media_name = self.media[media_index].name.clone();
        let slide = &mut self.slides[slide_idx];
        let ordinal = slide.ordinal();
        let id = slide.shape_id();
        let rel_id = format!("rId{}", slide.images.len() + 2);
        let cx = inches_emu(w.max(0.1));
        let cy = inches_emu(h.max(0.1));
        let ox = inches_emu(x);
        let oy = inches_emu(y);
        let xml = format!(
            r#"<p:pic><p:nvPicPr><p:cNvPr id="{id}" name="Picture {ordinal}" descr="image.{ext}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{ox}" y="{oy}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#
        );
        slide.images.push((rel_id, media_name));
        slide.shapes.push(xml);
    }

    fn add_table(
        &mut self,
        slide_idx: usize,
        rows: &[Vec<String>],
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        font_pt: f64,
        table_model: Option<&Table>,
        scale: f64,
        page_has_background: bool,
    ) {
        let slide = &mut self.slides[slide_idx];
        let ordinal = slide.ordinal();
        let id = slide.shape_id();
        if let Some(xml) = table_shape_xml(
            id,
            ordinal,
            rows,
            x,
            y,
            w,
            h,
            font_pt,
            table_model,
            scale,
            page_has_background,
        ) {
            slide.shapes.push(xml);
        }
    }

    fn build_package(&self) -> Result<Vec<u8>, String> {
        let mut content_types = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
        );
        for ext in &self.media_exts {
            let mime = match ext.as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                "bmp" => "image/bmp",
                "tiff" | "tif" => "image/tiff",
                "wmf" => "image/x-wmf",
                "emf" => "image/x-emf",
                "svg" => "image/svg+xml",
                _ => "application/octet-stream",
            };
            content_types.push_str(&format!(
                r#"<Default Extension="{ext}" ContentType="{mime}"/>"#
            ));
        }
        for (part, kind) in [
            ("/docProps/app.xml", "application/vnd.openxmlformats-officedocument.extended-properties+xml"),
            ("/docProps/core.xml", "application/vnd.openxmlformats-package.core-properties+xml"),
            ("/ppt/presProps.xml", "application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"),
            ("/ppt/presentation.xml", "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"),
            ("/ppt/slideMasters/slideMaster1.xml", "application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"),
            ("/ppt/tableStyles.xml", "application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"),
            ("/ppt/theme/theme1.xml", "application/vnd.openxmlformats-officedocument.theme+xml"),
            ("/ppt/viewProps.xml", "application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"),
        ] {
            content_types.push_str(&format!(
                r#"<Override PartName="{part}" ContentType="{kind}"/>"#
            ));
        }
        for index in 1..=11 {
            content_types.push_str(&format!(
                r#"<Override PartName="/ppt/slideLayouts/slideLayout{index}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>"#
            ));
        }
        for index in 1..=self.slides.len() {
            content_types.push_str(&format!(
                r#"<Override PartName="/ppt/slides/slide{index}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
            ));
        }
        content_types.push_str("</Types>");

        let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#;

        let mut presentation = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" saveSubsetFonts="1" autoCompressPictures="0"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>"#,
        );
        for index in 0..self.slides.len() {
            presentation.push_str(&format!(
                r#"<p:sldId id="{}" r:id="rId{}"/>"#,
                256 + index,
                6 + index
            ));
        }
        presentation.push_str(&format!(
            r#"</p:sldIdLst><p:sldSz cx="{}" cy="{}" type="screen4x3"/><p:notesSz cx="6858000" cy="9144000"/>{DEFAULT_TEXT_STYLE}</p:presentation>"#,
            inches_emu(SLIDE_W_IN),
            inches_emu(SLIDE_H_IN)
        ));

        let mut presentation_rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps" Target="presProps.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps" Target="viewProps.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/><Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles" Target="tableStyles.xml"/>"#,
        );
        for index in 1..=self.slides.len() {
            presentation_rels.push_str(&format!(
                r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{index}.xml"/>"#,
                5 + index
            ));
        }
        presentation_rels.push_str("</Relationships>");

        let layout_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#;

        let app_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>PdfToAll</Application></Properties>"#;
        let core_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><dc:creator>PdfToAll</dc:creator><cp:lastModifiedBy>PdfToAll</cp:lastModifiedBy><cp:revision>1</cp:revision></cp:coreProperties>"#;

        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut write_file = |name: &str, bytes: &[u8]| -> Result<(), String> {
            writer
                .start_file(name, options)
                .map_err(|err| format!("zip start {name}: {err}"))?;
            writer
                .write_all(bytes)
                .map_err(|err| format!("zip write {name}: {err}"))
        };
        write_file("[Content_Types].xml", content_types.as_bytes())?;
        write_file("_rels/.rels", root_rels.as_bytes())?;
        write_file("docProps/app.xml", app_xml.as_bytes())?;
        write_file("docProps/core.xml", core_xml.as_bytes())?;
        write_file("ppt/presentation.xml", presentation.as_bytes())?;
        write_file(
            "ppt/_rels/presentation.xml.rels",
            presentation_rels.as_bytes(),
        )?;
        write_file("ppt/presProps.xml", PRES_PROPS_XML.as_bytes())?;
        write_file("ppt/viewProps.xml", VIEW_PROPS_XML.as_bytes())?;
        write_file("ppt/tableStyles.xml", TABLE_STYLES_XML.as_bytes())?;
        write_file("ppt/theme/theme1.xml", THEME_XML.as_bytes())?;
        write_file("ppt/slideMasters/slideMaster1.xml", MASTER_XML.as_bytes())?;
        write_file(
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            MASTER_RELS_XML.as_bytes(),
        )?;
        for (index, layout) in LAYOUT_XML.iter().enumerate() {
            write_file(
                &format!("ppt/slideLayouts/slideLayout{}.xml", index + 1),
                layout.as_bytes(),
            )?;
            write_file(
                &format!("ppt/slideLayouts/_rels/slideLayout{}.xml.rels", index + 1),
                layout_rels.as_bytes(),
            )?;
        }
        for (index, slide) in self.slides.iter().enumerate() {
            let mut shapes = String::new();
            for shape in &slide.shapes {
                shapes.push_str(shape);
            }
            let slide_xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
            );
            write_file(
                &format!("ppt/slides/slide{}.xml", index + 1),
                slide_xml.as_bytes(),
            )?;
            let mut rels = String::from(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout7.xml"/>"#,
            );
            for (rel_id, media_name) in &slide.images {
                rels.push_str(&format!(
                    r#"<Relationship Id="{rel_id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/{media_name}"/>"#
                ));
            }
            rels.push_str("</Relationships>");
            write_file(
                &format!("ppt/slides/_rels/slide{}.xml.rels", index + 1),
                rels.as_bytes(),
            )?;
        }
        for media in &self.media {
            write_file(&format!("ppt/media/{}", media.name), &media.data)?;
        }
        let cursor = writer
            .finish()
            .map_err(|err| format!("zip finish: {err}"))?;
        Ok(cursor.into_inner())
    }
}

fn detect_image_ext(data: &[u8], fallback: &str) -> String {
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return "png".to_string();
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "jpg".to_string();
    }
    if data.starts_with(b"GIF8") {
        return "gif".to_string();
    }
    if data.starts_with(b"BM") {
        return "bmp".to_string();
    }
    if data.starts_with(&[b'I', b'I', 0x2A, 0x00]) || data.starts_with(&[b'M', b'M', 0x00, 0x2A]) {
        return "tiff".to_string();
    }
    let ext = fallback.trim().trim_start_matches('.').to_ascii_lowercase();
    match ext.as_str() {
        "" => "png".to_string(),
        "jpeg" => "jpg".to_string(),
        other => other.to_string(),
    }
}

fn add_block_text(
    builder: &mut PptxBuilder,
    slide_idx: usize,
    block: &Block,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
    fallback_pt: f64,
) {
    let lines: Vec<&TextLine> = block
        .lines
        .iter()
        .filter(|line| !sanitize_text(&line.text).trim().is_empty())
        .collect();
    if !lines.is_empty() {
        if lines.len() == 1 {
            let line = lines[0];
            let lx0 = line.bbox[0];
            let ltop = line.bbox[1];
            let lx1 = line.bbox[2];
            let lbottom = line.bbox[3];
            let line_x = x + (lx0 - block.bbox[0]) * scale;
            let line_y = y + (ltop - block.bbox[1]) * scale;
            let line_w = ((lx1 - lx0) * scale).max(0.05);
            let line_h = ((lbottom - ltop) * scale).max(0.04);
            let specs = line_specs_with_marker(line, block, true);
            let para = Paragraph {
                content: line_runs_xml(line, block, &specs, scale, fallback_pt),
                ..Paragraph::default()
            };
            builder.add_textbox(
                slide_idx,
                line_x,
                line_y,
                line_w + 0.12,
                line_h + 0.03,
                false,
                None,
                &[para],
            );
            return;
        }
        let toc = toc_leader_regex().is_match(&sanitize_text(&block.text));
        let mut pitches: Vec<f64> = Vec::new();
        for i in 1..lines.len() {
            let cur = lines[i].bbox[1];
            let prev = lines[i - 1].bbox[1];
            if cur > prev {
                pitches.push(cur - prev);
            }
        }
        let pitch_pt = if pitches.is_empty() {
            0.0
        } else {
            median(&pitches) * scale * 72.0
        };
        let continuation: Vec<f64> = lines[1..].iter().map(|line| line.bbox[0]).collect();
        let mut base_x = median(&continuation);
        let uniform_continuation = !toc
            && continuation
                .iter()
                .all(|value| (value - base_x).abs() <= 0.75);
        if toc {
            base_x = lines[0].bbox[0];
        }
        let mut align = if block.align == "center" || block.align == "right" {
            block.align.as_str()
        } else {
            "left"
        };
        if (block.kind == "paragraph" || block.kind == "bullet") && block.align == "justify" && !toc
        {
            align = "justify";
        }
        let align_code = align_code(align).unwrap_or("l");
        let ln_spc_pts = if pitch_pt > 0.0 {
            Some(centipoints(py_round(pitch_pt, 2)))
        } else {
            None
        };
        let mut paragraphs: Vec<Paragraph> = Vec::new();
        if uniform_continuation {
            let mut para = Paragraph {
                align: Some(align_code.to_string()),
                ln_spc_pts,
                space_before: true,
                space_after: true,
                ..Paragraph::default()
            };
            if align == "left" || align == "justify" {
                set_paragraph_indent(
                    &mut para,
                    (base_x - block.bbox[0]) * scale * 72.0,
                    (lines[0].bbox[0] - base_x) * scale * 72.0,
                );
            }
            for (index, line) in lines.iter().enumerate() {
                if index > 0 {
                    para.content.push_str("<a:br/>");
                }
                let specs = line_specs_with_marker(line, block, index == 0);
                para.content
                    .push_str(&line_runs_xml(line, block, &specs, scale, fallback_pt));
            }
            paragraphs.push(para);
        } else {
            for (index, line) in lines.iter().enumerate() {
                let mut para = Paragraph {
                    align: Some(align_code.to_string()),
                    ln_spc_pts,
                    space_before: true,
                    space_after: true,
                    ..Paragraph::default()
                };
                if align == "left" || align == "justify" {
                    let left_pt = (line.bbox[0] - block.bbox[0]) * scale * 72.0;
                    if left_pt.abs() > 0.25 {
                        para.mar_l = Some(pt_emu(left_pt));
                    }
                }
                let specs = line_specs_with_marker(line, block, index == 0);
                para.content
                    .push_str(&line_runs_xml(line, block, &specs, scale, fallback_pt));
                paragraphs.push(para);
            }
        }
        builder.add_textbox(
            slide_idx,
            x,
            y,
            (w + 0.02).max(0.2),
            h.max(0.1),
            false,
            None,
            &paragraphs,
        );
        return;
    }

    let mut text = sanitize_text(&block.text);
    if block.kind == "bullet" {
        let prefix = if block.marker.is_empty() {
            "•"
        } else {
            block.marker.as_str()
        };
        if !text.is_empty() && !text.starts_with(prefix) {
            text = format!("{prefix} {text}").trim().to_string();
        } else if text.is_empty() {
            text = prefix.to_string();
        }
    }
    if text.is_empty() {
        return;
    }
    let size_pt = if (5.0..=72.0).contains(&block.font_size) {
        block.font_size
    } else {
        estimate_font_size(
            &text,
            (block.bbox[2] - block.bbox[0]).max(8.0),
            (block.bbox[3] - block.bbox[1]).max(6.0),
            fallback_pt,
        )
    };
    let mut para = Paragraph::default();
    if let Some(code) = align_code(&block.align) {
        para.align = Some(code.to_string());
    }
    para.content = run_xml(
        &text,
        (size_pt * scale * 72.0).max(MIN_FONT_PT),
        block.bold || block.kind == "heading",
        block.italic,
        false,
        &block.font_name,
        &block.color,
    );
    builder.add_textbox(
        slide_idx,
        x,
        y,
        w.max(0.2),
        h.max(0.1),
        true,
        Some("t"),
        &[para],
    );
}

fn set_paragraph_indent(para: &mut Paragraph, left_pt: f64, indent_pt: f64) {
    if left_pt.abs() > 0.25 {
        para.mar_l = Some(pt_emu(left_pt));
    }
    if indent_pt.abs() > 0.25 {
        para.indent = Some(pt_emu(indent_pt));
    }
}

fn table_chunks(rows: &[Vec<String>]) -> Vec<Vec<Vec<String>>> {
    if rows.len() <= MAX_TABLE_ROWS {
        return vec![rows.to_vec()];
    }
    let header = rows[0].clone();
    let body = &rows[1..];
    let per_slide = MAX_TABLE_ROWS - 1;
    body.chunks(per_slide)
        .map(|chunk| {
            let mut out = Vec::with_capacity(chunk.len() + 1);
            out.push(header.clone());
            out.extend(chunk.iter().cloned());
            out
        })
        .collect()
}

/// Render a Document to PPTX bytes.
pub fn render_pptx_bytes(doc: &Document, title_slides: bool) -> Result<Vec<u8>, String> {
    let mut builder = PptxBuilder::new();
    if title_slides && !doc.title.is_empty() {
        let cover = builder.add_slide();
        let para1 = Paragraph {
            align: Some("ctr".to_string()),
            content: run_xml(&doc.title, 36.0, true, false, false, "Arial", "#1F2937"),
            ..Paragraph::default()
        };
        builder.add_textbox(
            cover,
            0.9,
            2.2,
            SLIDE_W_IN - 1.8,
            1.8,
            true,
            Some("ctr"),
            &[para1],
        );
        let subtitle = format!("Converted from PDF · {} pages", doc.pages.len());
        let para2 = Paragraph {
            align: Some("ctr".to_string()),
            content: run_xml(&subtitle, 16.0, false, false, false, "Arial", "#64748B"),
            ..Paragraph::default()
        };
        builder.add_textbox(
            cover,
            0.9,
            4.35,
            SLIDE_W_IN - 1.8,
            0.8,
            true,
            Some("ctr"),
            &[para2],
        );
    }

    for page in &doc.pages {
        let slide_idx = builder.add_slide();
        let (scale, offset_x, offset_y) = layout(page);
        let has_bg = page
            .background
            .as_ref()
            .is_some_and(|background| !background.data.is_empty());
        if has_bg {
            let background = page.background.as_ref().expect("checked");
            builder.add_picture(
                slide_idx,
                background,
                offset_x,
                offset_y,
                page.width * scale,
                page.height * scale,
            );
        }
        for block in page.blocks.iter().chain(page.furniture.iter()) {
            let bbox = block.bbox;
            let x = offset_x + bbox[0] * scale;
            let y = offset_y + bbox[1] * scale;
            let w = ((bbox[2] - bbox[0]) * scale).max(0.2);
            let h = ((bbox[3] - bbox[1]) * scale).max(0.1);
            if block.kind == "table"
                && block
                    .table
                    .as_ref()
                    .is_some_and(|table| !table.rows.is_empty())
            {
                let table = block.table.as_ref().expect("checked");
                let rows = table.normalized();
                let chunks = table_chunks(&rows);
                for (index, chunk) in chunks.iter().enumerate() {
                    let target = if index == 0 {
                        slide_idx
                    } else {
                        builder.add_slide()
                    };
                    let chunk_y = if index == 0 { y } else { 0.35 };
                    builder.add_table(
                        target,
                        chunk,
                        x,
                        chunk_y,
                        w,
                        h,
                        DEFAULT_FONT_PT,
                        if index == 0 { Some(table) } else { None },
                        scale,
                        has_bg,
                    );
                }
            } else if block.kind == "image" {
                if let Some(image) = block.image.as_ref() {
                    builder.add_picture(slide_idx, image, x, y, w, h);
                }
            } else if !block.text.is_empty() || !block.lines.is_empty() {
                add_block_text(
                    &mut builder,
                    slide_idx,
                    block,
                    x,
                    y,
                    w,
                    h,
                    scale,
                    DEFAULT_FONT_PT,
                );
            }
        }
    }
    builder.build_package()
}

/// Render a Document to a PPTX file (title slide enabled, like Python's default).
pub fn render_pptx(doc: &Document, out_path: &str, title_slides: bool) -> Result<(), String> {
    let bytes = render_pptx_bytes(doc, title_slides)?;
    std::fs::write(out_path, bytes).map_err(|err| format!("cannot write {out_path}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn py_round_matches_python_half_even() {
        assert_eq!(py_round(12.25, 1), 12.2);
        assert_eq!(py_round(12.35, 1), 12.3);
        assert_eq!(py_round(12.83, 2), 12.83);
        assert_eq!(py_round(13.5, 1), 13.5);
    }

    #[test]
    fn estimate_font_size_matches_python_samples() {
        assert_eq!(estimate_font_size("Hello world", 200.0, 12.0, 10.0), 13.5);
        assert_eq!(
            estimate_font_size(
                "A paragraph of OCR text that wraps across several lines in a box",
                150.0,
                60.0,
                10.0
            ),
            13.8
        );
        assert_eq!(estimate_font_size("Short", 8.0, 6.0, 10.0), 5.0);
        assert_eq!(estimate_font_size(&"x".repeat(80), 100.0, 30.0, 10.0), 7.8);
    }

    #[test]
    fn layout_centres_uniform_page() {
        let page = Page {
            width: 595.0,
            height: 842.0,
            ..Default::default()
        };
        let (scale, offset_x, offset_y) = layout(&page);
        assert!((scale - 7.5 / 842.0).abs() < 1e-15);
        assert!((offset_x - (SLIDE_W_IN - 595.0 * scale) / 2.0).abs() < 1e-15);
        assert!(offset_y.abs() < 1e-12);
    }
}
