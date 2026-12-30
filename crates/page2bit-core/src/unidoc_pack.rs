//! Install/update/remove the standalone UniDoc engine pack.
//!
//! Rust port of the Python `src/pdftoall/unidoc_pack.py` behavior: status
//! without network, verified download, safe extraction, atomic replace and
//! removal. The pack lives at
//! `%LOCALAPPDATA%\Page2Bit\unidoc` on Windows (`~/.local/share/page2bit/unidoc`
//! elsewhere), overridable by `PAGE2BIT_UNIDOC_DIR` (preferred) or the legacy
//! `PDFTOALL_UNIDOC_DIR`.

use std::collections::HashSet;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::error::{PdftoallError, Result};

pub const UNIDOC_PACK_VERSION: &str = "0.2.8";
pub const UNIDOC_PACK_URL: &str = "https://github.com/vkust/unidoc-engine/releases/download/v0.2.8/unidoc-engine-0.2.8-windows-x64.zip";
/// SHA-256 of the published CI (MSVC) v0.2.8 release asset
/// `unidoc-engine-0.2.8-windows-x64.zip` (43 576 185 B).
pub const UNIDOC_PACK_SHA256: &str =
    "dfd9d8479bbe399b5fbf69e776b27e873cc8cf4ad9c1cc7ed2dd6ca1670f7e00";
pub const UNIDOC_PACK_MAX_BYTES: u64 = 104_857_600; // 100 MiB
pub const UNIDOC_PACK_MAX_UNCOMPRESSED_BYTES: u64 = 300 * 1024 * 1024;
pub const UNIDOC_PACK_MAX_ENTRIES: usize = 100;
pub const UNIDOC_HTTP_TIMEOUT: u64 = 60;

pub const ENGINE_FILE: &str = "unidoc-engine.exe";
pub const MANIFEST_FILE: &str = "models/manifest.json";
pub const VERSION_FILE: &str = "VERSION";
pub const REQUIRED_FILES: [&str; 5] = [
    ENGINE_FILE,
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
    "pdfium.dll",
    MANIFEST_FILE,
];

const WORK_PREFIX: &str = ".unidoc-work-";
const BACKUP_PREFIX: &str = ".unidoc-backup-";

pub type PackProgress<'a> = Option<&'a mut dyn FnMut(&Value)>;

