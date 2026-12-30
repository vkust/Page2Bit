//! Local HTTP API compatible with `src/pdftoall/api.py`.
//!
//! Runs on 127.0.0.1 only: documents never leave the machine. Small
//! dependency-free HTTP/1.1 server (one request per connection) so the Tauri
//! sidecar can be a single Rust binary.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Map, Value};

use page2bit_core::engines::available_engines;
use page2bit_core::error::{ErrorKind, PdftoallError};
use page2bit_core::image_input::is_supported_input_name;
use page2bit_core::libreoffice::convert_with_libreoffice;
use page2bit_core::pipeline::{convert, detect, normalize_format, ConvertOptions, SUPPORTED};
use page2bit_core::unidoc_pack::{
    install_unidoc_pack, remove_unidoc_pack, unidoc_status, PackProgress,
};
use page2bit_core::VERSION;

use crate::jobs::JobManager;

pub struct ApiState {
    pub jobs: JobManager,
    pack_lock: Mutex<()>,
}

impl ApiState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            jobs: JobManager::new(),
            pack_lock: Mutex::new(()),
        })
    }
}

impl Default for ApiState {
    fn default() -> Self {
        Self {
            jobs: JobManager::new(),
            pack_lock: Mutex::new(()),
        }
    }
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn json(status: u16, value: &Value) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| b"null".to_vec());
        Self {
            status,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body,
        }
    }

    fn detail(status: u16, detail: impl Into<String>) -> Self {
        Self::json(status, &json!({"detail": detail.into()}))
    }

    fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_string(), content_type.to_string())],
            body,
        }
    }

    fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn with_header(mut self, name: &str, value: String) -> Self {
        self.headers.push((name.to_string(), value));
        self
    }
}

#[derive(Debug, Clone)]
struct FormPart {
    name: String,
    filename: Option<String>,
    data: Vec<u8>,
}

#[derive(Debug, Default)]
struct FormData {
    fields: Vec<(String, String)>,
    files: Vec<FormPart>,
}

impl FormData {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn files_named(&self, name: &str) -> Vec<&FormPart> {
        self.files.iter().filter(|part| part.name == name).collect()
    }
}

