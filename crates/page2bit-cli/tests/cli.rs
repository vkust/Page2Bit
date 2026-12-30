//! CLI tests for the `pdftoall` binary (mirrors `tests/test_cli_batch.py`).

use std::fs;
use std::path::Path;
use std::process::Command;

use image::{RgbImage, RgbaImage};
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

fn make_jpeg(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    RgbImage::from_pixel(240, 120, image::Rgb([240, 240, 240]))
        .save(path)
        .unwrap();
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

#[test]
fn version_and_engines() {
    let version = run(&["--version"]);
    assert_eq!(version.status, 0);
    assert_eq!(
        version.stdout.trim(),
        format!("pdftoall {}", page2bit_core::VERSION)
    );
    let engines = run(&["engines"]);
    assert_eq!(engines.status, 0);
    assert!(engines.stdout.contains("native    available"));
    assert!(engines.stdout.contains("unidoc"));
    assert!(!engines.stdout.contains("docling"));
    assert!(!engines.stdout.contains("marker"));
    let bad = run(&["bogus"]);
    assert_eq!(bad.status, 2);

    let api = Command::new(env!("CARGO_BIN_EXE_pdftoall-api"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(api.status.success());
    assert!(String::from_utf8_lossy(&api.stdout).starts_with("pdftoall "));
}

#[test]
fn info_and_convert_single_image() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let src = png.to_string_lossy().into_owned();

    let info = run(&["info", &src]);
    assert_eq!(info.status, 0, "{}", info.stderr);
    let value: Value = serde_json::from_str(&info.stdout).unwrap();
    assert_eq!(value["scanned"], true);
    assert_eq!(value["pages"], 1);
    assert_eq!(value["recommended_engine"], "unidoc");

    let out = tmp.path().join("out");
    let converted = run(&[
        "convert",
        &src,
        "-o",
        &out.to_string_lossy(),
        "-f",
        "docx,md",
        "-e",
        "native",
        "--json",
    ]);
    assert_eq!(converted.status, 0, "{}", converted.stderr);
    let payload: Value = serde_json::from_str(&converted.stdout).unwrap();
    assert!(payload["docx"].as_str().unwrap().ends_with("photo.docx"));
    assert!(payload["md"].as_str().unwrap().ends_with("photo.md"));
    assert!(out.join("photo.docx").is_file());
    assert!(out.join("photo.md").is_file());
    assert!(fs::metadata(out.join("photo.docx")).unwrap().len() > 1000);

    // Non-JSON output lists formats and paths.
    let out2 = tmp.path().join("out2");
    let plain = run(&[
        "convert",
        &src,
        "-o",
        &out2.to_string_lossy(),
        "-f",
        "docx",
        "-e",
        "native",
    ]);
    assert_eq!(plain.status, 0, "{}", plain.stderr);
    assert!(plain.stdout.starts_with("docx  "));
    assert!(plain.stdout.contains("photo.docx"));
}

#[test]
fn batch_duplicate_stems_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("a").join("report.png");
    let second = tmp.path().join("b").join("report.png");
    make_png(&first);
    make_png(&second);
    let out = tmp.path().join("out");
    let first_str = first.to_string_lossy().into_owned();
    let second_str = second.to_string_lossy().into_owned();
    let output = run(&[
        "convert",
        &first_str,
        &second_str,
        "-o",
        &out.to_string_lossy(),
        "-f",
        "docx,md",
        "-e",
        "native",
        "--json",
    ]);
    assert_eq!(output.status, 0, "{}", output.stderr);
    let payload: Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(payload["errors"], Value::Object(Default::default()));
    let results = payload["results"].as_object().unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.contains_key(&first_str));
    assert!(results.contains_key(&second_str));
    assert!(out.join("report.docx").is_file());
    assert!(out.join("report-2.docx").is_file());
    assert!(out.join("report.md").is_file());
    assert!(out.join("report-2.md").is_file());
    assert!(results[&first_str]["docx"]
        .as_str()
        .unwrap()
        .ends_with("report.docx"));
    assert!(results[&second_str]["docx"]
        .as_str()
        .unwrap()
        .ends_with("report-2.docx"));
}

#[test]
fn batch_directory_recursive_and_continue_on_error() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("in");
    make_png(&folder.join("good.png"));
    make_jpeg(&folder.join("sub").join("nested.jpg"));
    fs::write(folder.join("bad.pdf"), b"not a pdf".repeat(30)).unwrap();
    fs::write(folder.join("ignored.txt"), b"ignore").unwrap();
    let out = tmp.path().join("out");
    let output = run(&[
        "convert",
        &folder.to_string_lossy(),
        "-o",
        &out.to_string_lossy(),
        "-f",
        "docx",
        "-e",
        "native",
        "--json",
    ]);
    assert_eq!(output.status, 2, "{}", output.stderr);
    let payload: Value = serde_json::from_str(&output.stdout).unwrap();
    let results = payload["results"].as_object().unwrap();
    let keys: Vec<&String> = results.keys().collect();
    assert!(keys.iter().any(|key| key.ends_with("good.png")));
    assert!(keys.iter().any(|key| key.ends_with("nested.jpg")));
    assert_eq!(results.len(), 2);
    let errors = payload["errors"].as_object().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors.keys().next().unwrap().ends_with("bad.pdf"));
    assert!(output.stderr.contains("bad.pdf"));
    assert!(out.join("good.docx").is_file());
    assert!(out.join("nested.docx").is_file());
    assert!(!out.join("bad.docx").exists());
    assert!(!out.join("ignored.docx").exists());
}