fn env_trim(name: &str) -> String {
    env::var(name)
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

fn is_windows() -> bool {
    cfg!(windows)
}

fn require_windows(action: &str) -> Result<()> {
    if !is_windows() {
        return Err(PdftoallError::pack(format!(
            "UniDoc pack {action} is supported on Windows only"
        )));
    }
    Ok(())
}

pub fn is_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn pinned_sha_present() -> bool {
    let env_sha = env_trim("PDFTOALL_UNIDOC_PACK_SHA256");
    let raw = if env_sha.is_empty() {
        UNIDOC_PACK_SHA256.trim().to_string()
    } else {
        env_sha
    }
    .to_lowercase();
    is_sha256_hex(&raw)
}

fn pinned_sha_error() -> Option<String> {
    let env_sha = env_trim("PDFTOALL_UNIDOC_PACK_SHA256");
    let raw = if env_sha.is_empty() {
        UNIDOC_PACK_SHA256.trim().to_string()
    } else {
        env_sha
    }
    .to_lowercase();
    if raw.is_empty() {
        return Some(
            "UniDoc pack SHA-256 is not pinned in this build; refusing to download an unverified engine. \
             Set PDFTOALL_UNIDOC_PACK_SHA256 to the zip SHA-256."
                .to_string(),
        );
    }
    if !is_sha256_hex(&raw) {
        return Some(
            "invalid UniDoc pack SHA-256: expected 64 hexadecimal characters (PDFTOALL_UNIDOC_PACK_SHA256)"
                .to_string(),
        );
    }
    None
}

fn home_dir() -> Option<PathBuf> {
    if let Ok(profile) = env::var("USERPROFILE") {
        if !profile.trim().is_empty() {
            return Some(PathBuf::from(profile));
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.trim().is_empty() {
            return Some(PathBuf::from(home));
        }
    }
    let drive = env::var("HOMEDRIVE").ok()?;
    let path = env::var("HOMEPATH").ok()?;
    if drive.is_empty() && path.is_empty() {
        None
    } else {
        Some(PathBuf::from(format!("{drive}{path}")))
    }
}

fn expanduser(raw: &str) -> PathBuf {
    if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        if let Some(home) = home_dir() {
            let rest = if raw.len() > 1 { &raw[2..] } else { "" };
            if rest.is_empty() {
                return home;
            }
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

/// Lexical path normalization (like `os.path.abspath` without filesystem access).
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_path(path)
    } else {
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_path(&cwd.join(path))
    }
}

fn unidoc_dir_override_in() -> Option<String> {
    for name in ["PAGE2BIT_UNIDOC_DIR", "PDFTOALL_UNIDOC_DIR"] {
        let value = env_trim(name);
        if !value.is_empty() {
            return Some(value);
        }
    }
    None
}

/// Configured UniDoc directory override (`PAGE2BIT_UNIDOC_DIR` first, then the
/// legacy `PDFTOALL_UNIDOC_DIR`), expanded but not otherwise resolved.
pub(crate) fn dir_env_override() -> Option<PathBuf> {
    unidoc_dir_override_in().map(|value| expanduser(&value))
}

/// Default UniDoc pack directory for this platform, ignoring env overrides.
pub fn default_unidoc_pack_dir() -> PathBuf {
    if cfg!(windows) {
        let local = env_trim("LOCALAPPDATA");
        let base = if local.is_empty() {
            home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("AppData")
                .join("Local")
        } else {
            PathBuf::from(local)
        };
        base.join("Page2Bit").join("unidoc")
    } else {
        home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".local")
            .join("share")
            .join("page2bit")
            .join("unidoc")
    }
}

pub fn unidoc_pack_dir() -> PathBuf {
    if let Some(override_dir) = dir_env_override() {
        return override_dir;
    }
    default_unidoc_pack_dir()
}

pub fn unidoc_engine_path() -> Option<String> {
    let candidate = unidoc_pack_dir().join(ENGINE_FILE);
    if candidate.is_file() {
        Some(candidate.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn validate_install_dir(path: &Path) -> Result<PathBuf> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PdftoallError::pack(
            "refusing to use an empty UniDoc install directory",
        ));
    }
    let resolved = absolute_path(&expanduser(trimmed));
    match resolved.parent() {
        None => {
            return Err(PdftoallError::pack(format!(
                "refusing to use unsafe UniDoc directory: {}",
                resolved.display()
            )))
        }
        Some(parent) if parent == resolved.as_path() => {
            return Err(PdftoallError::pack(format!(
                "refusing to use unsafe UniDoc directory: {}",
                resolved.display()
            )))
        }
        _ => {}
    }
    if let Some(home) = home_dir() {
        if resolved == absolute_path(&home) {
            return Err(PdftoallError::pack(
                "refusing to use the user home directory as the UniDoc install directory",
            ));
        }
    }
    Ok(resolved)
}

fn read_version(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join(VERSION_FILE)).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn has_drive_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn layout_errors(root: &Path, verify_hashes: bool) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    for rel in REQUIRED_FILES {
        if !root.join(rel).is_file() {
            errors.push(format!("missing {rel}"));
        }
    }
    let manifest_path = root.join(MANIFEST_FILE);
    if !manifest_path.is_file() {
        return errors;
    }
    let manifest: Value = match fs::read_to_string(&manifest_path)
        .map_err(|err| err.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|err| err.to_string()))
    {
        Ok(value) => value,
        Err(err) => {
            errors.push(format!("invalid {MANIFEST_FILE}: {err}"));
            return errors;
        }
    };
    let object = match manifest.as_object() {
        Some(object) => object,
        None => {
            errors.push(format!("invalid {MANIFEST_FILE}: expected a JSON object"));
            return errors;
        }
    };
    let models = match object.get("models") {
        None => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => {
            errors.push(format!("invalid {MANIFEST_FILE}: 'models' must be a list"));
            return errors;
        }
    };
    let base = absolute_path(&root.join("models"));
    for (index, entry) in models.iter().enumerate() {
        let entry_obj = match entry.as_object() {
            Some(obj) => obj,
            None => {
                errors.push(format!(
                    "invalid model entry #{} in {MANIFEST_FILE}",
                    index + 1
                ));
                continue;
            }
        };
        let rel = match entry_obj.get("file").and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => text.trim().to_string(),
            _ => {
                errors.push(format!(
                    "invalid model entry #{} in {MANIFEST_FILE}",
                    index + 1
                ));
                continue;
            }
        };
        if rel.starts_with('/')
            || rel.contains('\\')
            || rel.split('/').any(|part| part == "..")
            || has_drive_prefix(&rel)
        {
            errors.push(format!("unsafe model path '{rel}' in {MANIFEST_FILE}"));
            continue;
        }
        let model_path = absolute_path(&base.join(&rel));
        if !model_path.starts_with(&base) {
            errors.push(format!("unsafe model path '{rel}' in {MANIFEST_FILE}"));
            continue;
        }
        if !model_path.is_file() {
            errors.push(format!("missing models/{rel}"));
            continue;
        }
        if !verify_hashes {
            continue;
        }
        if let Some(expected_bytes) = entry_obj
            .get("bytes")
            .and_then(|value| value.as_i64().or_else(|| value.as_u64().map(|v| v as i64)))
        {
            let actual = fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);
            if actual != expected_bytes as u64 {
                errors.push(format!("size mismatch for models/{rel}"));
            }
        }
        if let Some(expected_sha) = entry_obj.get("sha256").and_then(Value::as_str) {
            let expected = expected_sha.to_lowercase();
            if is_sha256_hex(&expected) {
                let actual = sha256_file(&model_path).unwrap_or_default();
                if actual != expected {
                    errors.push(format!("SHA-256 mismatch for models/{rel}"));
                }
            }
        }
    }
    errors
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UnidocStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub expected_version: String,
    pub update_available: bool,
    pub path: String,
    pub engine_path: Option<String>,
    pub error: Option<String>,
    pub supported: bool,
    pub install_available: bool,
}

