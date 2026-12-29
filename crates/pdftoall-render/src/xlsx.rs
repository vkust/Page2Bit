//! XLSX renderer ported from `src/pdftoall/render/xlsx.py` (direct OOXML).
#![allow(clippy::needless_range_loop)]

use std::collections::BTreeMap;
use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::flow::prepare_flow_blocks;
use crate::model::{
    cell_visual_lines, sanitize_text, Block, Document, Table, TableCell, TextLine, TextRun,
};

const DOC_GRID_COLS: i64 = 40;
const PX_PER_PT: f64 = 96.0 / 72.0;
const DECIMAL_FORMAT: &str = "#,##0.##";

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn fmt_num(value: f64) -> String {
    if value.is_finite() && (value - value.round()).abs() < 1e-9 {
        format!("{}", value.round() as i64)
    } else {
        let mut text = format!("{value:.10}");
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
        text
    }
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn hex6(color: &str, fallback: &str) -> String {
    let mut value = color.trim().trim_start_matches('#').to_uppercase();
    if value.len() == 3 {
        value = value.chars().flat_map(|ch| [ch, ch]).collect();
    }
    if value.len() == 6 && value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        value
    } else {
        fallback.to_string()
    }
}

fn argb_hex6(color: &str, fallback: &str) -> String {
    let value = hex6(color, fallback);
    if value.is_empty() {
        String::new()
    } else {
        format!("00{value}")
    }
}

fn col_letter(col: u32) -> String {
    let mut n = col.max(1);
    let mut chars = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        chars.push((b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    chars.into_iter().rev().collect()
}

fn cell_ref(row: u32, col: u32) -> String {
    format!("{}{row}", col_letter(col))
}

fn safe_title(name: &str) -> String {
    let mut cleaned = String::new();
    for ch in name.trim().chars() {
        if matches!(ch, '[' | ']' | ':' | '*' | '?' | '/' | '\\') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim().to_string();
    let base = if trimmed.is_empty() {
        "Sheet".to_string()
    } else {
        trimmed
    };
    base.chars().take(31).collect()
}

fn pt_to_column_width(points: f64) -> f64 {
    round2((points / 5.4).max(0.7))
}

fn is_thousands_groups(parts: &[String]) -> bool {
    if parts.len() < 2
        || !parts
            .iter()
            .all(|p| p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty())
    {
        return false;
    }
    if parts[0].is_empty() || parts[0].len() > 3 || parts[0] == "0" {
        return false;
    }
    parts[1..].iter().all(|p| p.len() == 3)
}

fn number_regex() -> &'static regex::Regex {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[+-]?(?:\d[\d.,]*|[.,]\d+)$").expect("number regex")
    });
    &RE
}

fn spaces_regex() -> &'static regex::Regex {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[\s\u{a0}\u{2009}\u{202f}]+").expect("spaces regex")
    });
    &RE
}

/// Parse a table cell number in English or continental notation; returns
/// either a numeric value with optional format, or the original string.
enum ParsedNumber {
    Number(f64, Option<String>),
    Text(String),
}

fn parse_number(raw: &str) -> ParsedNumber {
    let value = sanitize_text(raw);
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 32 {
        return ParsedNumber::Text(value);
    }
    let mut token = spaces_regex().replace_all(trimmed, "").to_string();
    let percent = token.ends_with('%');
    if percent {
        token.pop();
    }
    if token.is_empty() || !number_regex().is_match(&token) {
        return ParsedNumber::Text(value);
    }
    let mut sign = "";
    if token.starts_with('+') || token.starts_with('-') {
        sign = if token.starts_with('-') { "-" } else { "" };
        token = token[1..].to_string();
    }
    if token.is_empty() {
        return ParsedNumber::Text(value);
    }
    let has_comma = token.contains(',');
    let has_dot = token.contains('.');
    let number: String;
    let decimals: usize;
    if has_comma && has_dot {
        let last_comma = token.rfind(',').unwrap_or(0);
        let last_dot = token.rfind('.').unwrap_or(0);
        if last_comma > last_dot {
            let index = last_comma;
            let int_part = &token[..index];
            let frac = &token[index + 1..];
            let groups: Vec<String> = int_part.split('.').map(str::to_string).collect();
            if !is_thousands_groups(&groups) {
                return ParsedNumber::Text(value);
            }
            number = format!("{}.{}", groups.concat(), frac);
            decimals = frac.chars().count();
        } else {
            let index = last_dot;
            let int_part = &token[..index];
            let frac = &token[index + 1..];
            let groups: Vec<String> = int_part.split(',').map(str::to_string).collect();
            if !is_thousands_groups(&groups) {
                return ParsedNumber::Text(value);
            }
            number = format!("{}.{}", groups.concat(), frac);
            decimals = frac.chars().count();
        }
    } else if has_comma {
        let parts: Vec<String> = token.split(',').map(str::to_string).collect();
        if is_thousands_groups(&parts) {
            number = parts.concat();
            decimals = 0;
        } else if parts.len() == 2 {
            number = format!("{}.{}", parts[0], parts[1]);
            decimals = parts[1].chars().count();
        } else {
            return ParsedNumber::Text(value);
        }
    } else if has_dot {
        let parts: Vec<String> = token.split('.').map(str::to_string).collect();
        if parts.len() == 2 {
            number = token.clone();
            decimals = parts[1].chars().count();
        } else if is_thousands_groups(&parts) {
            number = parts.concat();
            decimals = 0;
        } else {
            return ParsedNumber::Text(value);
        }
    } else {
        number = token.clone();
        decimals = 0;
    }
    let parsed: f64 = match format!("{sign}{number}").parse() {
        Ok(v) => v,
        Err(_) => return ParsedNumber::Text(value),
    };
    if percent {
        let digits = if decimals > 0 {
            format!(".{}", "0".repeat(decimals))
        } else {
            String::new()
        };
        ParsedNumber::Number(parsed / 100.0, Some(format!("0{digits}%")))
    } else {
        ParsedNumber::Number(parsed, Some(DECIMAL_FORMAT.to_string()))
    }
}

fn native_number_format(raw: &str, parsed_format: Option<&str>) -> Option<String> {
    let fmt = parsed_format?;
    if fmt != DECIMAL_FORMAT {
        return Some(fmt.to_string());
    }
    let text = raw.trim();
    if text.is_empty() {
        return Some(fmt.to_string());
    }
    if text.contains([',', ' ', '\u{a0}', '\u{2009}', '\u{202f}']) || text.matches('.').count() > 1
    {
        return Some(fmt.to_string());
    }
    if let Some((_, frac)) = text.rsplit_once('.') {
        let decimals = frac.chars().count();
        return Some(if decimals == 0 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(decimals))
        });
    }
    Some("0".to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FontSpec {
    name: String,
    size_centi: i32,
    bold: bool,
    italic: bool,
    color: Option<String>,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            name: "Calibri".to_string(),
            size_centi: 1100,
            bold: false,
            italic: false,
            color: None,
        }
    }
}

fn font_spec(name: &str, size: f64, bold: bool, italic: bool, color: Option<String>) -> FontSpec {
    FontSpec {
        name: if name.is_empty() {
            "Calibri".to_string()
        } else {
            name.to_string()
        },
        size_centi: (size * 100.0).round() as i32,
        bold,
        italic,
        color,
    }
}

