//! UniDoc engine pack installer tests (mirroring `tests/test_unidoc_pack.py`).

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use page2bit_core::error::ErrorKind;
use page2bit_core::unidoc_pack::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static ENV_LOCK: Mutex<()> = Mutex::new(());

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

const ENGINE: &str = "unidoc-engine.exe";

fn base_files() -> Vec<(String, Vec<u8>)> {
    vec![
        (ENGINE.to_string(), b"MZ stub unidoc engine".to_vec()),
        ("onnxruntime.dll".to_string(), b"ort runtime dll".to_vec()),
        (
            "onnxruntime_providers_shared.dll".to_string(),
            b"ort provider dll".to_vec(),
        ),
        ("pdfium.dll".to_string(), b"pdfium dll".to_vec()),
        (
            "models/manifest.json".to_string(),
            br#"{"version": 1, "models": []}"#.to_vec(),
        ),
    ]
}

fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

fn sha256_file(path: &Path) -> String {
    sha256_bytes(&fs::read(path).unwrap())
}

fn write_zip(
    path: &Path,
    extra: &[(&str, Vec<u8>)],
    omit: &[&str],
    symlink: Option<&str>,
) -> std::io::Result<()> {
    let file = File::create(path)?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut entries = base_files();
    for (name, data) in extra {
        if let Some(existing) = entries.iter_mut().find(|(existing, _)| existing == name) {
            existing.1 = data.clone();
        } else {
            entries.push((name.to_string(), data.clone()));
        }
    }
    for (name, data) in entries {
        if omit.contains(&name.as_str()) {
            continue;
        }
        writer.start_file(&name, options)?;
        writer.write_all(&data)?;
    }
    if let Some(link) = symlink {
        writer.add_symlink(link, "unidoc-engine.exe", options)?;
    }
    writer.finish()?;
    Ok(())
}

fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

fn leftovers(parent: &Path) -> Vec<String> {
    if !parent.is_dir() {
        return Vec::new();
    }
    fs::read_dir(parent)
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".unidoc-") {
                Some(name)
            } else {
                None
            }
        })
        .collect()
}

fn prepare_env(guard: &mut EnvGuard, tmp: &Path, zip_path: &Path) -> std::path::PathBuf {
    let install_dir = tmp.join("installed").join("unidoc");
    guard.set("PDFTOALL_UNIDOC_PACK_URL", Some(&file_url(zip_path)));
    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&sha256_file(zip_path)));
    guard.set("PDFTOALL_UNIDOC_DIR", Some(&install_dir.to_string_lossy()));
    guard.set("UNIDOC_ENGINE_BIN", None);
    install_dir
}

#[test]
fn default_dir_is_page2bit_and_override_precedence() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set("PAGE2BIT_UNIDOC_DIR", None);
    guard.set("PDFTOALL_UNIDOC_DIR", None);
    #[cfg(windows)]
    guard.set(
        "LOCALAPPDATA",
        Some(&tmp.path().join("local").to_string_lossy()),
    );
    #[cfg(not(windows))]
    {
        guard.set(
            "USERPROFILE",
            Some(&tmp.path().join("home").to_string_lossy()),
        );
        guard.set("HOME", Some(&tmp.path().join("home").to_string_lossy()));
    }

    #[cfg(windows)]
    let default_dir = tmp.path().join("local").join("Page2Bit").join("unidoc");
    #[cfg(not(windows))]
    let default_dir = tmp
        .path()
        .join("home")
        .join(".local")
        .join("share")
        .join("page2bit")
        .join("unidoc");
    assert_eq!(unidoc_pack_dir(), default_dir);
    assert_eq!(unidoc_status().path, default_dir.to_string_lossy());

    let legacy = tmp.path().join("legacy-unidoc");
    let preferred = tmp.path().join("page2bit-unidoc");
    guard.set("PDFTOALL_UNIDOC_DIR", Some(&legacy.to_string_lossy()));
    assert_eq!(unidoc_pack_dir(), legacy);

    guard.set("PAGE2BIT_UNIDOC_DIR", Some(&preferred.to_string_lossy()));
    assert_eq!(unidoc_pack_dir(), preferred);
    assert_eq!(unidoc_status().path, preferred.to_string_lossy());

    guard.set("PAGE2BIT_UNIDOC_DIR", Some("  "));
    assert_eq!(unidoc_pack_dir(), legacy);

    guard.set("PDFTOALL_UNIDOC_DIR", Some(""));
    guard.set("PAGE2BIT_UNIDOC_DIR", None);
    assert_eq!(unidoc_pack_dir(), default_dir);
}

