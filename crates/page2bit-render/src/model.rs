//! Document model matching `src/pdftoall/model.py`.
//!
//! The Python pipeline serializes `Document` to JSON for the Rust pilot
//! (bytes as base64 in `ImageAsset::data_b64`). Field names and defaults are
//! kept identical to the dataclasses so both implementations can share
//! fixtures and parity tests.

use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub type BBox = [f64; 4];

fn default_ext() -> String {
    "png".to_string()
}

mod base64_bytes {
    use super::*;

    pub fn serialize<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextRun {
    pub text: String,
    pub font_name: String,
    pub font_size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: String,
    pub rise: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextLine {
    pub text: String,
    pub bbox: BBox,
    pub baseline: f64,
    pub marker_body_x: f64,
    pub tab_stops: Vec<f64>,
    pub word_boxes: Vec<[f64; 2]>,
    pub font_size: f64,
    pub font_name: String,
    pub bold: bool,
    pub italic: bool,
    pub color: String,
    pub runs: Vec<TextRun>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableCell {
    pub text: String,
    pub bbox: Option<BBox>,
    pub rowspan: u32,
    pub colspan: u32,
    pub fill: String,
    pub color: String,
    pub font_name: String,
    pub font_size: f64,
    pub bold: bool,
    pub italic: bool,
    pub align: String,
    pub pad_left: f64,
    pub pad_right: f64,
    pub pad_top: f64,
    pub pad_bottom: f64,
    pub valign: String,
    pub line_pitch: f64,
    pub rotation: f64,
    pub runs: Vec<TextRun>,
    pub text_top_offset: f64,
    pub line_word_boxes: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Table {
    pub rows: Vec<Vec<String>>,
    pub bbox: Option<BBox>,
    pub col_edges: Vec<f64>,
    pub row_edges: Vec<f64>,
    pub cells: Vec<Vec<Option<TableCell>>>,
    pub border_color: String,
    pub border_width: f64,
}

impl Table {
    pub fn n_rows(&self) -> usize {
        self.rows.len()
    }

    pub fn n_cols(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }

    pub fn normalized(&self) -> Vec<Vec<String>> {
        let width = self.n_cols();
        self.rows
            .iter()
            .map(|row| {
                let mut result = row.clone();
                result.resize(width, String::new());
                result
            })
            .collect()
    }

    pub fn cell_grid(&self) -> Vec<Vec<Option<TableCell>>> {
        if self.cells.is_empty() {
            return Vec::new();
        }
        let cols = self.n_cols();
        self.cells
            .iter()
            .map(|row| {
                let mut result = row.clone();
                result.resize(cols, None);
                result
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageAsset {
    #[serde(rename = "data_b64", with = "base64_bytes")]
    pub data: Vec<u8>,
    #[serde(default = "default_ext")]
    pub ext: String,
    pub width: u32,
    pub height: u32,
}

impl Default for ImageAsset {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            ext: default_ext(),
            width: 0,
            height: 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Block {
    pub kind: String,
    pub text: String,
    pub bbox: BBox,
    pub level: i32,
    pub font_size: f64,
    pub bold: bool,
    pub table: Option<Table>,
    pub marker: String,
    pub image: Option<ImageAsset>,
    pub font_name: String,
    pub italic: bool,
    pub color: String,
    pub align: String,
    pub background: String,
    pub lines: Vec<TextLine>,
    pub runs: Vec<TextRun>,
    pub marker_bbox: Option<BBox>,
    pub marker_body_bbox: Option<BBox>,
    pub marker_font: String,
    pub marker_size: f64,
    pub rotation: f64,
    pub ocr_line: bool,
    pub space_before: f64,
    pub space_after: f64,
    pub first_line_indent: f64,
    pub tab_stop: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Page {
    pub number: usize,
    pub width: f64,
    pub height: f64,
    pub blocks: Vec<Block>,
    pub furniture: Vec<Block>,
    pub background: Option<ImageAsset>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Document {
    pub pages: Vec<Page>,
    pub source: String,
    pub engine: String,
    pub title: String,
    pub scanned: bool,
}

/// Strip XML-illegal C0 control characters (tab/LF/CR are kept).
pub fn sanitize_text(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            let code = *ch as u32;
            !(code <= 0x08 || (0x0b..=0x0c).contains(&code) || (0x0e..=0x1f).contains(&code))
        })
        .collect()
}

pub fn is_visual_line_break(run: &TextRun) -> bool {
    run.text == " "
        && run.font_name.is_empty()
        && run.font_size == 0.0
        && !run.bold
        && !run.italic
        && !run.underline
        && run.color.is_empty()
}

/// Split a table cell into visual lines (each a list of styled runs).
pub fn cell_visual_lines(cell: &TableCell) -> Vec<Vec<TextRun>> {
    if !cell.runs.is_empty() {
        let mut lines: Vec<Vec<TextRun>> = Vec::new();
        let mut current: Vec<TextRun> = Vec::new();
        for run in &cell.runs {
            if is_visual_line_break(run) {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
                continue;
            }
            let text = run.text.as_str();
            if text.is_empty() {
                continue;
            }
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            for (part_index, part) in normalized.split('\n').enumerate() {
                if part_index > 0 && !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
                if !part.is_empty() {
                    let mut piece = run.clone();
                    piece.text = part.to_string();
                    current.push(piece);
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
        if !lines.is_empty() {
            return lines;
        }
    }
    let text = sanitize_text(&cell.text);
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|part| {
            vec![TextRun {
                text: part.to_string(),
                font_name: cell.font_name.clone(),
                font_size: cell.font_size,
                bold: cell.bold,
                italic: cell.italic,
                color: cell.color.clone(),
                ..TextRun::default()
            }]
        })
        .collect()
}
