//! UniDoc engine adapter: runs `unidoc-engine parse <path> --json` and maps
//! the `pdftoall-document/1` JSON contract into the shared Document model.

use std::env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use page2bit_render::model::{
    sanitize_text, Block, Document, ImageAsset, Page, Table, TableCell, TextLine, TextRun,
};
use serde_json::Value;

use crate::engines::which;
use crate::error::{PdftoallError, Result};
use crate::unidoc_pack;

pub const UNIDOC_SCHEMA: &str = "pdftoall-document/1";
pub const UNIDOC_TIMEOUT_DEFAULT: f64 = 600.0;
const BLOCK_KINDS: [&str; 7] = [
    "heading",
    "paragraph",
    "bullet",
    "table",
    "caption",
    "image",
    "footer",
];

/// Locate the standalone Rust `unidoc-engine` binary.
///
/// Order: explicit `UNIDOC_ENGINE_BIN`, the app-installed UniDoc pack
/// directory, PATH, then next to the running executable.
pub fn unidoc_bin() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("UNIDOC_ENGINE_BIN") {
        let explicit = explicit.trim();
        if !explicit.is_empty() && Path::new(explicit).is_file() {
            return Some(PathBuf::from(explicit));
        }
    }
    if let Some(installed) = unidoc_pack::unidoc_engine_path() {
        if Path::new(&installed).is_file() {
            return Some(PathBuf::from(installed));
        }
    }
    for name in ["unidoc-engine", "unidoc-engine.exe"] {
        if let Some(found) = which(name) {
            return Some(found);
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(base) = exe.parent() {
            for name in ["unidoc-engine.exe", "unidoc-engine"] {
                let candidate = base.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn unidoc_timeout() -> f64 {
    let raw = env::var("UNIDOC_TIMEOUT").unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() {
        return UNIDOC_TIMEOUT_DEFAULT;
    }
    match raw.parse::<f64>() {
        Ok(value) if value.is_finite() && value > 0.0 => value,
        _ => UNIDOC_TIMEOUT_DEFAULT,
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(text) => format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'")),
        other => other.to_string(),
    }
}

fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|v| v != 0.0).unwrap_or(true),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

fn string_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}

fn string_field(object: &serde_json::Map<String, Value>, key: &str) -> String {
    match object.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(value) if !python_truthy(value) => String::new(),
        Some(value) => string_value(value),
    }
}

fn bool_field(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    object.get(key).map(python_truthy).unwrap_or(false)
}

fn float_value(value: Option<&Value>, what: &str) -> Result<f64> {
    let value = match value {
        None | Some(Value::Null) => return Ok(0.0),
        Some(Value::String(text)) if text.is_empty() => return Ok(0.0),
        Some(value) => value,
    };
    let number = match value {
        Value::Number(number) => number
            .as_f64()
            .ok_or_else(|| PdftoallError::engine(format!("invalid unidoc {what}: {value}")))?,
        Value::String(text) => text.trim().parse::<f64>().map_err(|_| {
            PdftoallError::engine(format!("invalid unidoc {what}: {}", py_repr(value)))
        })?,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        other => {
            return Err(PdftoallError::engine(format!(
                "invalid unidoc {what}: {}",
                py_repr(other)
            )))
        }
    };
    if !number.is_finite() {
        return Err(PdftoallError::engine(format!(
            "invalid unidoc {what}: non-finite value"
        )));
    }
    Ok(number)
}

fn float_field(object: &serde_json::Map<String, Value>, key: &str, what: &str) -> Result<f64> {
    float_value(object.get(key), what)
}

fn int_value(value: Option<&Value>, default: i64, what: &str, minimum: Option<i64>) -> Result<i64> {
    let number: f64 = match value {
        None | Some(Value::Null) => default as f64,
        Some(Value::String(text)) if text.is_empty() => default as f64,
        Some(value) => match value {
            Value::Number(number) => number
                .as_f64()
                .ok_or_else(|| PdftoallError::engine(format!("invalid unidoc {what}: {value}")))?,
            Value::String(text) => text.trim().parse::<f64>().map_err(|_| {
                PdftoallError::engine(format!("invalid unidoc {what}: {}", py_repr(value)))
            })?,
            Value::Bool(flag) => {
                if *flag {
                    1.0
                } else {
                    0.0
                }
            }
            other => {
                return Err(PdftoallError::engine(format!(
                    "invalid unidoc {what}: {}",
                    py_repr(other)
                )))
            }
        },
    };
    if !number.is_finite() {
        return Err(PdftoallError::engine(format!(
            "invalid unidoc {what}: non-finite value"
        )));
    }
    if number < i64::MIN as f64 || number > i64::MAX as f64 {
        return Err(PdftoallError::engine(format!(
            "invalid unidoc {what}: out of range"
        )));
    }
    let mut result = number.trunc() as i64;
    if let Some(minimum) = minimum {
        if result < minimum {
            result = minimum;
        }
    }
    Ok(result)
}

fn bbox_value(value: Option<&Value>, what: &str) -> Result<[f64; 4]> {
    match value {
        None | Some(Value::Null) => Ok([0.0, 0.0, 0.0, 0.0]),
        Some(Value::Array(items)) if items.len() == 4 => {
            let mut coords = [0.0f64; 4];
            for (index, item) in items.iter().enumerate() {
                match float_value(Some(item), what) {
                    Ok(coord) => coords[index] = coord,
                    Err(err) if err.message.contains("non-finite") => {
                        return Err(PdftoallError::engine(
                            "invalid unidoc bbox: non-finite value",
                        ))
                    }
                    Err(_) => {
                        return Err(PdftoallError::engine(format!(
                            "invalid unidoc bbox: {}",
                            py_repr(value.unwrap())
                        )))
                    }
                }
            }
            Ok(coords)
        }
        Some(other) => Err(PdftoallError::engine(format!(
            "invalid unidoc {what}: {}",
            py_repr(other)
        ))),
    }
}

fn optional_bbox(value: Option<&Value>) -> Result<Option<[f64; 4]>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => Ok(Some(bbox_value(Some(value), "bbox")?)),
    }
}