#[test]
fn constants_and_default_status() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    assert_eq!(UNIDOC_PACK_VERSION, "0.2.8");
    assert_eq!(
        UNIDOC_PACK_URL,
        "https://github.com/vkust/unidoc-engine/releases/download/v0.2.8/unidoc-engine-0.2.8-windows-x64.zip"
    );
    assert_eq!(
        UNIDOC_PACK_SHA256,
        "dfd9d8479bbe399b5fbf69e776b27e873cc8cf4ad9c1cc7ed2dd6ca1670f7e00"
    );
    assert_eq!(UNIDOC_PACK_SHA256.len(), 64);
    assert!(UNIDOC_PACK_SHA256
        .chars()
        .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    assert_eq!(UNIDOC_PACK_MAX_BYTES, 104_857_600);

    let tmp = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set(
        "PDFTOALL_UNIDOC_DIR",
        Some(&tmp.path().join("absent").join("unidoc").to_string_lossy()),
    );
    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", None);
    assert!(unidoc_engine_path().is_none());
    let status = unidoc_status();
    let expected_path = tmp.path().join("absent").join("unidoc");
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        json!({
            "installed": false,
            "version": null,
            "expected_version": "0.2.8",
            "update_available": false,
            "path": expected_path.to_string_lossy(),
            "engine_path": null,
            "error": null,
            "supported": true,
            "install_available": true,
        })
    );
}

#[test]
fn zip_name_validation() {
    for bad in [
        "../evil.txt",
        "models/../../evil.txt",
        "/abs.txt",
        "C:/drive.txt",
        "models/./dotted.txt",
        "models//double.txt",
        "models\\evil.txt",
        "",
        "bad\0name",
        "\\evil.txt",
    ] {
        assert!(validate_zip_name(bad).is_err(), "{bad:?}");
    }
    assert_eq!(
        validate_zip_name("models/det.onnx").unwrap(),
        "models/det.onnx"
    );
    assert_eq!(validate_zip_name("models/").unwrap(), "models/");
}