fn percent_decode_input(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hi = (bytes[index + 1] as char).to_digit(16);
                let lo = (bytes[index + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push(((hi << 4) | lo) as u8);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_decode_strict(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push(((hi << 4) | lo) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find_subslice(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() || haystack.len() - from < needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

fn parse_disposition(value: &str) -> (Option<String>, Option<String>) {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in value.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            current.push(ch);
        } else if ch == ';' && !in_quotes {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    parts.push(current);
    let mut name = None;
    let mut filename = None;
    for part in parts.iter().skip(1) {
        let (key, raw) = match part.split_once('=') {
            Some(pair) => pair,
            None => continue,
        };
        let key = key.trim().to_lowercase();
        let raw = raw.trim();
        let value = if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
            let inner = &raw[1..raw.len() - 1];
            let mut decoded = String::new();
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        decoded.push(next);
                    }
                } else {
                    decoded.push(ch);
                }
            }
            decoded
        } else {
            raw.to_string()
        };
        match key.as_str() {
            "name" => name = Some(value),
            "filename" => filename = Some(value),
            "filename*" if filename.is_none() => {
                if let Some((_, encoded)) = value.split_once("''") {
                    filename = Some(percent_decode_strict(encoded));
                }
            }
            _ => {}
        }
    }
    (name, filename)
}

fn parse_multipart(body: &[u8], boundary: &str) -> Result<FormData, String> {
    let mut delimiter = b"--".to_vec();
    delimiter.extend_from_slice(boundary.as_bytes());
    let mut form = FormData::default();
    let mut pos = match find_subslice(body, &delimiter, 0) {
        Some(position) => position,
        None => return Err("invalid multipart body".to_string()),
    };
    let mut crlf_marker = b"\r\n--".to_vec();
    crlf_marker.extend_from_slice(boundary.as_bytes());
    let mut lf_marker = b"\n--".to_vec();
    lf_marker.extend_from_slice(boundary.as_bytes());
    loop {
        pos += delimiter.len();
        if body
            .get(pos..)
            .map(|rest| rest.starts_with(b"--"))
            .unwrap_or(false)
        {
            break;
        }
        if body
            .get(pos..)
            .map(|rest| rest.starts_with(b"\r\n"))
            .unwrap_or(false)
        {
            pos += 2;
        } else if body
            .get(pos..)
            .map(|rest| rest.starts_with(b"\n"))
            .unwrap_or(false)
        {
            pos += 1;
        } else {
            return Err("invalid multipart delimiter".to_string());
        }
        let (header_end, header_sep) = match find_subslice(body, b"\r\n\r\n", pos) {
            Some(index) => (index, 4),
            None => match find_subslice(body, b"\n\n", pos) {
                Some(index) => (index, 2),
                None => return Err("invalid multipart headers".to_string()),
            },
        };
        let headers_text = String::from_utf8_lossy(&body[pos..header_end]);
        let data_start = header_end + header_sep;
        let crlf_hit =
            find_subslice(body, &crlf_marker, data_start).map(|index| (index, index + 2));
        let lf_hit = find_subslice(body, &lf_marker, data_start).map(|index| (index, index + 1));
        let (data_end, next_pos) = match (crlf_hit, lf_hit) {
            (Some(a), Some(b)) => {
                if a.0 <= b.0 {
                    a
                } else {
                    b
                }
            }
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return Err("unterminated multipart part".to_string()),
        };
        let data = body[data_start..data_end].to_vec();
        let mut name: Option<String> = None;
        let mut filename: Option<String> = None;
        for line in headers_text.lines() {
            let line = line.trim_end_matches('\r');
            if let Some((key, value)) = line.split_once(':') {
                if key.trim().eq_ignore_ascii_case("content-disposition") {
                    let (parsed_name, parsed_filename) = parse_disposition(value.trim());
                    name = parsed_name;
                    filename = parsed_filename;
                }
            }
        }
        if let Some(name) = name {
            if filename.is_some() {
                form.files.push(FormPart {
                    name,
                    filename,
                    data,
                });
            } else {
                form.fields
                    .push((name, String::from_utf8_lossy(&data).into_owned()));
            }
        }
        pos = next_pos;
    }
    Ok(form)
}

fn parse_form(request: &Request) -> Result<FormData, String> {
    let content_type = request.header("content-type").unwrap_or("");
    let lower = content_type.to_lowercase();
    if lower.starts_with("multipart/form-data") {
        let boundary = content_type
            .split(';')
            .skip(1)
            .find_map(|part| {
                let (key, value) = part.split_once('=')?;
                if key.trim().eq_ignore_ascii_case("boundary") {
                    let value = value.trim();
                    Some(value.trim_matches('"').to_string())
                } else {
                    None
                }
            })
            .ok_or_else(|| "missing multipart boundary".to_string())?;
        parse_multipart(&request.body, &boundary)
    } else if lower.starts_with("application/x-www-form-urlencoded") {
        let text = String::from_utf8_lossy(&request.body);
        let mut form = FormData::default();
        for pair in text.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            form.fields
                .push((percent_decode_input(key), percent_decode_input(value)));
        }
        Ok(form)
    } else if request.body.is_empty() {
        Ok(FormData::default())
    } else {
        Err("unsupported content type".to_string())
    }
}

fn safe_name(name: Option<&str>) -> String {
    let trimmed = name.unwrap_or("").trim();
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let base = if base.is_empty() {
        "input.pdf".to_string()
    } else {
        base
    };
    if is_supported_input_name(&base) {
        base
    } else {
        format!("{base}.pdf")
    }
}

fn py_list(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|item| format!("'{item}'")).collect();
    format!("[{}]", inner.join(", "))
}