fn run_from_value(raw: &Value) -> Result<TextRun> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc text run"))?;
    Ok(TextRun {
        text: sanitize_text(&string_field(object, "text")),
        font_name: sanitize_text(&string_field(object, "font_name")),
        font_size: float_field(object, "font_size", "font_size")?,
        bold: bool_field(object, "bold"),
        italic: bool_field(object, "italic"),
        underline: bool_field(object, "underline"),
        color: sanitize_text(&string_field(object, "color")),
        rise: 0.0,
    })
}

fn runs_from_value(value: Option<&Value>) -> Result<Vec<TextRun>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(run_from_value).collect(),
        Some(_) => Ok(Vec::new()),
    }
}

fn line_from_value(raw: &Value) -> Result<TextLine> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc text line"))?;
    Ok(TextLine {
        text: sanitize_text(&string_field(object, "text")),
        bbox: bbox_value(object.get("bbox"), "bbox")?,
        baseline: float_field(object, "baseline", "baseline")?,
        marker_body_x: float_field(object, "marker_body_x", "marker_body_x")?,
        tab_stops: Vec::new(),
        word_boxes: Vec::new(),
        font_size: float_field(object, "font_size", "font_size")?,
        font_name: sanitize_text(&string_field(object, "font_name")),
        bold: bool_field(object, "bold"),
        italic: bool_field(object, "italic"),
        color: sanitize_text(&string_field(object, "color")),
        runs: runs_from_value(object.get("runs"))?,
    })
}