#[test]
fn install_happy_path_progress_and_status() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let zip_path = tmp.path().join("pack.zip");
    write_zip(&zip_path, &[], &[], None).unwrap();
    let mut guard = EnvGuard::new();
    let install_dir = prepare_env(&mut guard, tmp.path(), &zip_path);
    let mut events: Vec<Value> = Vec::new();
    {
        let mut callback = |value: &Value| events.push(value.clone());
        let status = install_unidoc_pack(Some(&mut callback)).unwrap();
        assert!(status.installed);
        assert_eq!(status.version.as_deref(), Some("0.2.8"));
        assert_eq!(status.expected_version, "0.2.8");
        assert!(!status.update_available);
        assert_eq!(
            status.engine_path.as_deref(),
            Some(install_dir.join(ENGINE).to_string_lossy().as_ref())
        );
        assert!(status.error.is_none());
        assert_eq!(status.path, install_dir.to_string_lossy());
    }
    assert_eq!(
        fs::read_to_string(install_dir.join("VERSION"))
            .unwrap()
            .trim(),
        "0.2.8"
    );
    for (name, _) in base_files() {
        assert!(install_dir.join(&name).is_file(), "{name}");
    }
    assert_eq!(
        unidoc_engine_path().as_deref(),
        Some(install_dir.join(ENGINE).to_string_lossy().as_ref())
    );
    assert!(unidoc_status().installed);
    let stages: Vec<String> = events
        .iter()
        .filter_map(|event| event["stage"].as_str().map(str::to_string))
        .collect();
    assert_eq!(stages.first().map(String::as_str), Some("download"));
    assert!(stages.iter().any(|stage| stage == "verify"));
    assert!(stages.iter().any(|stage| stage == "extract"));
    assert!(stages.iter().any(|stage| stage == "install"));
    assert_eq!(stages.last().map(String::as_str), Some("done"));
    assert!(events.iter().any(|event| {
        event["stage"] == "download"
            && event["downloaded"].as_u64() == Some(fs::metadata(&zip_path).unwrap().len())
    }));
    assert!(leftovers(install_dir.parent().unwrap()).is_empty());

    // Update availability and incomplete install detection.
    fs::write(install_dir.join("VERSION"), "0.1.9\n").unwrap();
    let status = unidoc_status();
    assert!(status.installed);
    assert_eq!(status.version.as_deref(), Some("0.1.9"));
    assert!(status.update_available);

    fs::remove_file(install_dir.join("pdfium.dll")).unwrap();
    let status = unidoc_status();
    assert!(!status.installed);
    assert!(!status.update_available);
    assert!(status.error.as_deref().unwrap().contains("pdfium.dll"));
    assert_eq!(
        status.engine_path.as_deref(),
        Some(install_dir.join(ENGINE).to_string_lossy().as_ref())
    );
    assert_eq!(
        unidoc_engine_path().as_deref(),
        Some(install_dir.join(ENGINE).to_string_lossy().as_ref())
    );

    // Remove is idempotent.
    let status = remove_unidoc_pack().unwrap();
    assert!(!status.installed);
    assert!(status.engine_path.is_none());
    assert!(!install_dir.exists());
    let again = remove_unidoc_pack().unwrap();
    assert!(!again.installed);
    assert_eq!(again.path, install_dir.to_string_lossy());
}

#[test]
fn sha_mismatch_keeps_existing_and_replaces_atomically() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("first.zip");
    write_zip(&first, &[("old.txt", b"old".to_vec())], &[], None).unwrap();
    let mut guard = EnvGuard::new();
    let install_dir = prepare_env(&mut guard, tmp.path(), &first);
    install_unidoc_pack(None).unwrap();
    assert!(install_dir.join("old.txt").exists());

    let second = tmp.path().join("second.zip");
    write_zip(&second, &[("new.txt", b"new".to_vec())], &[], None).unwrap();
    guard.set("PDFTOALL_UNIDOC_PACK_URL", Some(&file_url(&second)));
    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&"0".repeat(64)));
    let err = install_unidoc_pack(None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Pack);
    assert!(err.message.contains("SHA-256 mismatch"), "{}", err.message);
    assert_eq!(
        fs::read_to_string(install_dir.join("old.txt")).unwrap(),
        "old"
    );
    assert!(!install_dir.join("new.txt").exists());
    assert_eq!(
        fs::read_to_string(install_dir.join("VERSION"))
            .unwrap()
            .trim(),
        "0.2.8"
    );
    assert!(leftovers(install_dir.parent().unwrap()).is_empty());
    assert!(unidoc_status().installed);

    // Valid replacement removes the old pack contents.
    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&sha256_file(&second)));
    let status = install_unidoc_pack(None).unwrap();
    assert!(status.installed);
    assert_eq!(
        fs::read_to_string(install_dir.join("new.txt")).unwrap(),
        "new"
    );
    assert!(!install_dir.join("old.txt").exists());
    assert!(leftovers(install_dir.parent().unwrap()).is_empty());
}

