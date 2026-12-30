//! Hidden `parse` command and `--progress-json` protocol tests.

use std::fs;
use std::path::Path;
use std::process::Command;

use image::RgbaImage;
use page2bit_render::model::Document;
use serde_json::Value;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_pdftoall")
}

fn make_png(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut image = RgbaImage::new(320, 200);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]);
    }
    image.save(path).unwrap();
}

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Output {
    let output = Command::new(binary()).args(args).output().unwrap();
    Output {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn parse_progress_lines(stderr: &str) -> Vec<Value> {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|err| panic!("stderr line is not JSON: {line:?}: {err}"));
            let fraction = value
                .get("fraction")
                .and_then(Value::as_f64)
                .unwrap_or_else(|| panic!("missing fraction: {line:?}"));
            assert!(
                (0.0..=1.0).contains(&fraction),
                "fraction out of range: {line:?}"
            );
            assert!(
                value.get("stage").and_then(Value::as_str).is_some(),
                "missing stage: {line:?}"
            );
            value
        })
        .collect()
}

#[test]
fn hidden_parse_writes_document_json_and_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let json_out = tmp.path().join("document.json");

    let output = run(&[
        "parse",
        &png.to_string_lossy(),
        "--engine",
        "native",
        "--json-out",
        &json_out.to_string_lossy(),
        "--progress-json",
    ]);
    assert_eq!(output.status, 0, "stderr: {}", output.stderr);

    let bytes = fs::read(&json_out).unwrap();
    let document: Document = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(document.pages.len(), 1);
    assert!(document.pages[0]
        .blocks
        .iter()
        .any(|block| block.kind == "image"));

    let events = parse_progress_lines(&output.stderr);
    let stages: Vec<&str> = events
        .iter()
        .map(|event| event["stage"].as_str().unwrap())
        .collect();
    assert!(stages.contains(&"parse"), "stages: {stages:?}");
    assert!(stages.contains(&"done"), "stages: {stages:?}");
    let parse_index = stages.iter().position(|stage| *stage == "parse").unwrap();
    let done_index = stages.iter().position(|stage| *stage == "done").unwrap();
    assert!(parse_index < done_index, "stages: {stages:?}");
    assert_eq!(events[parse_index]["fraction"].as_f64(), Some(0.0));
    assert_eq!(events[done_index]["fraction"].as_f64(), Some(1.0));
}

#[test]
fn hidden_parse_accepts_inline_json_out_and_double_dash() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let json_out = tmp.path().join("document.json");

    let output = run(&[
        "parse",
        "--engine",
        "native",
        &format!("--json-out={}", json_out.to_string_lossy()),
        "--",
        &png.to_string_lossy(),
    ]);
    assert_eq!(output.status, 0, "stderr: {}", output.stderr);
    let document: Document = serde_json::from_slice(&fs::read(&json_out).unwrap()).unwrap();
    assert_eq!(document.pages.len(), 1);
    // Progress lines are emitted only when `--progress-json` is passed.
    assert!(output.stderr.is_empty(), "stderr: {:?}", output.stderr);
}

#[test]
fn convert_progress_json_keeps_json_summary_on_stdout() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let out = tmp.path().join("out");

    let output = run(&[
        "convert",
        &png.to_string_lossy(),
        "-o",
        &out.to_string_lossy(),
        "-f",
        "md",
        "-e",
        "native",
        "--progress-json",
        "--json",
    ]);
    assert_eq!(output.status, 0, "stderr: {}", output.stderr);

    let payload: Value = serde_json::from_str(&output.stdout).unwrap();
    assert!(payload["md"]
        .as_str()
        .is_some_and(|path| path.ends_with("photo.md")));
    let events = parse_progress_lines(&output.stderr);
    assert!(!events.is_empty());
    assert!(out.join("photo.md").is_file());
}

#[test]
fn hidden_parse_requires_json_out_and_source() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);

    let missing_out = run(&["parse", &png.to_string_lossy(), "--engine", "native"]);
    assert_eq!(missing_out.status, 2);
    assert!(
        missing_out.stderr.starts_with("error:"),
        "stderr: {:?}",
        missing_out.stderr
    );

    let json_out = tmp.path().join("document.json");
    let missing_src = run(&[
        "parse",
        "--engine",
        "native",
        "--json-out",
        &json_out.to_string_lossy(),
    ]);
    assert_eq!(missing_src.status, 2);
    assert!(
        missing_src.stderr.starts_with("error:"),
        "stderr: {:?}",
        missing_src.stderr
    );
    assert!(!json_out.exists());
}