fn image_from_value(raw: &Value) -> Result<ImageAsset> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc image"))?;
    let encoded = match object.get("data_b64") {
        Some(Value::String(text)) => text,
        Some(Value::Null) | None => "",
        Some(_) => {
            return Err(PdftoallError::engine(
                "invalid unidoc image data: expected a base64 string",
            ))
        }
    };
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| PdftoallError::engine(format!("invalid unidoc image data: {err}")))?;
    let ext = match object.get("ext") {
        None | Some(Value::Null) => "png".to_string(),
        Some(value) if !python_truthy(value) => "png".to_string(),
        Some(value) => sanitize_text(&string_value(value)),
    };
    let width = int_value(object.get("width"), 0, "image width", None)?;
    let height = int_value(object.get("height"), 0, "image height", None)?;
    Ok(ImageAsset {
        data,
        ext,
        width: width.max(0) as u32,
        height: height.max(0) as u32,
    })
}

fn cell_from_value(raw: &Value) -> Result<TableCell> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc table cell"))?;
    Ok(TableCell {
        text: sanitize_text(&string_field(object, "text")),
        bbox: optional_bbox(object.get("bbox"))?,
        rowspan: int_value(object.get("rowspan"), 1, "rowspan", Some(1))?.max(0) as u32,
        colspan: int_value(object.get("colspan"), 1, "colspan", Some(1))?.max(0) as u32,
        fill: sanitize_text(&string_field(object, "fill")),
        color: sanitize_text(&string_field(object, "color")),
        font_name: sanitize_text(&string_field(object, "font_name")),
        font_size: float_field(object, "font_size", "font_size")?,
        bold: bool_field(object, "bold"),
        italic: bool_field(object, "italic"),
        align: sanitize_text(&string_field(object, "align")),
        pad_left: float_field(object, "pad_left", "pad_left")?,
        pad_right: float_field(object, "pad_right", "pad_right")?,
        pad_top: float_field(object, "pad_top", "pad_top")?,
        pad_bottom: float_field(object, "pad_bottom", "pad_bottom")?,
        valign: sanitize_text(&string_field(object, "valign")),
        line_pitch: float_field(object, "line_pitch", "line_pitch")?,
        rotation: float_field(object, "rotation", "rotation")?,
        runs: runs_from_value(object.get("runs"))?,
        text_top_offset: 0.0,
        line_word_boxes: Vec::new(),
    })
}

fn table_from_value(raw: &Value) -> Result<Table> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc table"))?;
    let mut rows: Vec<Vec<String>> = Vec::new();
    if let Some(Value::Array(raw_rows)) = object.get("rows") {
        for row in raw_rows {
            if let Value::Array(cells) = row {
                rows.push(
                    cells
                        .iter()
                        .map(|cell| sanitize_text(&string_value(cell)))
                        .collect(),
                );
            }
        }
    }
    let mut cells: Vec<Vec<Option<TableCell>>> = Vec::new();
    if let Some(Value::Array(raw_rows)) = object.get("cells") {
        for row in raw_rows {
            if let Value::Array(raw_cells) = row {
                let mut out_row = Vec::with_capacity(raw_cells.len());
                for cell in raw_cells {
                    if matches!(cell, Value::Null) {
                        out_row.push(None);
                    } else {
                        out_row.push(Some(cell_from_value(cell)?));
                    }
                }
                cells.push(out_row);
            }
        }
    }
    let mut col_edges = Vec::new();
    if let Some(Value::Array(items)) = object.get("col_edges") {
        for edge in items {
            col_edges.push(float_value(Some(edge), "col_edges")?);
        }
    }
    let mut row_edges = Vec::new();
    if let Some(Value::Array(items)) = object.get("row_edges") {
        for edge in items {
            row_edges.push(float_value(Some(edge), "row_edges")?);
        }
    }
    Ok(Table {
        rows,
        bbox: optional_bbox(object.get("bbox"))?,
        col_edges,
        row_edges,
        cells,
        border_color: sanitize_text(&string_field(object, "border_color")),
        border_width: float_field(object, "border_width", "border_width")?,
    })
}

