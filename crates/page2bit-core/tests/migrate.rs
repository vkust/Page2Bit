//! Legacy UniDoc pack migration tests.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use page2bit_core::migrate::{
    legacy_unidoc_dir, legacy_unidoc_dir_in, maybe_migrate_on_startup, migrate_legacy_unidoc,
    migrate_unidoc_from,
};
use page2bit_core::unidoc_pack::unidoc_pack_dir;

fn write_file(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, data).unwrap();
}

/// Create a complete fake legacy UniDoc pack tree under `legacy`.
fn make_complete_legacy(legacy: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let files: Vec<(PathBuf, Vec<u8>)> = vec![
        (
            PathBuf::from("unidoc-engine.exe"),
            b"MZ fake unidoc engine".to_vec(),
        ),
        (
            PathBuf::from("models/manifest.json"),
            br#"{"version": 1, "models": []}"#.to_vec(),
        ),
        (PathBuf::from("VERSION"), b"0.2.8\n".to_vec()),
        (
            PathBuf::from("models/nested/data.bin"),
            (0u8..64).collect::<Vec<u8>>(),
        ),
        (PathBuf::from("pdfium.dll"), b"fake pdfium dll".to_vec()),
    ];
    for (rel, data) in &files {
        write_file(&legacy.join(rel), data);
    }
    files
}

fn migration_leftovers(parent: &Path) -> Vec<String> {
    fs::read_dir(parent)
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.contains(".tmp-migrate-").then_some(name)
        })
        .collect()
}

#[test]
fn migrates_complete_legacy_pack_and_keeps_legacy() {
    let tmp = tempfile::tempdir().unwrap();
    let legacy = tmp.path().join("PdfToAll").join("unidoc");
    let files = make_complete_legacy(&legacy);
    let dest = tmp.path().join("Page2Bit").join("unidoc");

    assert!(migrate_unidoc_from(&legacy, &dest).unwrap());

    for (rel, expected) in &files {
        let copied = dest.join(rel);
        assert!(copied.is_file(), "missing migrated file {}", rel.display());
        assert_eq!(&fs::read(&copied).unwrap(), expected);
        // Legacy tree stays untouched.
        let original = legacy.join(rel);
        assert_eq!(&fs::read(&original).unwrap(), expected);
    }
    assert_eq!(
        fs::read_to_string(dest.join("VERSION")).unwrap().trim(),
        "0.2.8"
    );
    assert!(migration_leftovers(dest.parent().unwrap()).is_empty());

    // Second call is a no-op and does not overwrite the destination.
    fs::write(dest.join("VERSION"), "modified\n").unwrap();
    assert!(!migrate_unidoc_from(&legacy, &dest).unwrap());
    assert_eq!(
        fs::read_to_string(dest.join("VERSION")).unwrap(),
        "modified\n"
    );
    assert_eq!(
        fs::read_to_string(legacy.join("VERSION")).unwrap().trim(),
        "0.2.8"
    );
    assert!(migration_leftovers(dest.parent().unwrap()).is_empty());
}

#[test]
fn incomplete_legacy_is_not_migrated() {
    let cases: &[(&str, &[&str])] = &[
        ("missing exe", &["models/manifest.json", "VERSION"]),
        ("missing manifest", &["unidoc-engine.exe", "VERSION"]),
        (
            "missing version",
            &["unidoc-engine.exe", "models/manifest.json"],
        ),
    ];
    for (label, present) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("legacy");
        for rel in *present {
            write_file(&legacy.join(rel), b"data");
        }
        let dest = tmp.path().join("dest");
        assert!(
            !migrate_unidoc_from(&legacy, &dest).unwrap(),
            "{label}: incomplete legacy was migrated"
        );
        assert!(!dest.exists(), "{label}: destination was created");
        assert!(migration_leftovers(tmp.path()).is_empty(), "{label}");
    }

    // Missing legacy directory itself.
    let tmp = tempfile::tempdir().unwrap();
    let legacy = tmp.path().join("absent");
    let dest = tmp.path().join("dest");
    assert!(!migrate_unidoc_from(&legacy, &dest).unwrap());
    assert!(!dest.exists());
}

#[test]
fn existing_destination_is_not_touched() {
    let tmp = tempfile::tempdir().unwrap();
    let legacy = tmp.path().join("legacy");
    make_complete_legacy(&legacy);
    let dest = tmp.path().join("Page2Bit").join("unidoc");
    write_file(&dest.join("keep.txt"), b"keep me");

    assert!(!migrate_unidoc_from(&legacy, &dest).unwrap());
    assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"keep me");
    assert!(!dest.join("unidoc-engine.exe").exists());
    assert!(legacy.join("unidoc-engine.exe").is_file());
    assert!(migration_leftovers(dest.parent().unwrap()).is_empty());
}

