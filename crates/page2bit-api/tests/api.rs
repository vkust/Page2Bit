//! Local HTTP API end-to-end tests (mirrors `tests/test_api.py`).

use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

struct EnvGuard {
    previous: Vec<(String, Option<String>)>,
}

impl EnvGuard {
    fn new() -> Self {
        Self {
            previous: Vec::new(),
        }
    }

    fn set(&mut self, key: &str, value: Option<&str>) {
        if !self.previous.iter().any(|(name, _)| name == key) {
            self.previous.push((key.to_string(), env::var(key).ok()));
        }
        match value {
            Some(value) => env::set_var(key, value),
            None => env::remove_var(key),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            match value {
                Some(value) => env::set_var(&key, value),
                None => env::remove_var(&key),
            }
        }
    }
}

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_lowercase()).map(String::as_str)
    }
}

fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    if !body.is_empty() {
        stream.write_all(body).unwrap();
    }
    stream.flush().unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header separator");
    let head_text = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let mut parsed_headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            parsed_headers.insert(name.trim().to_lowercase(), value.trim().to_string());
        }
    }
    HttpResponse {
        status,
        headers: parsed_headers,
        body: raw[split + 4..].to_vec(),
    }
}

struct Part {
    name: String,
    filename: Option<String>,
    content_type: Option<String>,
    data: Vec<u8>,
}

fn field(name: &str, value: &str) -> Part {
    Part {
        name: name.to_string(),
        filename: None,
        content_type: None,
        data: value.as_bytes().to_vec(),
    }
}

fn file_part(name: &str, filename: &str, data: &[u8]) -> Part {
    Part {
        name: name.to_string(),
        filename: Some(filename.to_string()),
        content_type: Some("application/octet-stream".to_string()),
        data: data.to_vec(),
    }
}

static BOUNDARY_COUNTER: AtomicU64 = AtomicU64::new(0);

fn multipart(parts: &[Part]) -> (String, Vec<u8>) {
    let counter = BOUNDARY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let boundary = format!("----pdftoalltestboundary{counter}9f3a");
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        let disposition = match &part.filename {
            Some(filename) => format!(
                "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                part.name, filename
            ),
            None => format!("Content-Disposition: form-data; name=\"{}\"\r\n", part.name),
        };
        body.extend_from_slice(disposition.as_bytes());
        if let Some(content_type) = &part.content_type {
            body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(&part.data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn post_multipart(
    addr: SocketAddr,
    path: &str,
    parts: &[Part],
    extra_headers: &[(&str, &str)],
) -> HttpResponse {
    let (content_type, body) = multipart(parts);
    let mut headers = vec![("Content-Type", content_type.as_str())];
    headers.extend_from_slice(extra_headers);
    http_request(addr, "POST", path, &headers, &body)
}

fn make_png(path: &Path) -> Vec<u8> {
    let mut image = RgbaImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]);
    }
    image.save(path).unwrap();
    fs::read(path).unwrap()
}

fn zip_names(data: &[u8]) -> Vec<String> {
    let reader = std::io::Cursor::new(data);
    let mut archive = ZipArchive::new(reader).unwrap();
    (0..archive.len())
        .map(|index| archive.by_index(index).unwrap().name().to_string())
        .collect()
}

fn zip_entry_bytes(data: &[u8], name: &str) -> Vec<u8> {
    let reader = std::io::Cursor::new(data);
    let mut archive = ZipArchive::new(reader).unwrap();
    let mut entry = archive.by_name(name).unwrap();
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).unwrap();
    bytes
}

fn zip_entry_text(data: &[u8], name: &str) -> String {
    String::from_utf8_lossy(&zip_entry_bytes(data, name)).into_owned()
}