fn block_from_value(raw: &Value) -> Result<Block> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc block"))?;
    let kind_value = match object.get("kind") {
        None => return Err(PdftoallError::engine("invalid unidoc block: missing kind")),
        Some(value) => value,
    };
    let kind = match kind_value.as_str() {
        Some(kind) if BLOCK_KINDS.contains(&kind) => kind.to_string(),
        _ => {
            return Err(PdftoallError::engine(format!(
                "unsupported unidoc block kind '{}'",
                string_value(kind_value)
            )))
        }
    };
    if let Some(raw_ocr_line) = object.get("ocr_line") {
        match raw_ocr_line {
            Value::Bool(false) | Value::Null => {}
            Value::Bool(true) => {
                return Err(PdftoallError::engine(
                    "invalid unidoc contract: block.ocr_line must never be true",
                ))
            }
            other => {
                return Err(PdftoallError::engine(format!(
                    "invalid unidoc ocr_line: {}",
                    py_repr(other)
                )))
            }
        }
    }
    let table = match object.get("table") {
        Some(value @ Value::Object(_)) => Some(table_from_value(value)?),
        _ => None,
    };
    let image = match object.get("image") {
        Some(value @ Value::Object(_)) => Some(image_from_value(value)?),
        _ => None,
    };
    let mut lines = Vec::new();
    if let Some(Value::Array(items)) = object.get("lines") {
        for item in items {
            lines.push(line_from_value(item)?);
        }
    }
    Ok(Block {
        kind,
        text: sanitize_text(&string_field(object, "text")),
        bbox: bbox_value(object.get("bbox"), "bbox")?,
        level: int_value(object.get("level"), 0, "level", None)? as i32,
        font_size: float_field(object, "font_size", "font_size")?,
        bold: bool_field(object, "bold"),
        table,
        marker: sanitize_text(&string_field(object, "marker")),
        image,
        font_name: sanitize_text(&string_field(object, "font_name")),
        italic: bool_field(object, "italic"),
        color: sanitize_text(&string_field(object, "color")),
        align: sanitize_text(&string_field(object, "align")),
        background: sanitize_text(&string_field(object, "background")),
        lines,
        runs: runs_from_value(object.get("runs"))?,
        marker_bbox: optional_bbox(object.get("marker_bbox"))?,
        marker_body_bbox: optional_bbox(object.get("marker_body_bbox"))?,
        marker_font: sanitize_text(&string_field(object, "marker_font")),
        marker_size: float_field(object, "marker_size", "marker_size")?,
        rotation: float_field(object, "rotation", "rotation")?,
        ocr_line: false,
        space_before: float_field(object, "space_before", "space_before")?,
        space_after: float_field(object, "space_after", "space_after")?,
        first_line_indent: float_field(object, "first_line_indent", "first_line_indent")?,
        tab_stop: float_field(object, "tab_stop", "tab_stop")?,
    })
}

fn page_from_value(raw: &Value, fallback_number: i64) -> Result<Page> {
    let object = raw
        .as_object()
        .ok_or_else(|| PdftoallError::engine("invalid unidoc page"))?;
    let number = match object.get("number") {
        Some(value) if python_truthy(value) => {
            int_value(Some(value), fallback_number, "page number", None)?
        }
        _ => fallback_number,
    };
    let mut blocks = Vec::new();
    if let Some(Value::Array(items)) = object.get("blocks") {
        for item in items {
            blocks.push(block_from_value(item)?);
        }
    }
    let mut furniture = Vec::new();
    if let Some(Value::Array(items)) = object.get("furniture") {
        for item in items {
            furniture.push(block_from_value(item)?);
        }
    }
    let background = match object.get("background") {
        Some(value @ Value::Object(_)) => Some(image_from_value(value)?),
        _ => None,
    };
    Ok(Page {
        number: number.max(0) as usize,
        width: float_field(object, "width", "page width")?,
        height: float_field(object, "height", "page height")?,
        blocks,
        furniture,
        background,
    })
}

