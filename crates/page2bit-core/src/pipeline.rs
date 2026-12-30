//! Conversion facade mirroring `convert.py`: parse, convert, detect.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use page2bit_render::model::{Document, Page};
use page2bit_render::{
    docx::render_docx_mode_bytes, markdown::render_markdown, pptx::render_pptx_bytes,
    xlsx::render_xlsx_bytes,
};
use serde::Serialize;

use crate::engines::{available_engines, resolve_engine, validate_engine_name};
use crate::error::{ErrorKind, PdftoallError, Result};
use crate::image_input::{image_page_count, image_to_document, is_image_file};
use crate::unidoc::parse_unidoc;

pub use crate::image_input::is_supported_input_name as is_supported_name;
pub use crate::libreoffice::convert_with_libreoffice;

pub const SUPPORTED: [&str; 4] = ["docx", "pptx", "xlsx", "md"];

pub fn normalize_format(value: &str) -> String {
    let name = value.trim().to_lowercase();
    let name = name.trim_start_matches('.');
    if name == "markdown" || name == "mdown" {
        "md".to_string()
    } else {
        name.to_string()
    }
}

pub type ProgressFn<'a> = dyn FnMut(f64, &str) + 'a;
pub type ProgressRef<'a> = Option<&'a mut ProgressFn<'a>>;

pub struct ConvertOptions<'a> {
    pub formats: &'a [String],
    pub engine: &'a str,
    pub stem: Option<&'a str>,
    pub docx_mode: &'a str,
    pub progress: ProgressRef<'a>,
    pub cancel: Option<&'a dyn Fn() -> bool>,
}

fn check_cancel(cancel: Option<&dyn Fn() -> bool>) -> Result<()> {
    if let Some(cancel) = cancel {
        if cancel() {
            return Err(PdftoallError::cancelled());
        }
    }
    Ok(())
}

fn report(progress: &mut ProgressRef<'_>, fraction: f64, stage: &str) {
    if let Some(callback) = progress.as_deref_mut() {
        callback(fraction.clamp(0.0, 1.0), stage);
    }
}

/// Parse a PDF or image into the shared Document model.
pub fn parse(src: &str, engine: &str) -> Result<Document> {
    if !Path::new(src).is_file() {
        return Err(PdftoallError::input(format!(
            "[Errno 2] No such file or directory: '{src}'"
        )));
    }
    if is_image_file(src) {
        let mut selected = engine.to_string();
        if selected == "auto" {
            selected = resolve_engine("auto", src)?;
        }
        match selected.as_str() {
            "unidoc" => match parse_unidoc(src) {
                Ok(doc) => Ok(doc),
                Err(err) if matches!(err.kind, ErrorKind::Input | ErrorKind::Engine) => Err(err),
                Err(err) => Err(PdftoallError::input(err.message)),
            },
            "native" => image_to_document(src),
            other => {
                validate_engine_name(other)?;
                Err(PdftoallError::engine(format!("unknown engine '{other}'")))
            }
        }
    } else {
        let resolved = resolve_engine(engine, src)?;
        validate_engine_name(&resolved)?;
        match resolved.as_str() {
            // `native` PDFs use the built-in UniDoc pipeline in the Rust port:
            // the Python pdfplumber diagnostic parser is not part of the product.
            "unidoc" | "native" => parse_unidoc(src),
            "auto" => resolve_engine("auto", src).and_then(|name| match name.as_str() {
                "unidoc" => parse_unidoc(src),
                _ => Err(PdftoallError::engine(format!("unknown engine '{name}'"))),
            }),
            other => Err(PdftoallError::engine(format!(
                "unknown engine '{other}'; known: native, unidoc, auto"
            ))),
        }
    }
}