/// Inspect the local UniDoc pack without network access.
pub fn unidoc_status() -> UnidocStatus {
    let root = unidoc_pack_dir();
    let windows = is_windows();
    let mut status = UnidocStatus {
        installed: false,
        version: None,
        expected_version: UNIDOC_PACK_VERSION.to_string(),
        update_available: false,
        path: root.to_string_lossy().into_owned(),
        engine_path: None,
        error: None,
        supported: windows,
        install_available: windows && pinned_sha_present(),
    };
    if !windows {
        status.error = Some("UniDoc pack is supported on Windows only".to_string());
        return status;
    }
    if root.exists() && !root.is_dir() {
        status.error = Some(format!(
            "UniDoc path is not a directory: {}",
            root.display()
        ));
        return status;
    }
    let pin_error = pinned_sha_error();
    if !root.is_dir() {
        status.error = pin_error;
        return status;
    }
    status.version = read_version(&root);
    let exe = root.join(ENGINE_FILE);
    if !exe.is_file() {
        status.error = pin_error;
        return status;
    }
    status.engine_path = Some(exe.to_string_lossy().into_owned());
    let errors = layout_errors(&root, false);
    if !errors.is_empty() {
        status.error = Some(format!(
            "UniDoc installation is incomplete: {}",
            errors.join("; ")
        ));
        return status;
    }
    status.installed = true;
    status.update_available = status.version.as_deref() != Some(UNIDOC_PACK_VERSION);
    status
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn file_url_to_path(url: &str) -> PathBuf {
    let rest = url
        .strip_prefix("file://")
        .or_else(|| url.strip_prefix("FILE://"))
        .unwrap_or(url);
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    {
        let trimmed = if decoded.starts_with('/')
            && decoded.len() >= 3
            && decoded.as_bytes()[1].is_ascii_alphabetic()
            && decoded.as_bytes()[2] == b':'
        {
            &decoded[1..]
        } else {
            decoded.as_str()
        };
        PathBuf::from(trimmed.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        if let Some(path) = decoded.strip_prefix("localhost/") {
            PathBuf::from(format!("/{path}"))
        } else {
            PathBuf::from(decoded)
        }
    }
}

fn resolve_url() -> Result<String> {
    let override_url = env_trim("PDFTOALL_UNIDOC_PACK_URL");
    let has_override = !override_url.is_empty();
    let url = if has_override {
        override_url
    } else {
        UNIDOC_PACK_URL.trim().to_string()
    };
    let scheme = url
        .split_once(':')
        .map(|(scheme, _)| scheme.to_lowercase())
        .unwrap_or_default();
    if scheme == "https" {
        let rest = &url["https://".len().min(url.len())..];
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !url.to_lowercase().starts_with("https://") || host.is_empty() {
            return Err(PdftoallError::pack_config(
                "invalid UniDoc pack URL: missing host",
            ));
        }
        return Ok(url);
    }
    if scheme == "file" {
        if !has_override {
            return Err(PdftoallError::pack_config(
                "refusing non-https UniDoc pack URL: file:// is only allowed via \
                 PDFTOALL_UNIDOC_PACK_URL for tests/dev; production downloads must use https",
            ));
        }
        return Ok(url);
    }
    let shown = if scheme.is_empty() {
        "(none)".to_string()
    } else {
        scheme
    };
    Err(PdftoallError::pack_config(format!(
        "refusing unsafe UniDoc pack URL scheme '{shown}': only https downloads are allowed"
    )))
}

fn resolve_sha256() -> Result<String> {
    let env_sha = env_trim("PDFTOALL_UNIDOC_PACK_SHA256");
    let raw = if env_sha.is_empty() {
        UNIDOC_PACK_SHA256.trim().to_string()
    } else {
        env_sha
    }
    .to_lowercase();
    if raw.is_empty() {
        return Err(PdftoallError::pack_config(
            "UniDoc pack SHA-256 is not pinned in this build; refusing to download an unverified \
             engine. Production releases pin UNIDOC_PACK_SHA256; for tests/dev set \
             PDFTOALL_UNIDOC_PACK_SHA256 to the zip SHA-256.",
        ));
    }
    if !is_sha256_hex(&raw) {
        return Err(PdftoallError::pack_config(
            "invalid UniDoc pack SHA-256: expected 64 hexadecimal characters \
             (PDFTOALL_UNIDOC_PACK_SHA256)",
        ));
    }
    Ok(raw)
}

fn emit(progress: &mut PackProgress<'_>, value: Value) {
    if let Some(callback) = progress.as_deref_mut() {
        callback(&value);
    }
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(PdftoallError::pack("UniDoc pack installation cancelled"));
    }
    Ok(())
}

fn download_pack(
    url: &str,
    dest: &Path,
    expected_sha: &str,
    progress: &mut PackProgress<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    check_cancel(cancel)?;
    let is_file = url.to_lowercase().starts_with("file:");
    let mut output = File::create(dest)
        .map_err(|err| PdftoallError::pack(format!("failed to download UniDoc pack: {err}")))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut total_hint: u64 = 0;

    if is_file {
        let path = file_url_to_path(url);
        let mut source = File::open(&path)
            .map_err(|err| PdftoallError::pack(format!("failed to download UniDoc pack: {err}")))?;
        if let Ok(meta) = source.metadata() {
            total_hint = meta.len();
            if total_hint > UNIDOC_PACK_MAX_BYTES {
                return Err(PdftoallError::pack(format!(
                    "UniDoc pack archive is too large ({total_hint} bytes > {UNIDOC_PACK_MAX_BYTES} bytes)"
                )));
            }
        }
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            let read = source.read(&mut buffer).map_err(|err| {
                PdftoallError::pack(format!("failed to download UniDoc pack: {err}"))
            })?;
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > UNIDOC_PACK_MAX_BYTES {
                return Err(PdftoallError::pack(format!(
                    "UniDoc pack archive is too large ({total} bytes > {UNIDOC_PACK_MAX_BYTES} bytes)"
                )));
            }
            output.write_all(&buffer[..read]).map_err(|err| {
                PdftoallError::pack(format!("failed to download UniDoc pack: {err}"))
            })?;
            hasher.update(&buffer[..read]);
            emit(
                progress,
                json!({"stage": "download", "downloaded": total, "total": total_hint}),
            );
        }
    } else {
        let config = ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(UNIDOC_HTTP_TIMEOUT)))
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .build(),
            )
            .build();
        let agent = config.new_agent();
        let mut response = agent
            .get(url)
            .header("User-Agent", "PdfToAll")
            .call()
            .map_err(|err| PdftoallError::pack(format!("failed to download UniDoc pack: {err}")))?;
        if !response.status().is_success() {
            return Err(PdftoallError::pack(format!(
                "failed to download UniDoc pack: HTTP {}",
                response.status().as_u16()
            )));
        }
        if let Some(length) = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
        {
            total_hint = length;
            if total_hint > UNIDOC_PACK_MAX_BYTES {
                return Err(PdftoallError::pack(format!(
                    "UniDoc pack archive is too large ({total_hint} bytes > {UNIDOC_PACK_MAX_BYTES} bytes)"
                )));
            }
        }
        let mut reader = response.body_mut().as_reader();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            let read = reader.read(&mut buffer).map_err(|err| {
                PdftoallError::pack(format!("failed to download UniDoc pack: {err}"))
            })?;
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > UNIDOC_PACK_MAX_BYTES {
                return Err(PdftoallError::pack(format!(
                    "UniDoc pack archive is too large ({total} bytes > {UNIDOC_PACK_MAX_BYTES} bytes)"
                )));
            }
            output.write_all(&buffer[..read]).map_err(|err| {
                PdftoallError::pack(format!("failed to download UniDoc pack: {err}"))
            })?;
            hasher.update(&buffer[..read]);
            emit(
                progress,
                json!({"stage": "download", "downloaded": total, "total": total_hint}),
            );
        }
    }
    output
        .flush()
        .map_err(|err| PdftoallError::pack(format!("failed to download UniDoc pack: {err}")))?;
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected_sha {
        return Err(PdftoallError::pack(format!(
            "UniDoc pack SHA-256 mismatch: expected {expected_sha}, got {actual}"
        )));
    }
    emit(
        progress,
        json!({"stage": "verify", "sha256": actual, "bytes": total}),
    );
    Ok(())
}

