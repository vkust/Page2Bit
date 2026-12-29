//! Engine registry and external tool discovery (UniDoc is the product engine).

use std::env;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{PdftoallError, Result};
use crate::unidoc;

pub const REMOVED_ENGINES: [&str; 2] = ["docling", "marker"];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Engines {
    pub native: bool,
    pub unidoc: bool,
}

pub fn available_engines() -> Engines {
    Engines {
        native: true,
        unidoc: unidoc::unidoc_bin().is_some(),
    }
}

/// Resolve an engine name. `auto` always selects UniDoc; missing UniDoc is an
/// explicit error. `docling`/`marker` were removed. `native` stays available
/// only when named explicitly (images embed pictures; PDFs use the built-in
/// UniDoc pipeline in the Rust port).
pub fn resolve_engine(name: &str, _src: &str) -> Result<String> {
    if REMOVED_ENGINES.contains(&name) {
        return Err(PdftoallError::engine(format!(
            "engine '{name}' was removed; PdfToAll uses UniDoc (unidoc)"
        )));
    }
    if name != "auto" {
        return Ok(name.to_string());
    }
    if unidoc::unidoc_bin().is_some() {
        return Ok("unidoc".to_string());
    }
    Err(PdftoallError::engine(
        "UniDoc engine is not installed; it is downloaded automatically when the \
         desktop app starts, or set UNIDOC_ENGINE_BIN to the unidoc-engine binary",
    ))
}

pub fn validate_engine_name(name: &str) -> Result<()> {
    if REMOVED_ENGINES.contains(&name) {
        return Err(PdftoallError::engine(format!(
            "engine '{name}' was removed; PdfToAll uses UniDoc (unidoc)"
        )));
    }
    if name == "native" || name == "unidoc" || name == "auto" {
        return Ok(());
    }
    Err(PdftoallError::engine(format!(
        "unknown engine '{name}'; known: native, unidoc, auto"
    )))
}

/// Search PATH for an executable name (mirrors `shutil.which` for the simple cases).
pub fn which(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn unoconvert_path() -> Option<String> {
    which("unoconvert").map(|path| path.to_string_lossy().into_owned())
}

/// Locate LibreOffice CLI (`soffice.com` is preferred on Windows).
pub fn soffice_path() -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(explicit) = env::var("PDFTOALL_SOFFICE") {
        let explicit = explicit.trim().to_string();
        if !explicit.is_empty() {
            candidates.push(explicit);
        }
    }
    let names: &[&str] = if cfg!(windows) {
        &["soffice.com", "soffice"]
    } else {
        &["soffice"]
    };
    for name in names {
        if let Some(found) = which(name) {
            candidates.push(found.to_string_lossy().into_owned());
        }
    }
    if cfg!(windows) {
        for key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(base) = env::var(key) {
                if base.trim().is_empty() {
                    continue;
                }
                candidates.push(
                    Path::new(&base)
                        .join("LibreOffice")
                        .join("program")
                        .join("soffice.com")
                        .to_string_lossy()
                        .into_owned(),
                );
                candidates.push(
                    Path::new(&base)
                        .join("Programs")
                        .join("LibreOffice")
                        .join("program")
                        .join("soffice.com")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    for candidate in candidates {
        if candidate.is_empty() || !Path::new(&candidate).is_file() {
            continue;
        }
        if cfg!(windows) && candidate.to_lowercase().ends_with(".exe") {
            let com = format!("{}.com", &candidate[..candidate.len() - 4]);
            if Path::new(&com).is_file() {
                return Some(com);
            }
        }
        return Some(candidate);
    }
    None
}