#[test]
fn progress_flag_and_broken_image() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let out = tmp.path().join("out");
    let progress = run(&[
        "convert",
        &png.to_string_lossy(),
        "-o",
        &out.to_string_lossy(),
        "-f",
        "docx",
        "-e",
        "native",
        "--progress",
    ]);
    assert_eq!(progress.status, 0, "{}", progress.stderr);
    assert!(progress.stderr.contains("parse"));
    assert!(progress.stderr.contains("render docx"));
    assert!(progress.stderr.contains("100%"));
    assert!(progress.stderr.contains("[1/1]"));

    let bad = tmp.path().join("broken.png");
    fs::write(&bad, b"not an image".repeat(20)).unwrap();
    let broken = run(&[
        "convert",
        &bad.to_string_lossy(),
        "-o",
        &out.to_string_lossy(),
        "-f",
        "docx",
        "-e",
        "native",
    ]);
    assert_eq!(broken.status, 2);
    assert!(
        broken.stderr.contains("cannot read image"),
        "{}",
        broken.stderr
    );
}

#[test]
fn cli_migrates_complete_legacy_unidoc_pack_before_engine_lookup() {
    if !cfg!(windows) {
        eprintln!("skipping: legacy migration is Windows-only");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let legacy = tmp.path().join("PdfToAll").join("unidoc");
    fs::create_dir_all(legacy.join("models")).unwrap();
    fs::write(legacy.join("unidoc-engine.exe"), b"MZ fake engine").unwrap();
    fs::write(
        legacy.join("models").join("manifest.json"),
        br#"{"version": 1, "models": []}"#,
    )
    .unwrap();
    fs::write(legacy.join("VERSION"), b"0.2.8\n").unwrap();

    let output = Command::new(binary())
        .arg("engines")
        .env("LOCALAPPDATA", tmp.path())
        .env_remove("PAGE2BIT_UNIDOC_DIR")
        .env_remove("PDFTOALL_UNIDOC_DIR")
        .env_remove("UNIDOC_ENGINE_BIN")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "engines failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("unidoc") && stdout.contains("available"),
        "CLI did not resolve migrated legacy pack: {stdout:?}"
    );
    let migrated = tmp
        .path()
        .join("Page2Bit")
        .join("unidoc")
        .join("unidoc-engine.exe");
    assert!(migrated.is_file(), "legacy pack was not migrated");
    assert!(legacy.join("unidoc-engine.exe").is_file());

    // An explicit directory override disables migration and is used as-is.
    let tmp2 = tempfile::tempdir().unwrap();
    let legacy2 = tmp2.path().join("PdfToAll").join("unidoc");
    fs::create_dir_all(legacy2.join("models")).unwrap();
    fs::write(legacy2.join("unidoc-engine.exe"), b"MZ fake engine").unwrap();
    fs::write(
        legacy2.join("models").join("manifest.json"),
        br#"{"version": 1, "models": []}"#,
    )
    .unwrap();
    fs::write(legacy2.join("VERSION"), b"0.2.8\n").unwrap();
    let custom = tmp2.path().join("custom-unidoc");
    fs::create_dir_all(&custom).unwrap();
    fs::write(custom.join("unidoc-engine.exe"), b"MZ fake engine").unwrap();
    let output = Command::new(binary())
        .arg("engines")
        .env("LOCALAPPDATA", tmp2.path())
        .env("PAGE2BIT_UNIDOC_DIR", &custom)
        .env_remove("PDFTOALL_UNIDOC_DIR")
        .env_remove("UNIDOC_ENGINE_BIN")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "engines failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !tmp2.path().join("Page2Bit").join("unidoc").exists(),
        "override must disable legacy migration"
    );
}

#[test]
fn invalid_arguments_and_default_out_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let png = tmp.path().join("photo.png");
    make_png(&png);
    let bad_mode = run(&[
        "convert",
        &png.to_string_lossy(),
        "-o",
        &tmp.path().join("out").to_string_lossy(),
        "--docx-mode",
        "bogus",
        "-e",
        "native",
    ]);
    assert_eq!(bad_mode.status, 2);
    let no_args = run(&[]);
    assert_eq!(no_args.status, 2);

    // Without -o the output lands next to the source.
    let default_out = run(&[
        "convert",
        &png.to_string_lossy(),
        "-f",
        "md",
        "-e",
        "native",
    ]);
    assert_eq!(default_out.status, 0, "{}", default_out.stderr);
    assert!(tmp.path().join("photo.md").is_file());

    let missing = run(&["convert", &tmp.path().join("absent.pdf").to_string_lossy()]);
    assert_eq!(missing.status, 2);
    assert!(missing.stderr.starts_with("error: "));
}

#[test]
fn integrate_validates_arguments_and_status_is_read_only() {
    let missing = run(&["integrate"]);
    assert_eq!(missing.status, 2);
    assert!(missing.stderr.starts_with("error: "));
    let extra = run(&["integrate", "status", "extra"]);
    assert_eq!(extra.status, 2);
    let bogus = run(&["integrate", "bogus"]);
    assert_eq!(bogus.status, 2);
    assert!(bogus.stderr.contains("invalid choice: 'bogus'"));
    let help = run(&["--help"]);
    assert_eq!(help.status, 0);
    assert!(help.stdout.contains("integrate"));

    // `status` only reads the registry, so it is safe to run anywhere.
    let status = run(&["integrate", "status"]);
    #[cfg(windows)]
    {
        assert_eq!(status.status, 0, "{}", status.stderr);
        let text = status.stdout.trim();
        assert!(
            text == "installed" || text == "not installed",
            "unexpected status output: {text:?}"
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(status.status, 2);
        assert!(
            status
                .stderr
                .contains("context menu is supported on Windows only"),
            "unexpected stderr: {}",
            status.stderr
        );
    }
}