/// Map the `pdftoall-document/1` JSON contract from unidoc-engine to our model.
pub fn document_from_unidoc_payload(payload: &Value) -> Result<Document> {
    let object = payload.as_object().ok_or_else(|| {
        PdftoallError::engine("unsupported unidoc schema: payload is not an object")
    })?;
    let schema = match object.get("schema") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => string_value(other),
        None => String::new(),
    };
    if schema != UNIDOC_SCHEMA {
        return Err(PdftoallError::engine(format!(
            "unsupported unidoc schema '{schema}'"
        )));
    }
    let mut pages = Vec::new();
    if let Some(Value::Array(items)) = object.get("pages") {
        for (index, page) in items.iter().enumerate() {
            pages.push(page_from_value(page, (index + 1) as i64)?);
        }
    }
    let source = match object.get("source") {
        None | Some(Value::Null) => String::new(),
        Some(value) if !python_truthy(value) => String::new(),
        Some(value) => string_value(value),
    };
    Ok(Document {
        pages,
        source,
        engine: "unidoc".to_string(),
        title: sanitize_text(&string_field(object, "title")),
        scanned: bool_field(object, "scanned"),
    })
}

fn format_g(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn last_chars(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        text.to_string()
    } else {
        chars[chars.len() - max..].iter().collect()
    }
}

fn error_text(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("error:")
        .map(str::trim)
        .unwrap_or(trimmed);
    stripped.to_string()
}

struct CommandOutput {
    status_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

fn run_with_timeout(mut command: Command, timeout: Duration) -> std::io::Result<CommandOutput> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let stderr_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break Some(status),
            None => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(CommandOutput {
        status_code: status.and_then(|status| status.code()),
        stdout,
        stderr,
        timed_out,
    })
}

/// Run `unidoc-engine parse <path> --json` and decode the JSON contract.
pub fn parse_unidoc(path: &str) -> Result<Document> {
    let binary = unidoc_bin().ok_or_else(|| {
        PdftoallError::engine(
            "unidoc engine binary not found: it is downloaded automatically when the \
             desktop app starts; set UNIDOC_ENGINE_BIN to override",
        )
    })?;
    let timeout = unidoc_timeout();
    let mut command = Command::new(&binary);
    command.args(["parse", path, "--json"]);
    let output = match run_with_timeout(command, Duration::from_secs_f64(timeout.max(0.001))) {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error().is_some() => {
            return Err(PdftoallError::engine(format!(
                "unidoc engine failed to start: {err}"
            )))
        }
        Err(err) => {
            return Err(PdftoallError::engine(format!(
                "unidoc engine failed to start: {err}"
            )))
        }
    };
    if output.timed_out {
        return Err(PdftoallError::engine(format!(
            "unidoc engine timed out after {}s",
            format_g(timeout)
        )));
    }
    if output.status_code != Some(0) {
        let stderr = error_text(&output.stderr);
        if output.status_code == Some(2) {
            let detail = if stderr.is_empty() {
                "unidoc rejected the input file (exit 2)".to_string()
            } else {
                last_chars(&stderr, 800)
            };
            return Err(PdftoallError::input(detail));
        }
        return Err(PdftoallError::engine(format!(
            "unidoc failed (exit {}): {}",
            output
                .status_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into()),
            last_chars(&stderr, 800)
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let payload: Value = serde_json::from_str(&stdout)
        .map_err(|err| PdftoallError::engine(format!("unidoc returned invalid JSON: {err}")))?;
    let mut document = document_from_unidoc_payload(&payload)?;
    if document.source.is_empty() || !Path::new(&document.source).is_file() {
        document.source = path.to_string();
    }
    Ok(document)
}