fn parse_formats_field(formats: &str) -> std::result::Result<Vec<String>, String> {
    let mut wanted: Vec<String> = Vec::new();
    for part in formats.split(',') {
        if part.trim().is_empty() {
            continue;
        }
        let format = normalize_format(part);
        if !wanted.contains(&format) {
            wanted.push(format);
        }
    }
    if wanted.is_empty() {
        return Err("no target formats requested".to_string());
    }
    let bad: Vec<String> = wanted
        .iter()
        .filter(|format| !SUPPORTED.contains(&format.as_str()))
        .cloned()
        .collect();
    if !bad.is_empty() {
        let supported: Vec<String> = SUPPORTED.iter().map(|item| item.to_string()).collect();
        return Err(format!(
            "unsupported formats: {}; supported: {}",
            py_list(&bad),
            py_list(&supported)
        ));
    }
    Ok(wanted)
}

fn parse_docx_mode_field(mode: &str) -> std::result::Result<String, String> {
    let raw = mode.trim();
    let value = if raw.is_empty() {
        "flow".to_string()
    } else {
        raw.to_lowercase()
    };
    if value != "layout" && value != "flow" {
        return Err(format!(
            "unknown DOCX layout mode '{value}'; supported: layout, flow"
        ));
    }
    Ok(value)
}

fn parse_bool_field(value: &str) -> std::result::Result<bool, String> {
    match value.trim().to_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "y" | "on" => Ok(true),
        "0" | "false" | "f" | "no" | "n" | "off" | "" => Ok(false),
        other => Err(format!("invalid boolean value '{other}'")),
    }
}

fn guess_mime(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".docx") {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    } else if lower.ends_with(".xlsx") {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else if lower.ends_with(".pptx") {
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    } else if lower.ends_with(".md") {
        "text/markdown"
    } else {
        "application/octet-stream"
    }
}