pub fn validate_zip_name(name: &str) -> Result<String> {
    if name.is_empty() || name.contains('\0') {
        return Err(PdftoallError::pack(
            "unsafe empty or NUL entry name in UniDoc pack",
        ));
    }
    if name.contains('\\') {
        return Err(PdftoallError::pack(format!(
            "unsafe backslash in UniDoc pack entry: '{name}'"
        )));
    }
    if name.starts_with('/') || has_drive_prefix(name) {
        return Err(PdftoallError::pack(format!(
            "unsafe absolute path in UniDoc pack entry: '{name}'"
        )));
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.is_empty() || parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return Err(PdftoallError::pack(format!(
            "unsafe path in UniDoc pack entry: '{name}'"
        )));
    }
    Ok(name.to_string())
}

fn extract_zip(
    archive_path: &Path,
    dest: &Path,
    progress: &mut PackProgress<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    check_cancel(cancel)?;
    let file = File::open(archive_path)
        .map_err(|err| PdftoallError::pack(format!("failed to open UniDoc pack: {err}")))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|_| PdftoallError::pack("UniDoc pack is not a valid zip archive"))?;
    let len = archive.len();
    if len > UNIDOC_PACK_MAX_ENTRIES {
        return Err(PdftoallError::pack(format!(
            "UniDoc pack has too many entries ({len} > {UNIDOC_PACK_MAX_ENTRIES})"
        )));
    }
    let mut metadata: Vec<(usize, String, bool, bool)> = Vec::with_capacity(len);
    let mut uncompressed: u64 = 0;
    {
        for index in 0..len {
            let entry = archive
                .by_index(index)
                .map_err(|err| PdftoallError::pack(format!("failed to read UniDoc pack: {err}")))?;
            uncompressed = uncompressed.saturating_add(entry.size());
            metadata.push((
                index,
                entry.name().to_string(),
                entry.is_symlink(),
                entry.encrypted(),
            ));
        }
    }
    if uncompressed > UNIDOC_PACK_MAX_UNCOMPRESSED_BYTES {
        return Err(PdftoallError::pack(format!(
            "UniDoc pack is too large when extracted ({uncompressed} bytes > {UNIDOC_PACK_MAX_UNCOMPRESSED_BYTES} bytes)"
        )));
    }
    let mut validated: Vec<(usize, String)> = Vec::with_capacity(len);
    let mut seen: HashSet<String> = HashSet::new();
    for (index, raw_name, symlink, encrypted) in metadata {
        let name = validate_zip_name(&raw_name)?;
        if symlink {
            return Err(PdftoallError::pack(format!(
                "UniDoc pack contains a symbolic link: {name}"
            )));
        }
        if encrypted {
            return Err(PdftoallError::pack(format!(
                "UniDoc pack entry is encrypted: {name}"
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(PdftoallError::pack(format!(
                "duplicate entry in UniDoc pack: {name}"
            )));
        }
        validated.push((index, name));
    }
    let files: HashSet<&str> = validated
        .iter()
        .filter(|(_, name)| !name.ends_with('/'))
        .map(|(_, name)| name.as_str())
        .collect();
    let missing: Vec<&str> = REQUIRED_FILES
        .iter()
        .filter(|required| !files.contains(**required))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(PdftoallError::pack(format!(
            "UniDoc pack is missing required files: {}",
            missing.join(", ")
        )));
    }
    let dest_root = absolute_path(dest);
    emit(
        progress,
        json!({"stage": "extract", "entries": validated.len(), "uncompressed": uncompressed}),
    );
    let mut written: u64 = 0;
    for (index, name) in validated {
        check_cancel(cancel)?;
        let target = absolute_path(&dest_root.join(&name));
        if target != dest_root && !target.starts_with(&dest_root) {
            return Err(PdftoallError::pack(format!(
                "unsafe path in UniDoc pack: '{name}'"
            )));
        }
        if name.ends_with('/') {
            fs::create_dir_all(&target).map_err(|err| {
                PdftoallError::pack(format!("failed to extract UniDoc pack: {err}"))
            })?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                PdftoallError::pack(format!("failed to extract UniDoc pack: {err}"))
            })?;
        }
        let mut entry = archive.by_index(index).map_err(|err| {
            PdftoallError::pack(format!(
                "failed to extract UniDoc pack entry '{name}': {err}"
            ))
        })?;
        let mut sink = File::create(&target).map_err(|err| {
            PdftoallError::pack(format!(
                "failed to extract UniDoc pack entry '{name}': {err}"
            ))
        })?;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            let read = entry.read(&mut buffer).map_err(|err| {
                PdftoallError::pack(format!(
                    "failed to extract UniDoc pack entry '{name}': {err}"
                ))
            })?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if written > UNIDOC_PACK_MAX_UNCOMPRESSED_BYTES {
                return Err(PdftoallError::pack(format!(
                    "UniDoc pack is too large when extracted (> {UNIDOC_PACK_MAX_UNCOMPRESSED_BYTES} bytes)"
                )));
            }
            sink.write_all(&buffer[..read]).map_err(|err| {
                PdftoallError::pack(format!(
                    "failed to extract UniDoc pack entry '{name}': {err}"
                ))
            })?;
        }
    }
    Ok(())
}