fn file_stem(src: &str) -> String {
    Path::new(src)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Convert a PDF/image into DOCX/PPTX/XLSX/Markdown; returns `(format, path)`
/// pairs in the requested order.
pub fn convert(
    src: &str,
    out_dir: Option<&str>,
    mut options: ConvertOptions<'_>,
) -> Result<Vec<(String, String)>> {
    let mut formats: Vec<String> = Vec::new();
    for raw in options.formats {
        let fmt = normalize_format(raw);
        if fmt.is_empty() {
            continue;
        }
        if !SUPPORTED.contains(&fmt.as_str()) {
            return Err(PdftoallError::value(format!(
                "unsupported target '{fmt}'; supported: {}",
                SUPPORTED.join(", ")
            )));
        }
        if !formats.contains(&fmt) {
            formats.push(fmt);
        }
    }
    if formats.is_empty() {
        return Err(PdftoallError::value("no target formats requested"));
    }
    let raw_mode = options.docx_mode.trim();
    let docx_mode = if raw_mode.is_empty() {
        "layout".to_string()
    } else {
        raw_mode.to_lowercase()
    };
    if docx_mode != "layout" && docx_mode != "flow" {
        return Err(PdftoallError::value(format!(
            "unknown DOCX layout mode '{docx_mode}'; supported: layout, flow"
        )));
    }
    check_cancel(options.cancel)?;
    report(&mut options.progress, 0.0, "parse");
    let doc = parse(src, options.engine)?;
    check_cancel(options.cancel)?;
    report(&mut options.progress, 0.4, "parsed");

    let out_dir_path: PathBuf = match out_dir {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => {
            let abs = Path::new(src);
            let absolute = if abs.is_absolute() {
                abs.to_path_buf()
            } else {
                env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(abs)
            };
            absolute
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        }
    };
    fs::create_dir_all(&out_dir_path).map_err(|err| PdftoallError::io(err.to_string()))?;
    let stem = options
        .stem
        .map(str::to_string)
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| file_stem(src));
    let mut results: Vec<(String, String)> = Vec::with_capacity(formats.len());
    let total = formats.len() as f64;
    for (index, fmt) in formats.iter().enumerate() {
        check_cancel(options.cancel)?;
        report(
            &mut options.progress,
            0.4 + 0.6 * index as f64 / total,
            &format!("render {fmt}"),
        );
        let target = out_dir_path.join(format!("{stem}.{fmt}"));
        let target_str = target.to_string_lossy().into_owned();
        match fmt.as_str() {
            "docx" => {
                let bytes = if docx_mode == "flow"
                    && crate::word_positions::needs_word_positions(&doc)
                {
                    let mut render_doc = doc.clone();
                    let source = render_doc.source.clone();
                    crate::word_positions::attach_word_positions(&mut render_doc, &source);
                    render_docx_mode_bytes(&render_doc, &docx_mode).map_err(PdftoallError::value)?
                } else {
                    render_docx_mode_bytes(&doc, &docx_mode).map_err(PdftoallError::value)?
                };
                fs::write(&target, bytes).map_err(|err| PdftoallError::io(err.to_string()))?;
            }
            "pptx" => {
                let bytes = render_pptx_bytes(&doc, true).map_err(PdftoallError::value)?;
                fs::write(&target, bytes).map_err(|err| PdftoallError::io(err.to_string()))?;
            }
            "xlsx" => {
                let bytes = render_xlsx_bytes(&doc).map_err(PdftoallError::value)?;
                fs::write(&target, bytes).map_err(|err| PdftoallError::io(err.to_string()))?;
            }
            "md" => {
                let text = render_markdown(&doc);
                fs::write(&target, text.as_bytes())
                    .map_err(|err| PdftoallError::io(err.to_string()))?;
            }
            other => {
                return Err(PdftoallError::value(format!(
                    "unsupported target '{other}'; supported: {}",
                    SUPPORTED.join(", ")
                )))
            }
        }
        results.push((fmt.clone(), target_str));
        check_cancel(options.cancel)?;
        report(
            &mut options.progress,
            0.4 + 0.6 * (index + 1) as f64 / total,
            &format!("rendered {fmt}"),
        );
    }
    report(&mut options.progress, 1.0, "done");
    Ok(results)
}

