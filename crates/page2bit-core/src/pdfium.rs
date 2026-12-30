//! Shared PDFium dynamic library locator and binding.
//!
//! All in-process PDFium calls (`word_positions`, source probing, PDF
//! materialization and the viewer worker) go through the single [`Pdfium`]
//! instance returned by [`pdfium`]. Lookup order is:
//! `PDFIUM_PATH` -> next to the current executable -> next to `unidoc-engine`
//! -> UniDoc pack directory. Failed lookups are never cached so a pack
//! installed while the process is running can still be picked up.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pdfium_render::prelude::Pdfium;

static PDFIUM: OnceLock<Pdfium> = OnceLock::new();

fn library_name() -> &'static str {
    if cfg!(windows) {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    }
}

/// Pure lookup helper: checks `exe_dir`, then `engine_dir`, then `pack_dir`
/// for the platform PDFium library file.
pub fn find_pdfium_with(
    exe_dir: Option<&Path>,
    engine_dir: Option<&Path>,
    pack_dir: Option<&Path>,
) -> Option<PathBuf> {
    let name = library_name();
    for dir in [exe_dir, engine_dir, pack_dir].into_iter().flatten() {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Locate the PDFium shared library using the process environment and the
/// standard installation locations. Returns `None` when no library is found.
pub fn find_pdfium() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("PDFIUM_PATH") {
        let explicit = explicit.trim();
        if !explicit.is_empty() {
            let path = PathBuf::from(explicit);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let engine_dir =
        crate::unidoc::unidoc_bin().and_then(|bin| bin.parent().map(Path::to_path_buf));
    let pack_dir = crate::unidoc_pack::unidoc_pack_dir();
    find_pdfium_with(
        exe_dir.as_deref(),
        engine_dir.as_deref(),
        Some(pack_dir.as_path()),
    )
}

/// Bind the shared PDFium library on first use, or return `None` when it is
/// unavailable. A failed lookup is not cached.
pub fn pdfium() -> Option<&'static Pdfium> {
    if let Some(bound) = PDFIUM.get() {
        return Some(bound);
    }
    let path = find_pdfium()?;
    let bindings = Pdfium::bind_to_library(&path).ok()?;
    let _ = PDFIUM.set(Pdfium::new(bindings));
    PDFIUM.get()
}

/// True when a PDFium shared library was found and bound.
pub fn pdfium_available() -> bool {
    pdfium().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(dir: &Path, name: &str) {
        fs::write(dir.join(name), b"stub").unwrap();
    }

    #[test]
    fn find_pdfium_with_prefers_exe_then_engine_then_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("exe");
        let engine = tmp.path().join("engine");
        let pack = tmp.path().join("pack");
        for dir in [&exe, &engine, &pack] {
            fs::create_dir_all(dir).unwrap();
        }
        assert_eq!(
            find_pdfium_with(Some(&exe), Some(&engine), Some(&pack)),
            None
        );

        touch(&pack, library_name());
        assert_eq!(
            find_pdfium_with(Some(&exe), Some(&engine), Some(&pack)),
            Some(pack.join(library_name()))
        );

        touch(&engine, library_name());
        assert_eq!(
            find_pdfium_with(Some(&exe), Some(&engine), Some(&pack)),
            Some(engine.join(library_name()))
        );

        touch(&exe, library_name());
        assert_eq!(
            find_pdfium_with(Some(&exe), Some(&engine), Some(&pack)),
            Some(exe.join(library_name()))
        );

        assert_eq!(
            find_pdfium_with(Some(&exe), None, None),
            Some(exe.join(library_name()))
        );
    }
}