fn unique_sibling(parent: &Path, prefix: &str) -> Result<PathBuf> {
    for _ in 0..100 {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let candidate = parent.join(format!("{prefix}{}", &token[..12]));
        if !candidate.exists() && fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(PdftoallError::pack(
        "could not allocate a temporary directory name for UniDoc pack",
    ))
}

fn replace_install_dir(staging: &Path, target: &Path) -> io::Result<()> {
    let mut backup: Option<PathBuf> = None;
    if target.exists() || fs::symlink_metadata(target).is_ok() {
        let sibling = unique_sibling(
            target.parent().unwrap_or_else(|| Path::new(".")),
            BACKUP_PREFIX,
        )
        .map_err(|err| io::Error::other(err.message))?;
        fs::rename(target, &sibling)?;
        backup = Some(sibling);
    }
    if let Err(err) = fs::rename(staging, target) {
        if let Some(backup) = &backup {
            if (backup.exists() || fs::symlink_metadata(backup).is_ok()) && !target.exists() {
                let _ = fs::rename(backup, target);
            }
        }
        return Err(err);
    }
    if let Some(backup) = backup {
        if backup.is_dir()
            && fs::symlink_metadata(&backup)
                .map(|m| !m.file_type().is_symlink())
                .unwrap_or(false)
        {
            let _ = fs::remove_dir_all(&backup);
        } else {
            let _ = fs::remove_file(&backup);
        }
    }
    Ok(())
}

/// Download, verify, safely extract and atomically install the UniDoc pack.
pub fn install_unidoc_pack(progress: PackProgress<'_>) -> Result<UnidocStatus> {
    install_unidoc_pack_inner(progress, None)
}

/// Like [`install_unidoc_pack`], but polls `cancel` during download/extraction
/// and removes the work directory before returning after cancellation.
pub fn install_unidoc_pack_cancellable(
    progress: PackProgress<'_>,
    cancel: &AtomicBool,
) -> Result<UnidocStatus> {
    install_unidoc_pack_inner(progress, Some(cancel))
}

fn install_unidoc_pack_inner(
    mut progress: PackProgress<'_>,
    cancel: Option<&AtomicBool>,
) -> Result<UnidocStatus> {
    check_cancel(cancel)?;
    require_windows("installation")?;
    let url = resolve_url()?;
    let expected_sha = resolve_sha256()?;
    let target = validate_install_dir(&unidoc_pack_dir())?;
    let symlink_meta = fs::symlink_metadata(&target).ok();
    if symlink_meta
        .as_ref()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
        || (target.exists() && !target.is_dir())
    {
        return Err(PdftoallError::pack(format!(
            "UniDoc install path is not a directory: {}",
            target.display()
        )));
    }
    let parent = target
        .parent()
        .ok_or_else(|| PdftoallError::pack("UniDoc install path has no parent directory"))?;
    fs::create_dir_all(parent)
        .map_err(|err| PdftoallError::pack(format!("failed to create UniDoc directory: {err}")))?;
    let work_dir = tempfile::Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir_in(parent)
        .map_err(|err| {
            PdftoallError::pack(format!("failed to create UniDoc work directory: {err}"))
        })?;
    let staging = work_dir.path().join("stage");
    let archive = work_dir.path().join("unidoc.zip");
    fs::create_dir(&staging).map_err(|err| {
        PdftoallError::pack(format!("failed to create UniDoc staging directory: {err}"))
    })?;

    download_pack(&url, &archive, &expected_sha, &mut progress, cancel)?;
    check_cancel(cancel)?;
    extract_zip(&archive, &staging, &mut progress, cancel)?;
    check_cancel(cancel)?;
    let errors = layout_errors(&staging, true);
    if !errors.is_empty() {
        return Err(PdftoallError::pack(format!(
            "UniDoc pack failed validation: {}",
            errors.join("; ")
        )));
    }
    fs::write(
        staging.join(VERSION_FILE),
        format!("{UNIDOC_PACK_VERSION}\n"),
    )
    .map_err(|err| PdftoallError::pack(format!("failed to write UniDoc VERSION: {err}")))?;
    check_cancel(cancel)?;
    emit(
        &mut progress,
        json!({"stage": "install", "path": target.to_string_lossy()}),
    );
    if let Err(err) = replace_install_dir(&staging, &target) {
        return Err(PdftoallError::pack(format!(
            "failed to replace UniDoc pack at {}: {err}",
            target.display()
        )));
    }
    let status = unidoc_status();
    emit(
        &mut progress,
        json!({
            "stage": "done",
            "installed": status.installed,
            "version": status.version,
            "path": status.path,
        }),
    );
    Ok(status)
}

/// Remove the installed UniDoc pack directory; a missing pack is a no-op.
pub fn remove_unidoc_pack() -> Result<UnidocStatus> {
    require_windows("removal")?;
    let raw = unidoc_pack_dir();
    if dir_env_override().is_none() && !raw.exists() {
        return Ok(unidoc_status());
    }
    let target = validate_install_dir(&raw)?;
    if let Ok(meta) = fs::symlink_metadata(&target) {
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            #[cfg(windows)]
            {
                // Directory symlinks need remove_dir on Windows.
                if fs::remove_file(&target).is_err() {
                    let _ = fs::remove_dir(&target);
                }
            }
            #[cfg(not(windows))]
            {
                let _ = fs::remove_file(&target);
            }
        } else if file_type.is_dir() {
            fs::remove_dir_all(&target).map_err(|err| {
                PdftoallError::pack(format!("failed to remove UniDoc pack: {err}"))
            })?;
        } else {
            fs::remove_file(&target).map_err(|err| {
                PdftoallError::pack(format!("failed to remove UniDoc pack: {err}"))
            })?;
        }
    }
    Ok(unidoc_status())
}