#[test]
fn config_errors_refuse_before_network() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let zip_path = tmp.path().join("pack.zip");
    write_zip(&zip_path, &[], &[], None).unwrap();
    let mut guard = EnvGuard::new();
    let install_dir = prepare_env(&mut guard, tmp.path(), &zip_path);
    let _ = &install_dir;

    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some("not-a-sha"));
    let err = install_unidoc_pack(None).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PackConfig);
    assert!(err.message.contains("64"), "{}", err.message);
    let status = unidoc_status();
    assert!(!status.install_available);
    assert!(status
        .error
        .as_deref()
        .unwrap()
        .contains("invalid UniDoc pack SHA-256"));

    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", Some(&"a".repeat(64)));
    for bad in [
        "http://example.invalid/pack.zip",
        "ftp://example.invalid/pack.zip",
        "https://",
        "javascript:alert(1)",
    ] {
        guard.set("PDFTOALL_UNIDOC_PACK_URL", Some(bad));
        let err = install_unidoc_pack(None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::PackConfig, "{bad}");
        assert!(
            err.message.contains("https")
                || err.message.contains("host")
                || err.message.contains("file"),
            "{bad}: {}",
            err.message
        );
        assert!(!install_dir.exists(), "{bad}");
    }
}

#[test]
fn rejects_missing_files_bad_manifests_unsafe_entries_and_limits() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set("UNIDOC_ENGINE_BIN", None);

    // Missing required file.
    let zip_path = tmp.path().join("missing.zip");
    write_zip(&zip_path, &[], &["pdfium.dll"], None).unwrap();
    let install_dir = prepare_env(&mut guard, tmp.path(), &zip_path);
    let err = install_unidoc_pack(None).unwrap_err();
    assert!(err.message.contains("pdfium.dll"), "{}", err.message);
    assert!(!install_dir.exists());

    // Manifest lists a missing model.
    let model_zip = tmp.path().join("missing-model.zip");
    write_zip(
        &model_zip,
        &[(
            "models/manifest.json",
            json!({"version": 1, "models": [{"file": "det.onnx"}]})
                .to_string()
                .into_bytes(),
        )],
        &[],
        None,
    )
    .unwrap();
    prepare_env(&mut guard, tmp.path(), &model_zip);
    let err = install_unidoc_pack(None).unwrap_err();
    assert!(err.message.contains("models/det.onnx"), "{}", err.message);

    // Manifest model size/SHA mismatch.
    let model = b"onnx-model-bytes".to_vec();
    let mismatch_zip = tmp.path().join("mismatch-model.zip");
    write_zip(
        &mismatch_zip,
        &[
            (
                "models/manifest.json",
                json!({"version": 1, "models": [{
                    "name": "det",
                    "file": "det.onnx",
                    "sha256": "0".repeat(64),
                    "bytes": model.len(),
                }]})
                .to_string()
                .into_bytes(),
            ),
            ("models/det.onnx", model.clone()),
        ],
        &[],
        None,
    )
    .unwrap();
    prepare_env(&mut guard, tmp.path(), &mismatch_zip);
    let err = install_unidoc_pack(None).unwrap_err();
    assert!(err.message.contains("mismatch"), "{}", err.message);

    // Unsafe manifest model path.
    let unsafe_zip = tmp.path().join("unsafe-model.zip");
    write_zip(
        &unsafe_zip,
        &[(
            "models/manifest.json",
            json!({"version": 1, "models": [{"file": "../outside.bin"}]})
                .to_string()
                .into_bytes(),
        )],
        &[],
        None,
    )
    .unwrap();
    prepare_env(&mut guard, tmp.path(), &unsafe_zip);
    let err = install_unidoc_pack(None).unwrap_err();
    assert!(
        err.message.contains("unsafe model path") || err.message.contains("unsafe"),
        "{}",
        err.message
    );

    // Valid manifest model installs.
    let valid_zip = tmp.path().join("valid-model.zip");
    write_zip(
        &valid_zip,
        &[
            (
                "models/manifest.json",
                json!({"version": 1, "models": [{
                    "name": "det",
                    "file": "det.onnx",
                    "sha256": sha256_bytes(&model),
                    "bytes": model.len(),
                }]})
                .to_string()
                .into_bytes(),
            ),
            ("models/det.onnx", model.clone()),
        ],
        &[],
        None,
    )
    .unwrap();
    let install_dir = prepare_env(&mut guard, tmp.path(), &valid_zip);
    let status = install_unidoc_pack(None).unwrap();
    assert!(status.installed);
    assert_eq!(
        fs::read(install_dir.join("models").join("det.onnx")).unwrap(),
        model
    );
    remove_unidoc_pack().unwrap();

    // Unsafe zip entry names.
    for bad_name in [
        "../evil.txt",
        "models/../../evil.txt",
        "/abs.txt",
        "C:/drive.txt",
        "models/./dotted.txt",
        "models//double.txt",
    ] {
        let bad_zip = tmp.path().join("bad-entry.zip");
        write_zip(&bad_zip, &[(bad_name, b"evil".to_vec())], &[], None).unwrap();
        let install_dir = prepare_env(&mut guard, tmp.path(), &bad_zip);
        let err = install_unidoc_pack(None).unwrap_err();
        assert!(
            err.message.contains("unsafe") || err.message.contains("UniDoc pack"),
            "{bad_name}: {}",
            err.message
        );
        assert!(!install_dir.exists());
        assert!(!tmp.path().join("evil.txt").exists());
        assert!(leftovers(tmp.path().join("installed").parent().unwrap_or(tmp.path())).is_empty());
    }

    // Symlink entry.
    let symlink_zip = tmp.path().join("symlink.zip");
    write_zip(&symlink_zip, &[], &[], Some("link")).unwrap();
    prepare_env(&mut guard, tmp.path(), &symlink_zip);
    let err = install_unidoc_pack(None).unwrap_err();
    assert!(err.message.contains("symbolic link"), "{}", err.message);

    // Entry count cap.
    let many_zip = tmp.path().join("many.zip");
    let extras: Vec<(String, Vec<u8>)> = (0..97)
        .map(|index| (format!("extra/file{index}.txt"), b"x".to_vec()))
        .collect();
    let extra_refs: Vec<(&str, Vec<u8>)> = extras
        .iter()
        .map(|(name, data)| (name.as_str(), data.clone()))
        .collect();
    write_zip(&many_zip, &extra_refs, &[], None).unwrap();
    prepare_env(&mut guard, tmp.path(), &many_zip);
    let err = install_unidoc_pack(None).unwrap_err();
    assert!(err.message.contains("too many entries"), "{}", err.message);
    assert!(!install_dir.exists());
}