#[test]
fn blocked_destination_parent_fails_without_leftovers() {
    let tmp = tempfile::tempdir().unwrap();
    let legacy = tmp.path().join("legacy");
    make_complete_legacy(&legacy);
    let blocker = tmp.path().join("blocker");
    write_file(&blocker, b"not a directory");
    let dest = blocker.join("unidoc");

    let err = migrate_unidoc_from(&legacy, &dest).unwrap_err();
    assert!(
        err.message.contains("migrat") || err.message.contains("UniDoc"),
        "{}",
        err.message
    );
    assert!(!dest.exists());
    assert!(blocker.is_file());
    assert!(migration_leftovers(tmp.path()).is_empty());
}

#[test]
fn legacy_unidoc_dir_in_requires_existing_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    assert_eq!(legacy_unidoc_dir_in(base), None);

    let legacy = base.join("PdfToAll").join("unidoc");
    write_file(&legacy, b"file instead of directory");
    assert_eq!(legacy_unidoc_dir_in(base), None);

    fs::remove_file(&legacy).unwrap();
    fs::create_dir_all(&legacy).unwrap();
    assert_eq!(legacy_unidoc_dir_in(base), Some(legacy));
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

#[test]
fn legacy_unidoc_dir_uses_localappdata_pdftoall_unidoc() {
    if !cfg!(windows) {
        eprintln!("skipping: legacy migration is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set("LOCALAPPDATA", Some(&tmp.path().to_string_lossy()));

    assert_eq!(legacy_unidoc_dir(), None);
    let legacy = tmp.path().join("PdfToAll").join("unidoc");
    fs::create_dir_all(&legacy).unwrap();
    assert_eq!(legacy_unidoc_dir(), Some(legacy.clone()));

    // `migrate_legacy_unidoc` wires legacy discovery to destination.
    make_complete_legacy(&legacy);
    let dest = tmp.path().join("Page2Bit").join("unidoc");
    assert!(migrate_legacy_unidoc(&dest).unwrap());
    assert_eq!(
        fs::read_to_string(dest.join("VERSION")).unwrap().trim(),
        "0.2.8"
    );
    assert_eq!(
        fs::read_to_string(legacy.join("VERSION")).unwrap().trim(),
        "0.2.8"
    );
}

#[test]
fn maybe_migrate_on_startup_respects_overrides() {
    if !cfg!(windows) {
        eprintln!("skipping: legacy migration is Windows-only");
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set("LOCALAPPDATA", Some(&tmp.path().to_string_lossy()));
    guard.set("PAGE2BIT_UNIDOC_DIR", None);
    guard.set("PDFTOALL_UNIDOC_DIR", None);

    // No legacy pack -> nothing to do.
    assert!(!maybe_migrate_on_startup().unwrap());
    let default_dest = tmp.path().join("Page2Bit").join("unidoc");
    assert!(!default_dest.exists());
    assert_eq!(unidoc_pack_dir(), default_dest);

    // Legacy present, but a directory override is set: never migrate.
    let legacy = tmp.path().join("PdfToAll").join("unidoc");
    make_complete_legacy(&legacy);

    let custom = tmp.path().join("custom-unidoc");
    guard.set("PAGE2BIT_UNIDOC_DIR", Some(&custom.to_string_lossy()));
    assert!(!maybe_migrate_on_startup().unwrap());
    assert!(!default_dest.exists());
    assert!(!custom.exists());

    guard.set("PAGE2BIT_UNIDOC_DIR", None);
    guard.set("PDFTOALL_UNIDOC_DIR", Some(&custom.to_string_lossy()));
    assert!(!maybe_migrate_on_startup().unwrap());
    assert!(!default_dest.exists());

    // Only the legacy variable is set (empty) -> treated as no override.
    guard.set("PDFTOALL_UNIDOC_DIR", Some(""));
    assert!(maybe_migrate_on_startup().unwrap());
    assert_eq!(
        fs::read_to_string(default_dest.join("VERSION"))
            .unwrap()
            .trim(),
        "0.2.8"
    );
    // Legacy untouched; second startup is a no-op.
    assert!(legacy.join("unidoc-engine.exe").is_file());
    assert!(!maybe_migrate_on_startup().unwrap());
    assert!(migration_leftovers(default_dest.parent().unwrap()).is_empty());
}