fn wait_job(addr: SocketAddr, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let response = http_request(addr, "GET", &format!("/jobs/{job_id}"), &[], &[]);
        assert_eq!(response.status, 200);
        let snapshot = response.json();
        let status = snapshot["status"].as_str().unwrap_or("");
        if matches!(status, "done" | "failed" | "cancelled") {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "job did not finish: {snapshot}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn temp_entries() -> Vec<String> {
    let dir = env::temp_dir();
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("pdftoall-") {
                        Some(name)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn write_pack_zip(path: &Path, omit: Option<&str>) -> String {
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("unidoc-engine.exe", b"MZ stub unidoc engine".to_vec()),
        ("onnxruntime.dll", b"ort dll".to_vec()),
        (
            "onnxruntime_providers_shared.dll",
            b"ort provider dll".to_vec(),
        ),
        ("pdfium.dll", b"pdfium dll".to_vec()),
        (
            "models/manifest.json",
            br#"{"version": 1, "models": []}"#.to_vec(),
        ),
    ];
    let file = File::create(path).unwrap();
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in files {
        if omit == Some(name) {
            continue;
        }
        writer.start_file(name, options).unwrap();
        writer.write_all(&data).unwrap();
    }
    writer.finish().unwrap();
    let bytes = fs::read(path).unwrap();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    format!("{:x}", hasher.finalize())
}

fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

#[test]
fn api_end_to_end() {
    let listener = page2bit_api::bind("127.0.0.1", 0).unwrap();
    let addr = listener.local_addr().unwrap();
    let state = page2bit_api::ApiState::new();
    thread::spawn(move || {
        let _ = page2bit_api::serve_listener(listener, state);
    });

    // Health and CORS.
    let health = http_request(addr, "GET", "/health", &[], &[]);
    assert_eq!(health.status, 200);
    let payload = health.json();
    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["version"], page2bit_core::VERSION);
    assert_eq!(payload["engines"]["native"], true);

    for origin in [
        "http://localhost",
        "http://localhost:8766",
        "http://127.0.0.1:8766",
    ] {
        let response = http_request(addr, "GET", "/health", &[("Origin", origin)], &[]);
        assert_eq!(response.status, 200);
        assert_eq!(response.header("access-control-allow-origin"), Some(origin));
    }
    for origin in [
        "http://tauri.localhost",
        "tauri://localhost",
        "https://evil.example",
    ] {
        let rejected = http_request(addr, "GET", "/health", &[("Origin", origin)], &[]);
        assert_eq!(rejected.status, 200);
        assert!(rejected.header("access-control-allow-origin").is_none());
    }
    let preflight = http_request(
        addr,
        "OPTIONS",
        "/convert",
        &[
            ("Origin", "http://localhost:8766"),
            ("Access-Control-Request-Method", "POST"),
        ],
        &[],
    );
    assert_eq!(preflight.status, 200);
    assert_eq!(
        preflight.header("access-control-allow-origin"),
        Some("http://localhost:8766")
    );
    assert!(preflight.header("access-control-allow-methods").is_some());

    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    let png_bytes = make_png(&png);
    // /detect image.
    let detected = post_multipart(
        addr,
        "/detect",
        &[file_part("file", "photo.png", &png_bytes)],
        &[],
    );
    assert_eq!(
        detected.status,
        200,
        "{}",
        String::from_utf8_lossy(&detected.body)
    );
    let info = detected.json();
    assert_eq!(info["scanned"], true);
    assert_eq!(info["pages"], 1);
    assert_eq!(info["recommended_engine"], "unidoc");

    // /convert single file and zip bundle, cleanup temp dirs.
    let before = temp_entries();
    let single = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "docx"),
            field("docx_mode", "layout"),
            field("engine", "native"),
            file_part("file", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(single.status, 200);
    assert!(single.body.starts_with(b"PK"));
    assert!(
        single
            .header("content-disposition")
            .unwrap_or("")
            .contains("photo.docx"),
        "{:?}",
        single.headers
    );
    let single_names = zip_names(&single.body);
    assert!(
        single_names.iter().any(|name| name == "word/document.xml"),
        "{single_names:?}"
    );
    let xml = zip_entry_text(&single.body, "word/document.xml");
    assert!(xml.contains("<wp:anchor"));

    let zipped = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "docx,xlsx"),
            field("engine", "native"),
            file_part("file", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(zipped.status, 200);
    let names = zip_names(&zipped.body);
    assert!(names.iter().any(|name| name == "photo.docx"));
    assert!(names.iter().any(|name| name == "photo.xlsx"));

    // Markdown alias and flow DOCX.
    let markdown = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "markdown"),
            field("engine", "native"),
            file_part("file", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(markdown.status, 200);
    assert!(markdown
        .header("content-disposition")
        .unwrap_or("")
        .contains("photo.md"));
    assert!(String::from_utf8_lossy(&markdown.body).contains("data:image/png;base64,"));

    let flow = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "docx"),
            field("docx_mode", "flow"),
            field("engine", "native"),
            file_part("file", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(flow.status, 200);
    let flow_xml = zip_entry_text(&flow.body, "word/document.xml");
    assert!(flow_xml.contains("inline") || flow_xml.contains("<w:drawing"));

    // Error handling.
    let unknown = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "docx,exe"),
            file_part("file", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(unknown.status, 422);
    let mode = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "docx"),
            field("docx_mode", "bogus"),
            file_part("file", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(mode.status, 422);
    assert!(mode.json()["detail"]
        .as_str()
        .unwrap()
        .contains("DOCX layout mode"));
    let broken = post_multipart(
        addr,
        "/convert",
        &[
            field("formats", "docx"),
            field("engine", "native"),
            file_part("file", "broken.png", &b"not an image".repeat(20)),
        ],
        &[],
    );
    assert_eq!(broken.status, 422);
    assert!(broken.json()["detail"]
        .as_str()
        .unwrap()
        .contains("cannot read image"));
    let missing_file = post_multipart(addr, "/convert", &[field("formats", "docx")], &[]);
    assert_eq!(missing_file.status, 422);
    let bad_detect = post_multipart(
        addr,
        "/detect",
        &[file_part("file", "broken.png", &b"not an image".repeat(20))],
        &[],
    );
    assert_eq!(bad_detect.status, 422);
    assert!(bad_detect.json()["detail"]
        .as_str()
        .unwrap()
        .contains("cannot read image"));
    assert_eq!(temp_entries(), before, "temp dirs must be cleaned up");

    // Jobs: single file, result zip, delete.
    let created = post_multipart(
        addr,
        "/jobs",
        &[
            field("formats", "docx"),
            field("engine", "native"),
            field("docx_mode", "layout"),
            file_part("files", "photo.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(created.status, 202);
    let job = created.json();
    let job_id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job_id.len(), 12);
    assert_eq!(job["files"], json!(["photo.png"]));
    assert_eq!(job["total_files"], 1);
    assert_eq!(job["docx_mode"], "layout");
    let snapshot = wait_job(addr, &job_id);
    assert_eq!(snapshot["status"], "done", "{snapshot}");
    assert_eq!(snapshot["progress"], 1.0);
    assert_eq!(snapshot["result_ready"], true);
    assert_eq!(snapshot["download_url"], format!("/jobs/{job_id}/result"));
    let result = http_request(addr, "GET", &format!("/jobs/{job_id}/result"), &[], &[]);
    assert_eq!(result.status, 200);
    assert_eq!(zip_names(&result.body), vec!["photo.docx"]);
    let job_docx = zip_entry_bytes(&result.body, "photo.docx");
    assert!(zip_entry_text(&job_docx, "word/document.xml").contains("<wp:anchor"));
    let listed = http_request(addr, "GET", "/jobs", &[], &[]);
    assert_eq!(listed.status, 200);
    assert!(listed
        .json()
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == job_id));
    let deleted = http_request(addr, "DELETE", &format!("/jobs/{job_id}"), &[], &[]);
    assert_eq!(deleted.status, 204);
    assert!(deleted.body.is_empty());
    let missing = http_request(addr, "GET", &format!("/jobs/{job_id}"), &[], &[]);
    assert_eq!(missing.status, 404);
    let missing_result = http_request(addr, "GET", &format!("/jobs/{job_id}/result"), &[], &[]);
    assert_eq!(missing_result.status, 404);

    // Jobs: batch with two files and multiple formats.
    let batch = post_multipart(
        addr,
        "/jobs",
        &[
            field("formats", "docx,md"),
            field("engine", "native"),
            file_part("files", "alpha.png", &png_bytes),
            file_part("files", "beta.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(batch.status, 202);
    let batch_job = batch.json();
    assert_eq!(batch_job["files"], json!(["alpha.png", "beta.png"]));
    let batch_id = batch_job["id"].as_str().unwrap().to_string();
    let snapshot = wait_job(addr, &batch_id);
    assert_eq!(snapshot["status"], "done", "{snapshot}");
    let result = http_request(addr, "GET", &format!("/jobs/{batch_id}/result"), &[], &[]);
    assert_eq!(result.status, 200);
    let mut names = zip_names(&result.body);
    names.sort();
    assert_eq!(
        names,
        vec!["alpha.docx", "alpha.md", "beta.docx", "beta.md"]
    );
    assert_eq!(
        http_request(addr, "DELETE", &format!("/jobs/{batch_id}"), &[], &[]).status,
        204
    );

    // Jobs validation and missing ids.
    let bad_job = post_multipart(
        addr,
        "/jobs",
        &[
            field("formats", "exe"),
            file_part("files", "x.png", &png_bytes),
        ],
        &[],
    );
    assert_eq!(bad_job.status, 422);
    assert_eq!(
        http_request(addr, "GET", "/jobs/missing", &[], &[]).status,
        404
    );
    assert_eq!(
        http_request(addr, "POST", "/jobs/missing/cancel", &[], &[]).status,
        404
    );
    assert_eq!(
        http_request(addr, "DELETE", "/jobs/missing", &[], &[]).status,
        404
    );

    // Sample PDF through UniDoc (flow + layout) when available.
    if page2bit_core::unidoc::unidoc_bin().is_some() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("quarterly-review.pdf");
        let pdf_bytes = fs::read(&sample).unwrap();
        let detected = post_multipart(
            addr,
            "/detect",
            &[file_part("file", "sample.pdf", &pdf_bytes)],
            &[],
        );
        assert_eq!(detected.status, 200, "{:?}", detected.json());
        assert!(!detected.json()["scanned"].as_bool().unwrap());
        assert!(detected.json()["tables"].as_u64().unwrap() >= 2);
        let bad_detect = post_multipart(
            addr,
            "/detect",
            &[file_part("file", "bad.pdf", &b"not a pdf".repeat(30))],
            &[],
        );
        assert_eq!(bad_detect.status, 422, "{:?}", bad_detect.json());
        assert!(!bad_detect.json()["detail"].as_str().unwrap().is_empty());
        let converted = post_multipart(
            addr,
            "/convert",
            &[
                field("formats", "docx,md"),
                field("engine", "unidoc"),
                field("docx_mode", "flow"),
                file_part("file", "sample.pdf", &pdf_bytes),
            ],
            &[],
        );
        assert_eq!(converted.status, 200);
        let names = zip_names(&converted.body);
        assert!(names.iter().any(|name| name == "sample.docx"));
        assert!(names.iter().any(|name| name == "sample.md"));
        let bad_pdf = post_multipart(
            addr,
            "/convert",
            &[
                field("formats", "docx"),
                field("engine", "unidoc"),
                file_part("file", "bad.pdf", &b"not a pdf".repeat(30)),
            ],
            &[],
        );
        assert_eq!(bad_pdf.status, 422, "{:?}", bad_pdf.json());
    }

    if !cfg!(windows) {
        return;
    }
    // UniDoc pack endpoints with a fake pack (file://).
    let install_root = tmp.path().join("installed");
    let install_dir = install_root.join("unidoc");
    let pack_zip = tmp.path().join("pack.zip");
    let pack_sha = write_pack_zip(&pack_zip, None);
    let mut env_guard = EnvGuard::new();
    env_guard.set("PDFTOALL_UNIDOC_PACK_URL", Some(&file_url(&pack_zip)));
    env_guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&pack_sha));
    env_guard.set("PDFTOALL_UNIDOC_DIR", Some(&install_dir.to_string_lossy()));
    env_guard.set(
        "UNIDOC_ENGINE_BIN",
        Some(&tmp.path().join("missing-engine.exe").to_string_lossy()),
    );
    env_guard.set("PATH", Some(""));

    let status = http_request(addr, "GET", "/unidoc-pack", &[], &[]);
    assert_eq!(status.status, 200);
    let data = status.json();
    assert_eq!(data["installed"], false);
    assert_eq!(data["expected_version"], "0.2.8");
    assert_eq!(data["update_available"], false);
    assert_eq!(data["engines"]["unidoc"], false);
    assert_eq!(
        http_request(addr, "GET", "/health", &[], &[]).json()["engines"]["unidoc"],
        false
    );

    let installed = http_request(addr, "POST", "/unidoc-pack/install", &[], &[]);
    assert_eq!(installed.status, 200, "{:?}", installed.json());
    let data = installed.json();
    assert_eq!(data["installed"], true);
    assert_eq!(data["version"], "0.2.8");
    assert_eq!(data["update_available"], false);
    assert_eq!(
        data["engine_path"],
        install_dir
            .join("unidoc-engine.exe")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(data["engines"]["unidoc"], true);
    assert_eq!(
        fs::read_to_string(install_dir.join("VERSION"))
            .unwrap()
            .trim(),
        "0.2.8"
    );
    assert_eq!(
        http_request(addr, "GET", "/health", &[], &[]).json()["engines"]["unidoc"],
        true
    );
    assert_eq!(
        http_request(addr, "GET", "/unidoc-pack", &[], &[]).json()["installed"],
        true
    );

    let removed = http_request(addr, "DELETE", "/unidoc-pack", &[], &[]);
    assert_eq!(removed.status, 200);
    let data = removed.json();
    assert_eq!(data["installed"], false);
    assert_eq!(data["engine_path"], Value::Null);
    assert_eq!(data["engines"]["unidoc"], false);
    assert!(!install_dir.exists());
    assert_eq!(
        http_request(addr, "GET", "/health", &[], &[]).json()["engines"]["unidoc"],
        false
    );
    let again = http_request(addr, "DELETE", "/unidoc-pack", &[], &[]);
    assert_eq!(again.status, 200);
    assert_eq!(again.json()["installed"], false);

    // Pack error mapping: invalid SHA -> 400, unsafe URL -> 400, bad zip -> 502.
    env_guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some("not-a-sha"));
    let bad_sha = http_request(addr, "POST", "/unidoc-pack/install", &[], &[]);
    assert_eq!(bad_sha.status, 400);
    assert!(bad_sha.json()["detail"].as_str().unwrap().contains("64"));
    env_guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&pack_sha));
    env_guard.set(
        "PDFTOALL_UNIDOC_PACK_URL",
        Some("http://example.invalid/pack.zip"),
    );
    let bad_url = http_request(addr, "POST", "/unidoc-pack/install", &[], &[]);
    assert_eq!(bad_url.status, 400);
    assert!(bad_url.json()["detail"]
        .as_str()
        .unwrap()
        .contains("unsafe"));

    let broken_zip = tmp.path().join("broken.zip");
    let broken_sha = write_pack_zip(&broken_zip, Some("pdfium.dll"));
    env_guard.set("PDFTOALL_UNIDOC_PACK_URL", Some(&file_url(&broken_zip)));
    env_guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&broken_sha));
    let bad_zip = http_request(addr, "POST", "/unidoc-pack/install", &[], &[]);
    assert_eq!(bad_zip.status, 502, "{:?}", bad_zip.json());
    assert!(bad_zip.json()["detail"]
        .as_str()
        .unwrap()
        .contains("pdfium.dll"));
    assert!(!install_dir.exists());
}