fn content_disposition(filename: &str) -> String {
    if filename.is_ascii() {
        format!("attachment; filename=\"{}\"", filename.replace('"', "\\\""))
    } else {
        let fallback: String = filename
            .chars()
            .map(|ch| {
                if ch.is_ascii() && !ch.is_control() && ch != '"' && ch != '\\' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let encoded: String = filename
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
    }
}

fn zip_files(paths: &[String], bundle: &str) -> Result<(), String> {
    let file = fs::File::create(bundle).map_err(|err| err.to_string())?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for path in paths {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bytes = fs::read(path).map_err(|err| err.to_string())?;
        writer
            .start_file(&name, options)
            .map_err(|err| err.to_string())?;
        writer.write_all(&bytes).map_err(|err| err.to_string())?;
    }
    writer.finish().map_err(|err| err.to_string())?;
    Ok(())
}

fn unidoc_payload() -> Value {
    let status = unidoc_status();
    let mut map = match serde_json::to_value(&status) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    map.insert(
        "engines".to_string(),
        serde_json::to_value(available_engines()).unwrap_or(Value::Null),
    );
    Value::Object(map)
}

fn pack_error_status(err: &PdftoallError) -> u16 {
    match err.kind {
        ErrorKind::PackConfig => 400,
        ErrorKind::Pack | ErrorKind::Io => 502,
        _ => 500,
    }
}

fn pack_action(state: &Arc<ApiState>, install: bool) -> Response {
    let guard = match state.pack_lock.try_lock() {
        Ok(guard) => guard,
        Err(_) => return Response::detail(409, "a UniDoc pack operation is already in progress"),
    };
    let result = if install {
        install_unidoc_pack(None as PackProgress<'_>)
    } else {
        remove_unidoc_pack()
    };
    drop(guard);
    match result {
        Ok(_) => Response::json(200, &unidoc_payload()),
        Err(err) => Response::detail(pack_error_status(&err), err.message),
    }
}

fn detect_response(request: &Request) -> Response {
    let form = match parse_form(request) {
        Ok(form) => form,
        Err(err) => return Response::detail(422, err),
    };
    let files = form.files_named("file");
    let part = match files.first() {
        Some(part) => *part,
        None => return Response::detail(422, "missing file field 'file'"),
    };
    let dir = match tempfile::Builder::new()
        .prefix("pdftoall-detect-")
        .tempdir()
    {
        Ok(dir) => dir,
        Err(err) => return Response::detail(422, err.to_string()),
    };
    let src = dir.path().join(safe_name(part.filename.as_deref()));
    if let Err(err) = fs::write(&src, &part.data) {
        return Response::detail(422, err.to_string());
    }
    let src_str = src.to_string_lossy().into_owned();
    match detect(&src_str) {
        Ok(info) => match serde_json::to_value(info) {
            Ok(value) => Response::json(200, &value),
            Err(err) => Response::detail(422, err.to_string()),
        },
        Err(err) => {
            let status = if err.kind == ErrorKind::Engine {
                501
            } else {
                422
            };
            Response::detail(status, err.message)
        }
    }
}

fn convert_response(request: &Request) -> Response {
    let form = match parse_form(request) {
        Ok(form) => form,
        Err(err) => return Response::detail(422, err),
    };
    let formats_raw = form.field("formats").unwrap_or("docx,pptx,xlsx,md");
    let wanted = match parse_formats_field(formats_raw) {
        Ok(wanted) => wanted,
        Err(err) => return Response::detail(422, err),
    };
    let mode = match parse_docx_mode_field(form.field("docx_mode").unwrap_or("flow")) {
        Ok(mode) => mode,
        Err(err) => return Response::detail(422, err),
    };
    let engine = form.field("engine").unwrap_or("auto").to_string();
    let libreoffice = match parse_bool_field(form.field("libreoffice").unwrap_or("false")) {
        Ok(value) => value,
        Err(err) => return Response::detail(422, err),
    };
    let files = form.files_named("file");
    let part = match files.first() {
        Some(part) => *part,
        None => return Response::detail(422, "missing file field 'file'"),
    };
    let dir = match tempfile::Builder::new().prefix("pdftoall-").tempdir() {
        Ok(dir) => dir,
        Err(err) => return Response::detail(500, err.to_string()),
    };
    let src = dir.path().join(safe_name(part.filename.as_deref()));
    if let Err(err) = fs::write(&src, &part.data) {
        return Response::detail(500, err.to_string());
    }
    let src_str = src.to_string_lossy().into_owned();
    let tmp_str = dir.path().to_string_lossy().into_owned();
    let produced_result: page2bit_core::error::Result<Vec<(String, String)>> = if libreoffice {
        let mut produced = Vec::new();
        for fmt in &wanted {
            match convert_with_libreoffice(&src_str, fmt, Some(&tmp_str)) {
                Ok(path) => produced.push((fmt.clone(), path)),
                Err(err) => return conversion_error_response(err),
            }
        }
        Ok(produced)
    } else {
        convert(
            &src_str,
            Some(&tmp_str),
            ConvertOptions {
                formats: &wanted,
                engine: &engine,
                stem: None,
                docx_mode: &mode,
                progress: None,
                cancel: None,
            },
        )
    };
    let produced = match produced_result {
        Ok(produced) => produced,
        Err(err) => return conversion_error_response(err),
    };
    if produced.len() == 1 {
        let path = &produced[0].1;
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => return Response::detail(500, err.to_string()),
        };
        let filename = std::path::Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "result".to_string());
        Response::bytes(200, guess_mime(path), bytes)
            .with_header("content-disposition", content_disposition(&filename))
    } else {
        let bundle = dir.path().join("pdftoall.zip");
        let bundle_str = bundle.to_string_lossy().into_owned();
        let paths: Vec<String> = produced.iter().map(|(_, path)| path.clone()).collect();
        if let Err(err) = zip_files(&paths, &bundle_str) {
            return Response::detail(500, err);
        }
        let bytes = match fs::read(&bundle) {
            Ok(bytes) => bytes,
            Err(err) => return Response::detail(500, err.to_string()),
        };
        Response::bytes(200, "application/zip", bytes)
            .with_header("content-disposition", content_disposition("pdftoall.zip"))
    }
}

fn conversion_error_response(err: PdftoallError) -> Response {
    let status = match err.kind {
        ErrorKind::Input | ErrorKind::Value => 422,
        ErrorKind::Engine => 501,
        _ => 500,
    };
    Response::detail(status, err.message)
}

fn create_job_response(state: &Arc<ApiState>, request: &Request) -> Response {
    let form = match parse_form(request) {
        Ok(form) => form,
        Err(err) => return Response::detail(422, err),
    };
    let formats_raw = form.field("formats").unwrap_or("docx,pptx,xlsx,md");
    let wanted = match parse_formats_field(formats_raw) {
        Ok(wanted) => wanted,
        Err(err) => return Response::detail(422, err),
    };
    let mode = match parse_docx_mode_field(form.field("docx_mode").unwrap_or("flow")) {
        Ok(mode) => mode,
        Err(err) => return Response::detail(422, err),
    };
    let engine = form.field("engine").unwrap_or("auto").to_string();
    let libreoffice = match parse_bool_field(form.field("libreoffice").unwrap_or("false")) {
        Ok(value) => value,
        Err(err) => return Response::detail(422, err),
    };
    let parts = form.files_named("files");
    if parts.is_empty() {
        return Response::detail(422, "no files uploaded");
    }
    let mut uploads: Vec<(String, Vec<u8>)> = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        let filename = part
            .filename
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("input-{}.pdf", index + 1));
        uploads.push((filename, part.data.clone()));
    }
    match state
        .jobs
        .submit(uploads, &wanted, &engine, libreoffice, &mode)
    {
        Ok(snapshot) => Response::json(202, &snapshot),
        Err(err) => Response::detail(err.http_status(), err.message),
    }
}