fn page_char_count(page: &Page) -> usize {
    let mut parts: Vec<String> = Vec::new();
    for block in &page.blocks {
        if block.kind == "table" {
            if let Some(table) = &block.table {
                for row in &table.rows {
                    parts.push(row.join("\t"));
                }
                continue;
            }
        }
        if !block.text.is_empty() {
            parts.push(block.text.clone());
        }
    }
    parts.join("\n").chars().count()
}

pub fn document_char_count(doc: &Document) -> usize {
    doc.pages.iter().map(page_char_count).sum()
}

pub fn table_count(doc: &Document) -> usize {
    doc.pages
        .iter()
        .flat_map(|page| page.blocks.iter())
        .filter(|block| block.kind == "table" && block.table.is_some())
        .count()
}

/// True for born-digital form/table pages whose layout is a big merged grid.
pub fn has_dominant_merged_table(doc: &Document) -> bool {
    for page in &doc.pages {
        let page_w = page.width;
        let page_h = page.height;
        if page_w <= 0.0 || page_h <= 0.0 {
            continue;
        }
        for block in &page.blocks {
            let table = match &block.table {
                Some(table) if block.kind == "table" && !table.rows.is_empty() => table,
                _ => continue,
            };
            let bbox = table.bbox.unwrap_or(block.bbox);
            let width = bbox[2] - bbox[0];
            let height = bbox[3] - bbox[1];
            if width < 0.80 * page_w || height < 0.25 * page_h {
                continue;
            }
            let merged = table
                .cells
                .iter()
                .flatten()
                .flatten()
                .any(|cell| cell.rowspan.max(1) > 1 || cell.colspan.max(1) > 1);
            if merged {
                return true;
            }
        }
    }
    false
}