#[test]
fn remove_rejects_unsafe_directories() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set("PDFTOALL_UNIDOC_PACK_SHA256", None);
    let absent = tmp.path().join("absent");
    guard.set("PDFTOALL_UNIDOC_DIR", Some(&absent.to_string_lossy()));
    let status = remove_unidoc_pack().unwrap();
    assert!(!status.installed);
    assert_eq!(status.path, absent.to_string_lossy());

    let drive_root = format!("{}:\\", &tmp.path().to_string_lossy()[..1]);
    guard.set("PDFTOALL_UNIDOC_DIR", Some(&drive_root));
    let err = remove_unidoc_pack().unwrap_err();
    assert!(err.message.contains("unsafe"), "{}", err.message);

    if let Ok(profile) = env::var("USERPROFILE") {
        guard.set("PDFTOALL_UNIDOC_DIR", Some(&profile));
        let err = remove_unidoc_pack().unwrap_err();
        assert!(err.message.contains("home"), "{}", err.message);
    }
}

#[test]
fn cancelled_install_cleans_work_dir_and_leaves_target_absent() {
    if !cfg!(windows) {
        eprintln!("skipping: UniDoc pack is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let zip_path = tmp.path().join("pack.zip");
    write_zip(&zip_path, &[], &[], None).unwrap();
    let mut guard = EnvGuard::new();
    let install_dir = prepare_env(&mut guard, tmp.path(), &zip_path);
    let cancel = AtomicBool::new(true);
    let err = install_unidoc_pack_cancellable(None, &cancel).unwrap_err();
    assert!(
        err.message.contains("cancelled"),
        "unexpected error: {}",
        err.message
    );
    assert!(!install_dir.exists());
    assert!(
        leftovers(install_dir.parent().unwrap()).is_empty(),
        "cancelled install left work directories behind"
    );
}