fn handle_request(state: &Arc<ApiState>, request: &Request) -> Response {
    let trimmed = request.path.trim_start_matches('/');
    let segments: Vec<&str> = if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('/').collect()
    };
    let method = request.method.as_str();
    match (method, segments.as_slice()) {
        ("OPTIONS", _) => Response::empty(200),
        ("GET", ["health"]) => {
            let engines = available_engines();
            Response::json(
                200,
                &json!({"status": "ok", "version": VERSION, "engines": engines}),
            )
        }
        ("GET", ["unidoc-pack"]) => Response::json(200, &unidoc_payload()),
        ("POST", ["unidoc-pack", "install"]) => pack_action(state, true),
        ("DELETE", ["unidoc-pack"]) => pack_action(state, false),
        ("POST", ["detect"]) => detect_response(request),
        ("POST", ["convert"]) => convert_response(request),
        ("POST", ["jobs"]) => create_job_response(state, request),
        ("GET", ["jobs"]) => {
            let jobs = state.jobs.list_jobs();
            Response::json(200, &Value::Array(jobs))
        }
        ("GET", ["jobs", job_id]) => match state.jobs.get(job_id) {
            Some(snapshot) => Response::json(200, &snapshot),
            None => Response::detail(404, format!("unknown job '{job_id}'")),
        },
        ("POST", ["jobs", job_id, "cancel"]) => match state.jobs.cancel(job_id) {
            Some(snapshot) => Response::json(200, &snapshot),
            None => Response::detail(404, format!("unknown job '{job_id}'")),
        },
        ("GET", ["jobs", job_id, "result"]) => {
            let snapshot = match state.jobs.get(job_id) {
                Some(snapshot) => snapshot,
                None => return Response::detail(404, format!("unknown job '{job_id}'")),
            };
            let status = snapshot
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            if status != "done" {
                return Response::detail(409, format!("job is {status}"));
            }
            let path = match state.jobs.result_path(job_id) {
                Some(path) => path,
                None => return Response::detail(404, "job result is not available"),
            };
            match fs::read(&path) {
                Ok(bytes) => Response::bytes(200, "application/zip", bytes).with_header(
                    "content-disposition",
                    content_disposition(&format!("pdftoall-{job_id}.zip")),
                ),
                Err(err) => Response::detail(404, err.to_string()),
            }
        }
        ("DELETE", ["jobs", job_id]) => {
            if state.jobs.delete(job_id) {
                Response::empty(204)
            } else {
                Response::detail(404, format!("unknown job '{job_id}'"))
            }
        }
        _ => Response::detail(404, "Not Found"),
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        _ => "OK",
    }
}