/// Count text columns from vertical whitespace valleys in line occupancy.
pub fn detect_column_count(doc: &Document) -> usize {
    let mut best_columns = 1usize;
    for page in &doc.pages {
        let width = page.width;
        let height = page.height;
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        let boxes: Vec<[f64; 4]> = page
            .blocks
            .iter()
            .filter(|block| block.kind == "table")
            .map(|block| block.bbox)
            .collect();
        // UniDoc does not emit per-word boxes, so split each visual line into
        // word spans proportionally to character counts. Page-level occupancy
        // of these spans reproduces the word projection used by `detect()`.
        let mut words: Vec<(f64, f64, f64)> = Vec::new();
        for block in &page.blocks {
            if block.kind == "table" {
                continue;
            }
            for line in &block.lines {
                let bbox = line.bbox;
                let cy = (bbox[1] + bbox[3]) / 2.0;
                if !(0.08 * height..=0.92 * height).contains(&cy) {
                    continue;
                }
                let parts: Vec<&str> = line.text.split_whitespace().collect();
                if parts.is_empty() {
                    continue;
                }
                let weights: Vec<f64> = parts
                    .iter()
                    .map(|word| word.chars().count() as f64)
                    .collect();
                let total_weight: f64 =
                    weights.iter().sum::<f64>() + 0.5 * parts.len().saturating_sub(1) as f64;
                if total_weight <= 0.0 {
                    continue;
                }
                let x0 = bbox[0];
                let line_width = bbox[2] - bbox[0];
                let mut cursor = 0.0f64;
                for weight in &weights {
                    let wx0 = x0 + line_width * cursor / total_weight;
                    cursor += *weight + 0.5;
                    let wx1 = x0 + line_width * cursor / total_weight;
                    let cx = (wx0 + wx1) / 2.0;
                    if boxes.iter().any(|table| {
                        table[0] - 1.0 <= cx
                            && cx <= table[2] + 1.0
                            && table[1] - 1.0 <= cy
                            && cy <= table[3] + 1.0
                    }) {
                        continue;
                    }
                    words.push((wx0, wx1, cx));
                }
            }
        }
        if words.len() < 20 {
            continue;
        }
        let bins = 100usize;
        let mut occupancy = vec![0i32; bins];
        let mut centers: Vec<f64> = Vec::with_capacity(words.len());
        for (wx0, wx1, cx) in &words {
            let start_bin = ((*wx0 / width * bins as f64) as i32).max(0) as usize;
            let end_bin = ((*wx1 / width * bins as f64) as i32).min(bins as i32 - 1);
            if end_bin >= start_bin as i32 {
                let end = (end_bin as usize).min(bins - 1);
                if start_bin <= end {
                    for slot in &mut occupancy[start_bin..=end] {
                        *slot += 1;
                    }
                }
            }
            centers.push(*cx);
        }
        let peak = occupancy.iter().copied().max().unwrap_or(0);
        if peak == 0 {
            continue;
        }
        let threshold = 2.0f64.max(0.25 * peak as f64);
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut start: Option<usize> = None;
        let mut extended = occupancy.clone();
        extended.push(0);
        for (position, raw_value) in extended.iter().enumerate() {
            let value = *raw_value as f64;
            if value >= threshold && start.is_none() {
                start = Some(position);
            } else if value < threshold {
                if let Some(begin) = start.take() {
                    runs.push((begin, position - 1));
                }
            }
        }
        let mut column_counts: Vec<usize> = Vec::new();
        for (start_bin, end_bin) in runs {
            if end_bin - start_bin + 1 < 3 {
                continue;
            }
            let count = centers
                .iter()
                .filter(|center| {
                    let pos = **center / width * bins as f64;
                    start_bin as f64 <= pos && pos <= end_bin as f64
                })
                .count();
            if count >= 5 {
                column_counts.push(count);
            }
        }
        if column_counts.len() >= 2 {
            let largest = *column_counts.iter().max().unwrap_or(&0);
            let kept = column_counts
                .iter()
                .filter(|count| **count as f64 >= 0.3 * largest as f64)
                .count();
            if kept >= 2 {
                best_columns = best_columns.max(kept);
            }
        }
    }
    best_columns
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DetectInfo {
    pub pages: usize,
    pub chars: usize,
    pub tables: usize,
    pub scanned: bool,
    pub columns: usize,
    pub multi_column: bool,
    pub dominant_merged_table: bool,
    pub recommended_engine: String,
}

/// Cheap pre-flight: inspect a PDF or image before conversion.
pub fn detect(path: &str) -> Result<DetectInfo> {
    if !Path::new(path).is_file() {
        return Err(PdftoallError::input(format!(
            "[Errno 2] No such file or directory: '{path}'"
        )));
    }
    if is_image_file(path) {
        let pages = image_page_count(path)?;
        return Ok(DetectInfo {
            pages,
            chars: 0,
            tables: 0,
            scanned: true,
            columns: 1,
            multi_column: false,
            dominant_merged_table: false,
            recommended_engine: "unidoc".to_string(),
        });
    }
    let doc = parse_unidoc(path)?;
    let dominant_merged_table = !doc.scanned && has_dominant_merged_table(&doc);
    let mut columns = if doc.scanned {
        1
    } else {
        detect_column_count(&doc)
    };
    if dominant_merged_table {
        columns = 1;
    }
    Ok(DetectInfo {
        pages: doc.pages.len(),
        chars: document_char_count(&doc),
        tables: table_count(&doc),
        scanned: doc.scanned,
        columns,
        multi_column: columns >= 2,
        dominant_merged_table,
        recommended_engine: "unidoc".to_string(),
    })
}

/// Engines snapshot helper re-exported for API/CLI.
pub fn engines_snapshot() -> crate::engines::Engines {
    available_engines()
}