fn header_font() -> FontSpec {
    FontSpec {
        name: String::new(),
        size_centi: 0,
        bold: true,
        italic: false,
        color: Some("00FFFFFF".to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BorderSpec {
    color: String,
    medium: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AlignSpec {
    horizontal: Option<String>,
    vertical: Option<String>,
    wrap: bool,
    rotation: Option<i32>,
}

impl AlignSpec {
    fn is_empty(&self) -> bool {
        self.horizontal.is_none()
            && self.vertical.is_none()
            && !self.wrap
            && self.rotation.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CellStyle {
    font: Option<FontSpec>,
    fill: Option<String>,
    border: Option<BorderSpec>,
    align: Option<AlignSpec>,
    num_fmt: Option<String>,
}

#[derive(Clone, Debug)]
enum CellValue {
    Text(String),
    Rich(Vec<RichRun>),
    Number(f64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RichRun {
    font: String,
    size_centi: i32,
    bold: bool,
    italic: bool,
    color: String,
    text: String,
}

#[derive(Clone, Debug)]
struct CellData {
    value: Option<CellValue>,
    style: CellStyle,
}

#[derive(Clone, Debug)]
struct SheetImage {
    col: u32,
    row: u32,
    width_px: u32,
    height_px: u32,
    data: Vec<u8>,
    ext: String,
}

#[derive(Clone, Debug)]
struct DocRow {
    items: Vec<(Block, TextLine, String)>,
    top: f64,
    bottom: f64,
    height: f64,
    center: f64,
}

#[derive(Clone, Debug)]
struct Sheet {
    name: String,
    rows: BTreeMap<u32, BTreeMap<u32, CellData>>,
    col_widths: BTreeMap<u32, f64>,
    row_heights: BTreeMap<u32, f64>,
    merges: Vec<(u32, u32, u32, u32)>,
    row_breaks: Vec<u32>,
    freeze_header: bool,
    show_grid_lines: bool,
    orientation: Option<String>,
    paper_size: Option<u32>,
    fit_to_page: bool,
    fit_to_width: Option<u32>,
    fit_to_height: Option<u32>,
    margins: Option<(f64, f64, f64, f64, f64, f64)>,
    horizontal_centered: bool,
    print_area: Option<String>,
    images: Vec<SheetImage>,
}

impl Sheet {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            rows: BTreeMap::new(),
            col_widths: BTreeMap::new(),
            row_heights: BTreeMap::new(),
            merges: Vec::new(),
            row_breaks: Vec::new(),
            freeze_header: false,
            show_grid_lines: true,
            orientation: None,
            paper_size: None,
            fit_to_page: false,
            fit_to_width: None,
            fit_to_height: None,
            margins: None,
            horizontal_centered: false,
            print_area: None,
            images: Vec::new(),
        }
    }

    fn cell_mut(&mut self, row: u32, col: u32) -> &mut CellData {
        self.rows
            .entry(row)
            .or_default()
            .entry(col)
            .or_insert_with(|| CellData {
                value: None,
                style: CellStyle::default(),
            })
    }

    fn set_text(&mut self, row: u32, col: u32, text: &str) {
        self.cell_mut(row, col).value = Some(CellValue::Text(text.to_string()));
    }

    fn set_rich(&mut self, row: u32, col: u32, runs: Vec<RichRun>) {
        self.cell_mut(row, col).value = Some(CellValue::Rich(runs));
    }

    fn set_number(&mut self, row: u32, col: u32, value: f64) {
        self.cell_mut(row, col).value = Some(CellValue::Number(value));
    }

    fn set_style(&mut self, row: u32, col: u32, update: impl FnOnce(&mut CellStyle)) {
        update(&mut self.cell_mut(row, col).style);
    }

    fn merge(&mut self, r0: u32, c0: u32, r1: u32, c1: u32) {
        if r0 == r1 && c0 == c1 {
            return;
        }
        let range = (r0, c0, r1, c1);
        if !self.merges.contains(&range) {
            self.merges.push(range);
        }
    }

    fn set_row_height(&mut self, row: u32, height: f64) {
        self.row_heights.insert(row, round2(height));
    }
}

struct StyleTable {
    fonts: Vec<FontSpec>,
    fills: Vec<Option<String>>, // None = no fill, Some("gray125") = gray, Some(color) = solid
    borders: Vec<Option<BorderSpec>>,
    xfs: Vec<CellStyle>,
}

impl StyleTable {
    fn new() -> Self {
        Self {
            fonts: vec![FontSpec::default()],
            fills: vec![None, Some("gray125".to_string())],
            borders: vec![None],
            xfs: vec![CellStyle::default()],
        }
    }

    fn xf_id(&mut self, style: &CellStyle) -> usize {
        if let Some(idx) = self.xfs.iter().position(|s| s == style) {
            idx
        } else {
            self.xfs.push(style.clone());
            self.xfs.len() - 1
        }
    }

    fn styles_xml(&mut self) -> String {
        for style in &self.xfs {
            if let Some(font) = &style.font {
                if !self.fonts.contains(font) {
                    self.fonts.push(font.clone());
                }
            }
            if let Some(fill) = &style.fill {
                let target = Some(fill.clone());
                if !self.fills.contains(&target) {
                    self.fills.push(target);
                }
            }
            if let Some(border) = &style.border {
                let target = Some(border.clone());
                if !self.borders.contains(&target) {
                    self.borders.push(target);
                }
            }
        }
        let mut num_fmts: Vec<(u32, String)> = Vec::new();
        let mut xfs_xml = String::new();
        for style in &self.xfs {
            let font_id = style
                .font
                .as_ref()
                .and_then(|f| self.fonts.iter().position(|x| x == f))
                .unwrap_or(0);
            let fill_id = self
                .fills
                .iter()
                .position(|f| *f == style.fill)
                .unwrap_or(0);
            let border_id = style
                .border
                .as_ref()
                .and_then(|b| self.borders.iter().position(|x| x.as_ref() == Some(b)))
                .unwrap_or(0);
            let num_fmt_id = if let Some(code) = &style.num_fmt {
                if let Some((id, _)) = num_fmts.iter().find(|(_, c)| c == code) {
                    *id
                } else {
                    let id = 164 + num_fmts.len() as u32;
                    num_fmts.push((id, code.clone()));
                    id
                }
            } else {
                0
            };
            let mut attrs = format!(
                r#" numFmtId="{num_fmt_id}" fontId="{font_id}" fillId="{fill_id}" borderId="{border_id}" xfId="0""#
            );
            if style.num_fmt.is_some() {
                attrs.push_str(r#" applyNumberFormat="1""#);
            }
            if style.font.is_some() {
                attrs.push_str(r#" applyFont="1""#);
            }
            if style.fill.is_some() {
                attrs.push_str(r#" applyFill="1""#);
            }
            if style.border.is_some() {
                attrs.push_str(r#" applyBorder="1""#);
            }
            if let Some(align) = &style.align {
                if !align.is_empty() {
                    attrs.push_str(r#" applyAlignment="1""#);
                    let mut align_attrs = String::new();
                    if let Some(h) = &align.horizontal {
                        align_attrs.push_str(&format!(r#" horizontal="{h}""#));
                    }
                    if let Some(v) = &align.vertical {
                        align_attrs.push_str(&format!(r#" vertical="{v}""#));
                    }
                    if align.wrap {
                        align_attrs.push_str(r#" wrapText="1""#);
                    }
                    if let Some(rotation) = align.rotation {
                        align_attrs.push_str(&format!(r#" textRotation="{rotation}""#));
                    }
                    xfs_xml.push_str(&format!("<xf{attrs}><alignment{align_attrs}/></xf>"));
                    continue;
                }
            }
            xfs_xml.push_str(&format!("<xf{attrs}/>"));
        }
        let mut xml = String::from(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        );
        xml.push_str(&format!(r#"<numFmts count="{}">"#, num_fmts.len()));
        for (id, code) in &num_fmts {
            xml.push_str(&format!(
                r#"<numFmt numFmtId="{id}" formatCode="{}"/>"#,
                xml_escape(code)
            ));
        }
        xml.push_str("</numFmts>");
        xml.push_str(&format!(r#"<fonts count="{}">"#, self.fonts.len()));
        for font in &self.fonts {
            xml.push_str("<font>");
            if !font.name.is_empty() {
                xml.push_str(&format!(r#"<name val="{}"/>"#, xml_escape(&font.name)));
            }
            if font.size_centi > 0 {
                xml.push_str(&format!(
                    r#"<sz val="{}"/>"#,
                    fmt_num(font.size_centi as f64 / 100.0)
                ));
            }
            if font.bold {
                xml.push_str(r#"<b val="1"/>"#);
            }
            if font.italic {
                xml.push_str(r#"<i val="1"/>"#);
            }
            if let Some(color) = &font.color {
                xml.push_str(&format!(r#"<color rgb="{color}"/>"#));
            }
            xml.push_str("</font>");
        }
        xml.push_str("</fonts>");
        xml.push_str(&format!(r#"<fills count="{}">"#, self.fills.len()));
        for fill in &self.fills {
            match fill {
                None => xml.push_str("<fill><patternFill/></fill>"),
                Some(color) if color == "gray125" => {
                    xml.push_str(r#"<fill><patternFill patternType="gray125"/></fill>"#)
                }
                Some(color) => xml.push_str(&format!(
                    r#"<fill><patternFill patternType="solid"><fgColor rgb="{color}"/><bgColor indexed="64"/></patternFill></fill>"#
                )),
            }
        }
        xml.push_str("</fills>");
        xml.push_str(&format!(r#"<borders count="{}">"#, self.borders.len()));
        xml.push_str("<border><left/><right/><top/><bottom/><diagonal/></border>");
        for border in self.borders.iter().skip(1) {
            let Some(border) = border else {
                xml.push_str("<border><left/><right/><top/><bottom/><diagonal/></border>");
                continue;
            };
            let style = if border.medium { "medium" } else { "thin" };
            xml.push_str(&format!(
                r#"<border><left style="{style}"><color rgb="{}"/></left><right style="{style}"><color rgb="{}"/></right><top style="{style}"><color rgb="{}"/></top><bottom style="{style}"><color rgb="{}"/></bottom><diagonal/></border>"#,
                border.color, border.color, border.color, border.color
            ));
        }
        xml.push_str("</borders>");
        xml.push_str(r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#);
        xml.push_str(&format!(
            r#"<cellXfs count="{}">{xfs_xml}</cellXfs>"#,
            self.xfs.len()
        ));
        xml.push_str(r#"<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>"#);
        xml.push_str("</styleSheet>");
        xml
    }
}

fn rich_runs_xml(runs: &[RichRun]) -> String {
    let mut xml = String::from("<is>");
    for run in runs {
        xml.push_str("<r><rPr>");
        xml.push_str(&format!(r#"<rFont val="{}"/>"#, xml_escape(&run.font)));
        if run.bold {
            xml.push_str(r#"<b val="1"/>"#);
        }
        if run.italic {
            xml.push_str(r#"<i val="1"/>"#);
        }
        xml.push_str(&format!(r#"<color rgb="{}"/>"#, xml_escape(&run.color)));
        xml.push_str(&format!(
            r#"<sz val="{}"/>"#,
            fmt_num(run.size_centi as f64 / 100.0)
        ));
        xml.push_str("</rPr>");
        xml.push_str(&format!(
            r#"<t xml:space="preserve">{}</t>"#,
            xml_escape_text(&run.text)
        ));
        xml.push_str("</r>");
    }
    xml.push_str("</is>");
    xml
}

fn sheet_xml(sheet: &Sheet, style_table: &mut StyleTable) -> String {
    let mut max_row = 0u32;
    let mut max_col = 0u32;
    for (&row, cols) in &sheet.rows {
        max_row = max_row.max(row);
        if let Some((&col, _)) = cols.iter().next_back() {
            max_col = max_col.max(col);
        }
    }
    for &row in sheet.row_heights.keys() {
        max_row = max_row.max(row);
    }
    for &(_, _, r1, c1) in &sheet.merges {
        max_row = max_row.max(r1);
        max_col = max_col.max(c1);
    }
    let max_row = max_row.max(1);
    let max_col = max_col.max(1);
    let dimension = format!("A1:{}{}", col_letter(max_col), max_row);
    let mut xml = String::from(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
    );
    if sheet.fit_to_page {
        xml.push_str(r#"<sheetPr><pageSetUpPr fitToPage="1"/></sheetPr>"#);
    }
    xml.push_str(&format!(r#"<dimension ref="{dimension}"/>"#));
    xml.push_str("<sheetViews><sheetView");
    if !sheet.show_grid_lines {
        xml.push_str(r#" showGridLines="0""#);
    }
    xml.push_str(r#" workbookViewId="0">"#);
    if sheet.freeze_header {
        xml.push_str(
            r#"<pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>"#,
        );
    }
    xml.push_str(r#"<selection activeCell="A1" sqref="A1"/></sheetView></sheetViews>"#);
    xml.push_str(r#"<sheetFormatPr baseColWidth="8" defaultRowHeight="15"/>"#);
    if !sheet.col_widths.is_empty() {
        xml.push_str("<cols>");
        for (&col, &width) in &sheet.col_widths {
            xml.push_str(&format!(
                r#"<col min="{col}" max="{col}" width="{}" customWidth="1"/>"#,
                fmt_num(width)
            ));
        }
        xml.push_str("</cols>");
    }
    xml.push_str("<sheetData>");
    let mut row_ids: BTreeMap<u32, ()> = BTreeMap::new();
    for &row in sheet.rows.keys() {
        row_ids.insert(row, ());
    }
    for &row in sheet.row_heights.keys() {
        row_ids.insert(row, ());
    }
    for (row_id, ()) in row_ids {
        let height = sheet.row_heights.get(&row_id).copied();
        let cols = sheet.rows.get(&row_id);
        let has_cells = cols.is_some_and(|c| !c.is_empty());
        if height.is_none() && !has_cells {
            continue;
        }
        xml.push_str(&format!(r#"<row r="{row_id}""#));
        if let Some(height) = height {
            xml.push_str(&format!(r#" ht="{}" customHeight="1""#, fmt_num(height)));
        }
        if !has_cells {
            xml.push_str("/>");
            continue;
        }
        xml.push('>');
        for (&col, cell) in cols.expect("checked") {
            let xf = style_table.xf_id(&cell.style);
            let has_style = xf != 0;
            let mut attrs = format!(r#" r="{}""#, cell_ref(row_id, col));
            if has_style {
                attrs.push_str(&format!(r#" s="{xf}""#));
            }
            match &cell.value {
                Some(CellValue::Text(text)) => {
                    xml.push_str(&format!(
                        r#"<c{attrs} t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                        xml_escape_text(text)
                    ));
                }
                Some(CellValue::Rich(runs)) => {
                    xml.push_str(&format!(
                        r#"<c{attrs} t="inlineStr">{}</c>"#,
                        rich_runs_xml(runs)
                    ));
                }
                Some(CellValue::Number(value)) => {
                    xml.push_str(&format!(r#"<c{attrs}><v>{}</v></c>"#, fmt_num(*value)));
                }
                None => {
                    if has_style {
                        xml.push_str(&format!("<c{attrs}/>"));
                    }
                }
            }
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData>");
    if !sheet.merges.is_empty() {
        xml.push_str(&format!(r#"<mergeCells count="{}">"#, sheet.merges.len()));
        for &(r0, c0, r1, c1) in &sheet.merges {
            xml.push_str(&format!(
                r#"<mergeCell ref="{}:{}"/>"#,
                cell_ref(r0, c0),
                cell_ref(r1, c1)
            ));
        }
        xml.push_str("</mergeCells>");
    }
    if sheet.horizontal_centered {
        xml.push_str(r#"<printOptions horizontalCentered="1"/>"#);
    }
    if let Some((left, right, top, bottom, header, footer)) = sheet.margins {
        xml.push_str(&format!(
            r#"<pageMargins left="{}" right="{}" top="{}" bottom="{}" header="{}" footer="{}"/>"#,
            fmt_num(left),
            fmt_num(right),
            fmt_num(top),
            fmt_num(bottom),
            fmt_num(header),
            fmt_num(footer)
        ));
    }
    if sheet.orientation.is_some()
        || sheet.paper_size.is_some()
        || sheet.fit_to_width.is_some()
        || sheet.fit_to_height.is_some()
    {
        xml.push_str("<pageSetup");
        if let Some(orientation) = &sheet.orientation {
            xml.push_str(&format!(r#" orientation="{orientation}""#));
        }
        if let Some(paper) = sheet.paper_size {
            xml.push_str(&format!(r#" paperSize="{paper}""#));
        }
        if let Some(width) = sheet.fit_to_width {
            xml.push_str(&format!(r#" fitToWidth="{width}""#));
        }
        if let Some(height) = sheet.fit_to_height {
            xml.push_str(&format!(r#" fitToHeight="{height}""#));
        }
        xml.push_str("/>");
    }
    if !sheet.row_breaks.is_empty() {
        xml.push_str(&format!(
            r#"<rowBreaks count="{}" manualBreakCount="{}">"#,
            sheet.row_breaks.len(),
            sheet.row_breaks.len()
        ));
        for id in &sheet.row_breaks {
            xml.push_str(&format!(r#"<brk id="{id}" min="0" max="16383" man="1"/>"#));
        }
        xml.push_str("</rowBreaks>");
    }
    if !sheet.images.is_empty() {
        xml.push_str(r#"<drawing r:id="rId1"/>"#);
    }
    xml.push_str("</worksheet>");
    xml
}

// --------------------------------------------------------------------------- number/string helpers

#[derive(Clone)]
struct DocState {
    row: u32,
    y: f64,
}

fn doc_col_start(x: f64, page_w: f64) -> i64 {
    if page_w <= 0.0 {
        return 1;
    }
    ((x / page_w * DOC_GRID_COLS as f64).floor() as i64 + 1).clamp(1, DOC_GRID_COLS)
}

fn doc_col_end(x: f64, page_w: f64) -> i64 {
    if page_w <= 0.0 {
        return 1;
    }
    ((x / page_w * DOC_GRID_COLS as f64).ceil() as i64).clamp(1, DOC_GRID_COLS)
}

fn doc_font_size(value: f64, fallback: f64) -> f64 {
    if value != 0.0 && (4.0..=72.0).contains(&value) {
        value
    } else {
        fallback
    }
}

fn doc_font_color(value: &str) -> String {
    hex6(value, "000000")
}

fn doc_line_horizontal(block: &Block, line: &TextLine, page_w: f64) -> String {
    let explicit = block.align.to_lowercase();
    if explicit == "justify" {
        return "justify".to_string();
    }
    if explicit == "center" {
        return "center".to_string();
    }
    if explicit == "right" {
        return "right".to_string();
    }
    let x0 = line.bbox[0];
    let x1 = line.bbox[2];
    let line_center = (x0 + x1) / 2.0;
    let line_w = x1 - x0;
    let block_w = block.bbox[2] - block.bbox[0];
    let block_center = (block.bbox[0] + block.bbox[2]) / 2.0;
    if block_w > line_w + 12.0 && (line_center - block_center).abs() <= (0.05 * block_w).max(4.0) {
        return "center".to_string();
    }
    if line_w < page_w * 0.8
        && x0 > page_w * 0.05
        && (line_center - page_w / 2.0).abs() <= (page_w * 0.03).max(8.0)
    {
        return "center".to_string();
    }
    "left".to_string()
}

fn doc_rich_blocks(runs: &[TextRun], line: &TextLine, block: &Block) -> Vec<RichRun> {
    type StyleKey = (String, i32, bool, bool, String);
    let mut merged: Vec<(StyleKey, String)> = Vec::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let font = if !run.font_name.is_empty() {
            run.font_name.clone()
        } else if !line.font_name.is_empty() {
            line.font_name.clone()
        } else if !block.font_name.is_empty() {
            block.font_name.clone()
        } else {
            "Arial".to_string()
        };
        let raw_size = if run.font_size != 0.0 {
            run.font_size
        } else if line.font_size != 0.0 {
            line.font_size
        } else {
            block.font_size
        };
        let size = doc_font_size(raw_size, 10.0);
        let raw_color = if !run.color.is_empty() {
            run.color.as_str()
        } else if !line.color.is_empty() {
            line.color.as_str()
        } else {
            block.color.as_str()
        };
        let color = format!("FF{}", doc_font_color(raw_color));
        let style = (
            font,
            (size * 100.0).round() as i32,
            run.bold,
            run.italic,
            color,
        );
        if let Some(last) = merged.last_mut() {
            if last.0 == style {
                last.1.push_str(&run.text);
                continue;
            }
        }
        merged.push((style, run.text.clone()));
    }
    let mut clean: Vec<(StyleKey, String)> = Vec::new();
    let mut pending = String::new();
    for (style, text) in merged {
        let text = format!("{pending}{text}");
        pending.clear();
        if text.trim().is_empty() {
            if let Some(last) = clean.last_mut() {
                last.1.push_str(&text);
            } else {
                pending = text;
            }
        } else {
            clean.push((style, text));
        }
    }
    if !pending.is_empty() {
        if let Some(last) = clean.last_mut() {
            last.1.push_str(&pending);
        }
    }
    clean
        .into_iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|((font, size_centi, bold, italic, color), text)| RichRun {
            font,
            size_centi,
            bold,
            italic,
            color,
            text,
        })
        .collect()
}

fn doc_split_run_lines(runs: &[TextRun], block: &Block) -> Vec<Vec<TextRun>> {
    let mut lines: Vec<Vec<TextRun>> = vec![Vec::new()];
    for run in runs {
        let text = sanitize_text(&run.text);
        if text.is_empty() {
            continue;
        }
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                lines.last_mut().expect("lines non-empty").push(TextRun {
                    text: part.to_string(),
                    font_name: if !run.font_name.is_empty() {
                        run.font_name.clone()
                    } else {
                        block.font_name.clone()
                    },
                    font_size: if run.font_size != 0.0 {
                        run.font_size
                    } else {
                        block.font_size
                    },
                    bold: run.bold,
                    italic: run.italic,
                    underline: run.underline,
                    color: if !run.color.is_empty() {
                        run.color.clone()
                    } else {
                        block.color.clone()
                    },
                    rise: run.rise,
                });
            }
        }
    }
    lines
}

fn doc_ocr_block_items(block: &Block) -> Vec<(Block, TextLine, String)> {
    let mut lines: Vec<Vec<TextRun>>;
    if !block.runs.is_empty() {
        lines = doc_split_run_lines(&block.runs, block);
        lines.retain(|line| line.iter().any(|run| !run.text.trim().is_empty()));
    } else {
        lines = Vec::new();
        let text = sanitize_text(&block.text);
        for part in text.split('\n') {
            if part.trim().is_empty() {
                continue;
            }
            lines.push(vec![TextRun {
                text: part.to_string(),
                font_name: block.font_name.clone(),
                font_size: block.font_size,
                bold: block.bold,
                italic: block.italic,
                color: block.color.clone(),
                ..TextRun::default()
            }]);
        }
    }
    if lines.is_empty() {
        return Vec::new();
    }
    if block.kind == "bullet" {
        let marker_raw = sanitize_text(&block.marker);
        let marker = {
            let trimmed = marker_raw.trim();
            if trimmed.is_empty() { "•" } else { trimmed }.to_string()
        };
        let first = &mut lines[0];
        let first_text = first
            .iter()
            .map(|run| run.text.as_str())
            .collect::<String>()
            .trim_start()
            .to_string();
        if !first_text.starts_with(&marker) {
            let style_run = first.first().cloned();
            first.insert(
                0,
                TextRun {
                    text: format!("{marker} "),
                    font_name: style_run
                        .as_ref()
                        .map(|r| r.font_name.clone())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| block.font_name.clone()),
                    font_size: style_run
                        .as_ref()
                        .map(|r| r.font_size)
                        .filter(|v| *v != 0.0)
                        .unwrap_or(block.font_size),
                    bold: style_run.as_ref().map(|r| r.bold).unwrap_or(block.bold),
                    italic: style_run.as_ref().map(|r| r.italic).unwrap_or(block.italic),
                    color: style_run
                        .as_ref()
                        .map(|r| r.color.clone())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| block.color.clone()),
                    underline: false,
                    rise: 0.0,
                },
            );
        }
    }
    let bbox = block.bbox;
    let bx0 = bbox[0];
    let by0 = bbox[1];
    let bx1 = bbox[2];
    let by1 = bbox[3];
    let n_lines = lines.len() as f64;
    let pitch = ((by1 - by0) / n_lines).max(1.0);
    let mut items = Vec::new();
    for (index, line_runs) in lines.into_iter().enumerate() {
        let text = line_runs
            .iter()
            .map(|run| run.text.as_str())
            .collect::<String>()
            .trim()
            .to_string();
        if text.is_empty() {
            continue;
        }
        let x0 = bx0
            + if index == 0 {
                block.first_line_indent
            } else {
                0.0
            };
        let top = by0 + index as f64 * pitch;
        let bottom = if index + 1 < n_lines as usize {
            top + pitch
        } else {
            by1
        };
        let line = TextLine {
            text: text.clone(),
            bbox: [x0, top, (x0 + 1.0).max(bx1), bottom.max(top + 1.0)],
            font_size: block.font_size,
            font_name: block.font_name.clone(),
            bold: block.bold,
            italic: block.italic,
            color: block.color.clone(),
            runs: line_runs,
            ..TextLine::default()
        };
        items.push((block.clone(), line, text));
    }
    items
}

fn doc_collect_items(blocks: &[Block]) -> Vec<(Block, TextLine, String)> {
    let mut items = Vec::new();
    for block in blocks {
        if block.kind == "table" || block.kind == "image" {
            continue;
        }
        if block.ocr_line {
            items.extend(doc_ocr_block_items(block));
            continue;
        }
        let lines: Vec<&TextLine> = block
            .lines
            .iter()
            .filter(|line| !line.text.trim().is_empty())
            .collect();
        if !lines.is_empty() {
            for (index, line) in lines.into_iter().enumerate() {
                let mut text = sanitize_text(&line.text);
                if block.kind == "bullet" && index == 0 {
                    let marker_raw = sanitize_text(&block.marker);
                    let marker = {
                        let trimmed = marker_raw.trim();
                        if trimmed.is_empty() { "•" } else { trimmed }.to_string()
                    };
                    if !text.is_empty() && !text.trim_start().starts_with(&marker) {
                        text = format!("{marker} {text}");
                    }
                }
                items.push((block.clone(), line.clone(), text));
            }
        } else if !block.text.trim().is_empty() {
            let mut text = sanitize_text(&block.text);
            if block.kind == "bullet" {
                let marker_raw = sanitize_text(&block.marker);
                let marker = {
                    let trimmed = marker_raw.trim();
                    if trimmed.is_empty() { "•" } else { trimmed }.to_string()
                };
                if !text.trim_start().starts_with(&marker) {
                    text = format!("{marker} {text}");
                }
            }
            let line = TextLine {
                text: text.clone(),
                bbox: block.bbox,
                font_size: block.font_size,
                font_name: block.font_name.clone(),
                bold: block.bold,
                italic: block.italic,
                color: block.color.clone(),
                runs: block.runs.clone(),
                ..TextLine::default()
            };
            items.push((block.clone(), line, text));
        }
    }
    items
}

fn doc_group_rows(items: &[(Block, TextLine, String)]) -> Vec<DocRow> {
    let mut ordered: Vec<(Block, TextLine, String)> = items.to_vec();
    ordered.sort_by(|a, b| {
        a.1.bbox[1]
            .total_cmp(&b.1.bbox[1])
            .then_with(|| a.1.bbox[0].total_cmp(&b.1.bbox[0]))
    });
    let mut rows: Vec<DocRow> = Vec::new();
    for (block, line, text) in ordered {
        let top = line.bbox[1];
        let bottom = line.bbox[3];
        let height = (bottom - top).max(1.0);
        let center = (top + bottom) / 2.0;
        let mut placed = false;
        for row in rows.iter_mut() {
            if (center - row.center).abs() <= (0.35 * height.min(row.height)).max(2.5) {
                row.items.push((block.clone(), line.clone(), text.clone()));
                row.top = row.top.min(top);
                row.bottom = row.bottom.max(bottom);
                row.height = (row.bottom - row.top).max(1.0);
                row.center = (row.top + row.bottom) / 2.0;
                placed = true;
                break;
            }
        }
        if !placed {
            rows.push(DocRow {
                items: vec![(block, line, text)],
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

fn doc_align_y(sheet: &mut Sheet, state: &mut DocState, target_y: f64) {
    let mut gap = target_y - state.y;
    while gap > 1.0 {
        let height = gap.min(400.0);
        let row = state.row;
        sheet.set_row_height(row, height);
        state.row += 1;
        state.y += height;
        gap -= height;
    }
}

fn doc_write_text_rows(
    sheet: &mut Sheet,
    state: &mut DocState,
    items: &[(Block, TextLine, String)],
    page_w: f64,
) {
    if items.is_empty() {
        return;
    }
    for row in doc_group_rows(items) {
        let row_top = row.top;
        let row_bottom = row.bottom;
        let max_font = row
            .items
            .iter()
            .map(|(b, l, _)| {
                doc_font_size(
                    if l.font_size != 0.0 {
                        l.font_size
                    } else {
                        b.font_size
                    },
                    10.0,
                )
            })
            .fold(0.0_f64, f64::max);
        let height = (row_bottom - row_top).max(max_font * 1.22).max(8.0);
        doc_align_y(sheet, state, row_top);
        let excel_row = state.row;
        sheet.set_row_height(excel_row, height);
        let mut last_end: i64 = 0;
        for (block, line, text) in &row.items {
            let x0 = line.bbox[0];
            let x1 = line.bbox[2];
            let mut c0 = doc_col_start(x0, page_w);
            let mut c1 = doc_col_end(x1, page_w);
            c0 = c0.max(last_end + 1);
            if c0 > DOC_GRID_COLS {
                continue;
            }
            c1 = DOC_GRID_COLS.min(c0.max(c1));
            let rich_runs = if block.ocr_line && !line.runs.is_empty() && line.runs.len() > 1 {
                doc_rich_blocks(&line.runs, line, block)
            } else {
                Vec::new()
            };
            if rich_runs.is_empty() {
                sheet.set_text(excel_row, c0 as u32, text);
            } else {
                sheet.set_rich(excel_row, c0 as u32, rich_runs);
            }
            if c1 > c0 {
                sheet.merge(excel_row, c0 as u32, excel_row, c1 as u32);
            }
            let font_name = if !line.font_name.is_empty() {
                line.font_name.clone()
            } else if !block.font_name.is_empty() {
                block.font_name.clone()
            } else {
                "Arial".to_string()
            };
            let size = doc_font_size(
                if line.font_size != 0.0 {
                    line.font_size
                } else {
                    block.font_size
                },
                10.0,
            );
            let bold = line.bold || block.bold;
            let italic = line.italic || block.italic;
            let raw_color = if !line.color.is_empty() {
                line.color.as_str()
            } else {
                block.color.as_str()
            };
            let color = argb_hex6(raw_color, "000000");
            let horizontal = doc_line_horizontal(block, line, page_w);
            let fill = hex6(&block.background, "");
            sheet.set_style(excel_row, c0 as u32, |style| {
                style.font = Some(font_spec(&font_name, size, bold, italic, Some(color)));
                style.align = Some(AlignSpec {
                    horizontal: Some(horizontal),
                    vertical: Some("center".to_string()),
                    wrap: true,
                    rotation: None,
                });
                if !fill.is_empty() {
                    style.fill = Some(format!("00{fill}"));
                }
            });
            last_end = c1;
        }
        state.row += 1;
        state.y += height;
    }
}

fn doc_table_boundaries(table: &Table, page_w: f64, n_cols: usize) -> Vec<i64> {
    let mut edges: Vec<f64> = if table.col_edges.len() == n_cols + 1 {
        table.col_edges.clone()
    } else {
        Vec::new()
    };
    if edges.is_empty() || (0..n_cols).any(|i| edges[i + 1] <= edges[i]) {
        let bbox = table.bbox.unwrap_or([0.0, 0.0, page_w, 1.0]);
        edges = (0..=n_cols)
            .map(|i| bbox[0] + (bbox[2] - bbox[0]) * i as f64 / n_cols as f64)
            .collect();
    }
    let mut boundaries = Vec::new();
    for (index, edge) in edges.iter().enumerate() {
        let target = (edge / page_w.max(1.0) * DOC_GRID_COLS as f64).round() as i64;
        if index == 0 {
            let col = target.clamp(0, DOC_GRID_COLS - n_cols as i64);
            boundaries.push(col);
        } else {
            let prev = *boundaries.last().expect("non-empty");
            let mut col = target.max(prev + 1);
            col = col.min(DOC_GRID_COLS - (n_cols as i64 - index as i64));
            boundaries.push(col);
        }
    }
    boundaries
}

fn doc_write_table(sheet: &mut Sheet, state: &mut DocState, table: &Table, page_w: f64) {
    let rows = table.normalized();
    let n_rows = rows.len();
    let n_cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    if n_rows == 0 {
        return;
    }
    let mut meta = table.cell_grid();
    let native_meta = !meta.is_empty();
    if native_meta {
        for row in &mut meta {
            row.resize(n_cols, None);
        }
        while meta.len() < n_rows {
            meta.push(vec![None; n_cols]);
        }
    }
    let bbox = table.bbox.unwrap_or([0.0, 0.0, page_w, 1.0]);
    let table_top = bbox[1];
    doc_align_y(sheet, state, table_top);
    let start_y = state.y;
    let row_base = state.row;
    let boundaries = doc_table_boundaries(table, page_w, n_cols);
    let mut row_edges: Vec<f64> = if table.row_edges.len() == n_rows + 1 {
        table.row_edges.clone()
    } else {
        Vec::new()
    };
    if row_edges.is_empty() || (0..n_rows).any(|i| row_edges[i + 1] <= row_edges[i]) {
        row_edges = (0..=n_rows)
            .map(|i| bbox[1] + (bbox[3] - bbox[1]) * i as f64 / n_rows as f64)
            .collect();
    }
    let heights: Vec<f64> = (0..n_rows)
        .map(|r| (row_edges[r + 1] - row_edges[r]).max(1.0))
        .collect();
    for (r, height) in heights.iter().enumerate() {
        sheet.set_row_height(row_base + r as u32, *height);
    }

    let border_color = hex6(&table.border_color, if native_meta { "000000" } else { "" });
    let border = if border_color.is_empty() {
        None
    } else {
        let width = if table.border_width != 0.0 {
            table.border_width
        } else {
            0.5
        };
        Some(BorderSpec {
            color: format!("00{border_color}"),
            medium: width > 0.9,
        })
    };
    let cell_grid: Vec<Vec<Option<TableCell>>> = if native_meta {
        meta
    } else {
        rows.iter()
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
            .collect()
    };
    let mut owner: Vec<Vec<(usize, usize)>> = (0..n_rows)
        .map(|r| (0..n_cols).map(|c| (r, c)).collect())
        .collect();
    for r in 0..n_rows {
        for c in 0..n_cols {
            let Some(info) = cell_grid[r][c].as_ref() else {
                continue;
            };
            let rs = info.rowspan.max(1) as usize;
            let cs = info.colspan.max(1) as usize;
            for rr in r..(r + rs).min(n_rows) {
                for cc in c..(c + cs).min(n_cols) {
                    owner[rr][cc] = (r, c);
                }
            }
        }
    }
    for r in 0..n_rows {
        for c in 0..n_cols {
            if owner[r][c] != (r, c) {
                continue;
            }
            let info = cell_grid[r][c].clone().unwrap_or_else(|| TableCell {
                text: rows[r].get(c).cloned().unwrap_or_default(),
                ..TableCell::default()
            });
            let rs = info.rowspan.max(1) as usize;
            let cs = info.colspan.max(1) as usize;
            let end_r = (r + rs - 1).min(n_rows - 1);
            let end_c = (c + cs - 1).min(n_cols - 1);
            let x_start = boundaries[c] + 1;
            let x_end = boundaries[end_c + 1];
            let raw = metadata_cell_text(
                Some(&info),
                rows[r].get(c).map(String::as_str).unwrap_or(""),
            );
            let excel_row = row_base + r as u32;
            if !raw.is_empty() {
                sheet.set_text(excel_row, x_start as u32, &raw);
            }
            if end_r > r || x_end > x_start {
                sheet.merge(
                    excel_row,
                    x_start as u32,
                    row_base + end_r as u32,
                    x_end as u32,
                );
            }
            let horizontal = if matches!(info.align.as_str(), "left" | "center" | "right") {
                info.align.clone()
            } else {
                "center".to_string()
            };
            let horizontal = if !native_meta && r == 0 {
                "center".to_string()
            } else {
                horizontal
            };
            let size = doc_font_size(info.font_size, 9.0);
            let bold = info.bold || (!native_meta && r == 0);
            let color_hex = if !info.color.is_empty() {
                info.color.clone()
            } else if !native_meta && r == 0 {
                "#FFFFFF".to_string()
            } else {
                String::new()
            };
            let color = argb_hex6(&color_hex, "000000");
            let font_name = if !info.font_name.is_empty() {
                info.font_name.clone()
            } else {
                "Arial".to_string()
            };
            let fill_hex = if !native_meta && r == 0 {
                "1F2937".to_string()
            } else {
                hex6(&info.fill, "")
            };
            for rr in r..=end_r {
                for cc in (boundaries[c] + 1)..=boundaries[end_c + 1] {
                    let target_row = row_base + rr as u32;
                    let target_col = cc as u32;
                    sheet.set_style(target_row, target_col, |style| {
                        if border.is_some() {
                            style.border = border.clone();
                        }
                        if !fill_hex.is_empty() {
                            style.fill = Some(format!("00{fill_hex}"));
                        }
                        if rr == r && cc == boundaries[c] + 1 {
                            style.font = Some(font_spec(
                                &font_name,
                                size,
                                bold,
                                info.italic,
                                Some(color.clone()),
                            ));
                            style.align = Some(AlignSpec {
                                horizontal: Some(horizontal.clone()),
                                vertical: Some("center".to_string()),
                                wrap: true,
                                rotation: None,
                            });
                        }
                    });
                }
            }
        }
    }
    state.row = row_base + n_rows as u32;
    state.y = start_y + heights.iter().sum::<f64>();
}

fn doc_write_image(sheet: &mut Sheet, state: &mut DocState, block: &Block, page_w: f64) {
    let Some(image) = block.image.as_ref() else {
        return;
    };
    if image.data.is_empty() {
        return;
    }
    let bbox = block.bbox;
    let y0 = bbox[1];
    doc_align_y(sheet, state, y0);
    let row = state.row;
    let height = (bbox[3] - y0).max(8.0);
    let width = (bbox[2] - bbox[0]).max(8.0);
    sheet.set_row_height(row, height.min(409.0));
    let c0 = doc_col_start(bbox[0], page_w);
    let width_px = ((width * PX_PER_PT).round() as u32).max(8);
    let height_px = ((height * PX_PER_PT).round() as u32).max(8);
    let ext = if image.ext.is_empty() {
        "png".to_string()
    } else {
        image.ext.trim_start_matches('.').to_lowercase()
    };
    sheet.images.push(SheetImage {
        col: (c0 - 1).max(0) as u32,
        row,
        width_px,
        height_px,
        data: image.data.clone(),
        ext,
    });
    state.row += 1;
    state.y += height.min(409.0);
}

fn metadata_cell_text(cell: Option<&TableCell>, fallback: &str) -> String {
    if let Some(cell) = cell {
        if !cell.runs.is_empty() || !cell.text.is_empty() {
            let lines = cell_visual_lines(cell);
            if !lines.is_empty() {
                return lines
                    .iter()
                    .map(|line| line.iter().map(|run| run.text.as_str()).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            return sanitize_text(&cell.text);
        }
    }
    sanitize_text(fallback)
}

fn write_document_sheet(sheet: &mut Sheet, doc: &Document) {
    let mut pages: Vec<&crate::model::Page> = doc
        .pages
        .iter()
        .filter(|page| page.width > 0.0 && page.height > 0.0)
        .collect();
    if pages.is_empty() {
        pages = doc.pages.iter().collect();
    }
    if pages.is_empty() {
        return;
    }
    let page_w_grid = pages.iter().map(|page| page.width).fold(0.0_f64, f64::max);
    let col_pt = page_w_grid / DOC_GRID_COLS as f64;
    let col_width = pt_to_column_width(col_pt);
    for col in 1..=DOC_GRID_COLS as u32 {
        sheet.col_widths.insert(col, col_width);
    }
    let mut state = DocState { row: 1, y: 0.0 };
    for (page_index, page) in pages.iter().enumerate() {
        if page_index > 0 {
            sheet.row_breaks.push((state.row.saturating_sub(1)).max(1));
        }
        let page_w = if page.width != 0.0 {
            page.width
        } else {
            page_w_grid
        };
        state.y = 0.0;
        let mut blocks: Vec<Block> = page.blocks.clone();
        if blocks.iter().any(|block| block.ocr_line) {
            blocks = prepare_flow_blocks(page, (page_w * 0.82).max(72.0));
        }
        let mut pending: Vec<(Block, TextLine, String)> = Vec::new();
        for block in &blocks {
            if block.kind == "table" && block.table.as_ref().is_some_and(|t| !t.rows.is_empty()) {
                if !pending.is_empty() {
                    doc_write_text_rows(sheet, &mut state, &pending, page_w);
                    pending.clear();
                }
                doc_write_table(
                    sheet,
                    &mut state,
                    block.table.as_ref().expect("checked"),
                    page_w,
                );
            } else if block.kind == "image"
                && block.image.as_ref().is_some_and(|img| !img.data.is_empty())
            {
                if !pending.is_empty() {
                    doc_write_text_rows(sheet, &mut state, &pending, page_w);
                    pending.clear();
                }
                doc_write_image(sheet, &mut state, block, page_w);
            } else {
                pending.extend(doc_collect_items(std::slice::from_ref(block)));
            }
        }
        if !pending.is_empty() {
            doc_write_text_rows(sheet, &mut state, &pending, page_w);
        }
        if !page.furniture.is_empty() {
            let items = doc_collect_items(&page.furniture);
            doc_write_text_rows(sheet, &mut state, &items, page_w);
        }
    }
    sheet.show_grid_lines = false;
    let landscape = pages.iter().any(|page| page.width > page.height);
    sheet.orientation = Some(if landscape { "landscape" } else { "portrait" }.to_string());
    sheet.paper_size = Some(9);
    sheet.margins = Some((0.1, 0.1, 0.1, 0.1, 0.0, 0.0));
    sheet.fit_to_page = true;
    sheet.fit_to_width = Some(1);
    sheet.fit_to_height = Some(0);
    sheet.horizontal_centered = true;
    let last_row = (state.row.saturating_sub(1)).max(1);
    sheet.print_area = Some(format!(
        "$A$1:${}${last_row}",
        col_letter(DOC_GRID_COLS as u32)
    ));
}

fn write_table_sheet(sheet: &mut Sheet, table: &Table) {
    let rows = table.normalized();
    let n_rows = rows.len();
    let n_cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let mut meta = table.cell_grid();
    let native_meta = !meta.is_empty();
    if native_meta {
        for row in &mut meta {
            row.resize(n_cols, None);
        }
        while meta.len() < n_rows {
            meta.push(vec![None; n_cols]);
        }
    }
    // Values and number formats on origin cells.
    for r in 0..n_rows {
        for c in 0..n_cols {
            let origin_cell = if native_meta {
                meta[r][c].as_ref()
            } else {
                None
            };
            if native_meta && origin_cell.is_none() {
                continue;
            }
            let raw = if native_meta {
                metadata_cell_text(
                    origin_cell,
                    rows[r].get(c).map(String::as_str).unwrap_or(""),
                )
            } else {
                rows[r].get(c).cloned().unwrap_or_default()
            };
            if raw.is_empty() {
                continue;
            }
            let parsed = parse_number(&raw);
            let (value, number_format) = match parsed {
                ParsedNumber::Number(value, fmt) => (Some(value), fmt),
                ParsedNumber::Text(text) => (None, Some(text)),
            };
            if let Some(value) = value {
                let excel_row = r as u32 + 1;
                let excel_col = c as u32 + 1;
                sheet.set_number(excel_row, excel_col, value);
                let fmt = if native_meta {
                    native_number_format(&raw, number_format.as_deref()).or(number_format.clone())
                } else {
                    number_format.clone()
                };
                if let Some(fmt) = fmt {
                    sheet.set_style(excel_row, excel_col, |style| {
                        style.num_fmt = Some(fmt);
                    });
                }
            } else if let Some(text) = number_format {
                sheet.set_text(r as u32 + 1, c as u32 + 1, &text);
            }
        }
    }
    // Merged ranges.
    let mut merged_ranges: Vec<(usize, usize, usize, usize)> = Vec::new();
    if native_meta {
        for r in 0..n_rows {
            for c in 0..n_cols {
                let Some(info) = meta[r][c].as_ref() else {
                    continue;
                };
                let rs = info.rowspan.max(1) as usize;
                let cs = info.colspan.max(1) as usize;
                if rs == 1 && cs == 1 {
                    continue;
                }
                let end_r = (r + rs - 1).min(n_rows - 1);
                let end_c = (c + cs - 1).min(n_cols - 1);
                if end_r == r && end_c == c {
                    continue;
                }
                merged_ranges.push((r, c, end_r, end_c));
                sheet.merge(
                    r as u32 + 1,
                    c as u32 + 1,
                    end_r as u32 + 1,
                    end_c as u32 + 1,
                );
            }
        }
    }
    // Geometry.
    let col_edges_valid = table.col_edges.len() == n_cols + 1
        && (0..n_cols).all(|i| table.col_edges[i + 1] > table.col_edges[i]);
    if col_edges_valid {
        for c in 0..n_cols {
            let width = pt_to_column_width(table.col_edges[c + 1] - table.col_edges[c]).min(255.0);
            sheet.col_widths.insert(c as u32 + 1, width);
        }
    } else {
        for c in 0..n_cols {
            let mut width = 8usize;
            for r in 0..n_rows {
                let value = sheet
                    .rows
                    .get(&(r as u32 + 1))
                    .and_then(|cols| cols.get(&(c as u32 + 1)))
                    .and_then(|cell| cell.value.as_ref());
                let text = match value {
                    Some(CellValue::Text(text)) => text.clone(),
                    Some(CellValue::Rich(runs)) => {
                        runs.iter().map(|run| run.text.as_str()).collect::<String>()
                    }
                    Some(CellValue::Number(n)) => fmt_num(*n),
                    None => String::new(),
                };
                let max_part = text
                    .split('\n')
                    .map(|part| part.chars().count())
                    .max()
                    .unwrap_or(0);
                width = width.max(max_part);
            }
            let width = (width + 2).clamp(10, 60) as f64;
            sheet.col_widths.insert(c as u32 + 1, width);
        }
    }
    if table.row_edges.len() == n_rows + 1
        && (0..n_rows).all(|i| table.row_edges[i + 1] > table.row_edges[i])
    {
        for r in 0..n_rows {
            let height = table.row_edges[r + 1] - table.row_edges[r];
            if height >= 1.0 {
                sheet.set_row_height(r as u32 + 1, height.min(409.5));
            }
        }
    }
    // Styles.
    let border_color = hex6(&table.border_color, if native_meta { "000000" } else { "" });
    let border = if border_color.is_empty() {
        None
    } else {
        let width = if table.border_width != 0.0 {
            table.border_width
        } else {
            0.5
        };
        Some(BorderSpec {
            color: format!("00{border_color}"),
            medium: width > 0.9,
        })
    };
    let mut covered: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    for &(r0, c0, r1, c1) in &merged_ranges {
        for rr in r0..=r1 {
            for cc in c0..=c1 {
                if (rr, cc) != (r0, c0) {
                    covered.insert((rr, cc));
                }
            }
        }
    }
    for r in 0..n_rows {
        for c in 0..n_cols {
            let excel_row = r as u32 + 1;
            let excel_col = c as u32 + 1;
            let info = if native_meta {
                meta[r][c].as_ref()
            } else {
                None
            };
            let is_origin = !covered.contains(&(r, c));
            if native_meta {
                if let Some(info) = info {
                    let horizontal = if matches!(info.align.as_str(), "left" | "center" | "right") {
                        info.align.clone()
                    } else {
                        "center".to_string()
                    };
                    let rotation = if (info.rotation - 90.0).abs() <= 5.0 {
                        Some(90)
                    } else if (info.rotation - 270.0).abs() <= 5.0 {
                        Some(-90)
                    } else {
                        None
                    };
                    sheet.set_style(excel_row, excel_col, |style| {
                        style.align = Some(AlignSpec {
                            horizontal: Some(horizontal),
                            vertical: Some("center".to_string()),
                            wrap: true,
                            rotation,
                        });
                        let fill = hex6(&info.fill, "");
                        if !fill.is_empty() {
                            style.fill = Some(format!("00{fill}"));
                        }
                        if is_origin || !info.text.is_empty() {
                            let size = doc_font_size(info.font_size, 10.0);
                            let font_name = if !info.font_name.is_empty() {
                                info.font_name.clone()
                            } else {
                                "Arial".to_string()
                            };
                            let color = hex6(&info.color, "");
                            style.font = Some(font_spec(
                                &font_name,
                                size,
                                info.bold,
                                info.italic,
                                if color.is_empty() {
                                    None
                                } else {
                                    Some(format!("00{color}"))
                                },
                            ));
                        }
                        if border.is_some() && (is_origin || covered.contains(&(r, c))) {
                            style.border = border.clone();
                        }
                    });
                } else if border.is_some() && (is_origin || covered.contains(&(r, c))) {
                    sheet.set_style(excel_row, excel_col, |style| {
                        style.border = border.clone();
                    });
                }
            } else {
                if r == 0 {
                    sheet.set_style(excel_row, excel_col, |style| {
                        style.fill = Some("001F2937".to_string());
                        style.font = Some(header_font());
                    });
                } else {
                    let is_number = matches!(
                        sheet
                            .rows
                            .get(&excel_row)
                            .and_then(|cols| cols.get(&excel_col))
                            .and_then(|cell| cell.value.as_ref()),
                        Some(CellValue::Number(_))
                    );
                    let has_number_format = sheet
                        .rows
                        .get(&excel_row)
                        .and_then(|cols| cols.get(&excel_col))
                        .is_some_and(|cell| cell.style.num_fmt.is_some());
                    if is_number && has_number_format {
                        sheet.set_style(excel_row, excel_col, |style| {
                            style.align = Some(AlignSpec {
                                horizontal: Some("right".to_string()),
                                vertical: Some("center".to_string()),
                                wrap: false,
                                rotation: None,
                            });
                        });
                    }
                }
                if border.is_some() {
                    sheet.set_style(excel_row, excel_col, |style| {
                        style.border = border.clone();
                    });
                }
            }
        }
    }
    if native_meta {
        sheet.show_grid_lines = false;
        sheet.margins = Some((0.4, 0.4, 0.4, 0.4, 0.5, 0.5));
        sheet.fit_to_page = true;
        sheet.fit_to_width = Some(1);
        sheet.fit_to_height = Some(0);
    }
}

fn build_zip(sheets: &[Sheet], style_table: &mut StyleTable) -> Result<Vec<u8>, String> {
    let mut sheet_xmls: Vec<String> = Vec::new();
    for sheet in sheets {
        sheet_xmls.push(sheet_xml(sheet, style_table));
    }
    let styles_xml = style_table.styles_xml();
    let mut drawing_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut content_type_defaults: BTreeMap<String, String> = BTreeMap::new();
    content_type_defaults.insert(
        "rels".to_string(),
        "application/vnd.openxmlformats-package.relationships+xml".to_string(),
    );
    content_type_defaults.insert("xml".to_string(), "application/xml".to_string());
    let mut sheet_rels: Vec<Option<String>> = vec![None; sheets.len()];
    let mut sheet_drawings: Vec<Option<String>> = vec![None; sheets.len()];
    let mut drawing_overrides: Vec<String> = Vec::new();
    let mut media_index = 0usize;
    let mut drawing_index = 0usize;
    for (index, sheet) in sheets.iter().enumerate() {
        if sheet.images.is_empty() {
            continue;
        }
        drawing_index += 1;
        let drawing_name = format!("drawing{drawing_index}.xml");
        let mut drawing_xml = String::from(
            r#"<wsDr xmlns="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing">"#,
        );
        let mut drawing_rels = String::from(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (img_index, image) in sheet.images.iter().enumerate() {
            media_index += 1;
            let ext = if image.ext.is_empty() {
                "png"
            } else {
                image.ext.as_str()
            };
            let media_ext = if ext.eq_ignore_ascii_case("jpg") {
                "jpeg"
            } else {
                ext
            };
            let media_name = format!("image{media_index}.{media_ext}");
            let rel_id = img_index + 1;
            let mime = match media_ext.to_ascii_lowercase().as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "gif" => "image/gif",
                "bmp" => "image/bmp",
                "webp" => "image/webp",
                "tif" | "tiff" => "image/tiff",
                _ => "application/octet-stream",
            };
            content_type_defaults.insert(media_ext.to_string(), mime.to_string());
            drawing_rels.push_str(&format!(
                r#"<Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="/xl/media/{media_name}" Id="rId{rel_id}"/>"#
            ));
            drawing_xml.push_str(&format!(
                r#"<oneCellAnchor><from><col>{}</col><colOff>0</colOff><row>{}</row><rowOff>0</rowOff></from><ext cx="{}" cy="{}"/><pic><nvPicPr><cNvPr id="{rel_id}" name="Image {rel_id}" descr="Picture"/><cNvPicPr/></nvPicPr><blipFill><a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" cstate="print" r:embed="rId{rel_id}"/><a:stretch xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:fillRect/></a:stretch></blipFill><spPr><a:prstGeom xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" prst="rect"/></spPr></pic><clientData/></oneCellAnchor>"#,
                image.col,
                image.row.saturating_sub(1),
                image.width_px as u64 * 9525,
                image.height_px as u64 * 9525
            ));
            drawing_entries.push((format!("xl/media/{media_name}"), image.data.clone()));
        }
        drawing_xml.push_str("</wsDr>");
        drawing_rels.push_str("</Relationships>");
        drawing_entries.push((
            format!("xl/drawings/{drawing_name}"),
            drawing_xml.into_bytes(),
        ));
        drawing_entries.push((
            format!("xl/drawings/_rels/{drawing_name}.rels"),
            drawing_rels.into_bytes(),
        ));
        sheet_drawings[index] = Some(drawing_name.clone());
        sheet_rels[index] = Some(format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing" Target="../drawings/{drawing_name}"/></Relationships>"#
        ));
        drawing_overrides.push(format!(
            r#"<Override PartName="/xl/drawings/{drawing_name}" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>"#
        ));
    }

    let mut content_types = String::from(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
    );
    for (ext, mime) in &content_type_defaults {
        content_types.push_str(&format!(
            r#"<Default Extension="{ext}" ContentType="{mime}"/>"#
        ));
    }
    content_types.push_str(
        r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
    );
    content_types.push_str(
        r#"<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>"#,
    );
    content_types.push_str(
        r#"<Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>"#,
    );
    for idx in 0..sheets.len() {
        content_types.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#,
            idx + 1
        ));
    }
    for override_xml in &drawing_overrides {
        content_types.push_str(override_xml);
    }
    content_types.push_str(
        r#"<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#,
    );

    let root_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml" Id="rId1"/><Relationship Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml" Id="rId2"/><Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml" Id="rId3"/></Relationships>"#;

    let mut workbook = String::from(
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><workbookPr/><bookViews><workbookView visibility="visible" activeTab="0"/></bookViews><sheets>"#,
    );
    for (idx, sheet) in sheets.iter().enumerate() {
        workbook.push_str(&format!(
            r#"<sheet name="{}" sheetId="{}" state="visible" r:id="rId{}"/>"#,
            xml_escape(&sheet.name),
            idx + 1,
            idx + 1
        ));
    }
    workbook.push_str("</sheets>");
    let mut defined_names = String::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        if let Some(print_area) = &sheet.print_area {
            let quoted = sheet.name.replace('\'', "''");
            defined_names.push_str(&format!(
                r#"<definedName name="_xlnm.Print_Area" localSheetId="{idx}">'{}'!{}</definedName>"#,
                xml_escape(&quoted),
                print_area
            ));
        }
    }
    if !defined_names.is_empty() {
        workbook.push_str(&format!("<definedNames>{defined_names}</definedNames>"));
    }
    workbook.push_str(r#"<calcPr calcId="124519" fullCalcOnLoad="1"/></workbook>"#);

    let mut workbook_rels = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for idx in 0..sheets.len() {
        workbook_rels.push_str(&format!(
            r#"<Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/worksheets/sheet{}.xml" Id="rId{}"/>"#,
            idx + 1,
            idx + 1
        ));
    }
    workbook_rels.push_str(&format!(
        r#"<Relationship Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml" Id="rId{}"/></Relationships>"#,
        sheets.len() + 1
    ));
    let app_xml = r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>PdfToAll</Application></Properties>"#;
    let core_xml = r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>PdfToAll</dc:creator></cp:coreProperties>"#;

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
    write_file("xl/workbook.xml", workbook.as_bytes())?;
    write_file("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes())?;
    write_file("xl/styles.xml", styles_xml.as_bytes())?;
    write_file("docProps/app.xml", app_xml.as_bytes())?;
    write_file("docProps/core.xml", core_xml.as_bytes())?;
    for (idx, xml) in sheet_xmls.iter().enumerate() {
        write_file(
            &format!("xl/worksheets/sheet{}.xml", idx + 1),
            xml.as_bytes(),
        )?;
    }
    for (idx, rels) in sheet_rels.iter().enumerate() {
        if let Some(rels) = rels {
            write_file(
                &format!("xl/worksheets/_rels/sheet{}.xml.rels", idx + 1),
                rels.as_bytes(),
            )?;
        }
    }
    for (name, bytes) in drawing_entries {
        write_file(&name, &bytes)?;
    }
    let cursor = writer
        .finish()
        .map_err(|err| format!("zip finish: {err}"))?;
    Ok(cursor.into_inner())
}

/// Render a Document to XLSX bytes.
pub fn render_xlsx_bytes(doc: &Document) -> Result<Vec<u8>, String> {
    let mut style_table = StyleTable::new();
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut document_sheet = Sheet::new("Документ");
    write_document_sheet(&mut document_sheet, doc);
    sheets.push(document_sheet);
    let mut index_rows: Vec<Vec<IndexValue>> = vec![vec![
        IndexValue::Text("Page".to_string()),
        IndexValue::Text("Block".to_string()),
        IndexValue::Text("Type".to_string()),
        IndexValue::Text("Text / Table size".to_string()),
    ]];
    let mut table_no = 0usize;
    for page in &doc.pages {
        for (bi, block) in page.blocks.iter().enumerate() {
            let label;
            if block.kind == "table" && block.table.as_ref().is_some_and(|t| !t.rows.is_empty()) {
                table_no += 1;
                let title = safe_title(&format!("P{}_T{}", page.number, table_no));
                let mut sheet = Sheet::new(title);
                let table = block.table.as_ref().expect("checked");
                write_table_sheet(&mut sheet, table);
                sheet.orientation = Some(
                    if page.width >= page.height {
                        "landscape"
                    } else {
                        "portrait"
                    }
                    .to_string(),
                );
                label = format!("{}x{} table", table.rows.len(), table.n_cols());
                sheets.push(sheet);
            } else if block.kind == "image" && block.image.is_some() {
                let image = block.image.as_ref().expect("checked");
                label = format!("image {}x{}", image.width, image.height);
            } else {
                label = sanitize_text(&block.text).chars().take(120).collect();
            }
            index_rows.push(vec![
                IndexValue::Number(page.number as f64),
                IndexValue::Number((bi + 1) as f64),
                IndexValue::Text(block.kind.clone()),
                IndexValue::Text(label),
            ]);
        }
    }
    let mut index = Sheet::new("Index");
    for (r, row) in index_rows.iter().enumerate() {
        for (c, value) in row.iter().enumerate() {
            let row_no = r as u32 + 1;
            let col_no = c as u32 + 1;
            match value {
                IndexValue::Text(text) => index.set_text(row_no, col_no, text),
                IndexValue::Number(number) => index.set_number(row_no, col_no, *number),
            }
            if r == 0 {
                index.set_style(row_no, col_no, |style| {
                    style.fill = Some("001F2937".to_string());
                    style.font = Some(header_font());
                });
            } else if c == 3 {
                index.set_style(row_no, col_no, |style| {
                    style.align = Some(AlignSpec {
                        horizontal: None,
                        vertical: Some("top".to_string()),
                        wrap: false,
                        rotation: None,
                    });
                });
            }
        }
    }
    for (col, width) in [(1u32, 8.0), (2, 8.0), (3, 14.0), (4, 90.0)] {
        index.col_widths.insert(col, width);
    }
    index.freeze_header = true;
    sheets.push(index);
    let bytes = build_zip(&sheets, &mut style_table)?;
    Ok(bytes)
}

enum IndexValue {
    Text(String),
    Number(f64),
}

/// Render a Document to an XLSX file.
pub fn render_xlsx(doc: &Document, out_path: &str) -> Result<(), String> {
    let bytes = render_xlsx_bytes(doc)?;
    std::fs::write(out_path, bytes).map_err(|err| format!("cannot write {out_path}: {err}"))
}