fn origin_allowed(origin: &str) -> bool {
    if origin == "tauri://localhost" {
        return true;
    }
    let rest = if let Some(rest) = origin.strip_prefix("http://") {
        rest
    } else if let Some(rest) = origin.strip_prefix("https://") {
        rest
    } else {
        return false;
    };
    if rest.contains('/') || rest.contains('@') || rest.contains(' ') {
        return false;
    }
    let (host, port_ok) = match rest.rsplit_once(':') {
        Some((host, port)) => (
            host,
            !port.is_empty() && port.chars().all(|ch| ch.is_ascii_digit()),
        ),
        None => (rest, true),
    };
    port_ok && matches!(host, "localhost" | "127.0.0.1" | "tauri.localhost")
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let peer = stream.try_clone()?;
    let mut reader = BufReader::new(peer);
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    let line_text = String::from_utf8_lossy(&line).trim().to_string();
    let mut parts = line_text.split_whitespace();
    let method = match parts.next() {
        Some(method) => method.to_string(),
        None => return Ok(None),
    };
    let target = parts.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/").to_string();
    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            headers.insert(key.trim().to_lowercase(), value.trim().to_string());
        }
    }
    let expect_continue = headers
        .get("expect")
        .map(|value| value.eq_ignore_ascii_case("100-continue"))
        .unwrap_or(false);
    if expect_continue {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        stream.flush()?;
    }
    let chunked = headers
        .get("transfer-encoding")
        .map(|value| value.to_lowercase().contains("chunked"))
        .unwrap_or(false);
    let mut body: Vec<u8> = Vec::new();
    if chunked {
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&line);
            let size_text = text.trim().split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_text, 16).unwrap_or(0);
            if size == 0 {
                // Consume optional trailer until empty line.
                loop {
                    line.clear();
                    let read = reader.read_until(b'\n', &mut line)?;
                    if read == 0 {
                        break;
                    }
                    let trailer = String::from_utf8_lossy(&line);
                    if trailer.trim().is_empty() {
                        break;
                    }
                }
                break;
            }
            let mut chunk = vec![0u8; size];
            reader.read_exact(&mut chunk)?;
            body.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf);
        }
    } else if let Some(length) = headers
        .get("content-length")
        .and_then(|value| value.trim().parse::<usize>().ok())
    {
        body = vec![0u8; length];
        if length > 0 {
            reader.read_exact(&mut body)?;
        }
    }
    Ok(Some(Request {
        method,
        path,
        headers,
        body,
    }))
}

fn write_response(
    stream: &mut TcpStream,
    origin: Option<&str>,
    method: &str,
    mut response: Response,
) -> std::io::Result<()> {
    if let Some(origin) = origin {
        if origin_allowed(origin) {
            response.headers.push((
                "access-control-allow-origin".to_string(),
                origin.to_string(),
            ));
            if method == "OPTIONS" {
                response
                    .headers
                    .push(("access-control-allow-methods".to_string(), "*".to_string()));
                response
                    .headers
                    .push(("access-control-allow-headers".to_string(), "*".to_string()));
            }
        }
    }
    let mut out = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        reason_phrase(response.status)
    );
    for (name, value) in &response.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        response.body.len()
    ));
    stream.write_all(out.as_bytes())?;
    if !response.body.is_empty() {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

fn handle_connection(mut stream: TcpStream, state: Arc<ApiState>) -> std::io::Result<()> {
    let request = match read_request(&mut stream)? {
        Some(request) => request,
        None => return Ok(()),
    };
    let origin = request.header("origin").map(str::to_string);
    let method = request.method.clone();
    let response = handle_request(&state, &request);
    write_response(&mut stream, origin.as_deref(), &method, response)
}

/// Bind and serve the local API (blocks forever).
pub fn serve(host: &str, port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind((host, port))?;
    serve_listener(listener, ApiState::new())
}

/// Serve the local API on an already-bound listener.
pub fn serve_listener(listener: TcpListener, state: Arc<ApiState>) -> std::io::Result<()> {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = state.clone();
                thread::spawn(move || {
                    let _ = handle_connection(stream, state);
                });
            }
            Err(_) => continue,
        }
    }
    Ok(())
}

/// Bind a listener on an ephemeral port (useful for tests and shell probing).
pub fn bind(host: &str, port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((host, port))
}
